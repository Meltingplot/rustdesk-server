//! Device registration over WebSocket.
//!
//! Upstream answers a RegisterPk on a TCP or WebSocket connection with NOT_SUPPORT, so a device
//! can only register over UDP. Here a device that registers on the WebSocket port keeps that
//! connection as its session, and the server delivers PunchHole and RequestRelay through it
//! instead of over UDP.
//!
//! A session is keyed by the device id and bound only after `register_pk` accepted the request,
//! the same check a UDP registration passes. No address, neither the real one nor one taken from
//! a proxy header, ever selects the connection a message is delivered to.

use super::*;
use hbb_common::futures_util::stream::SplitStream;
use std::sync::atomic::AtomicU64;
use tungstenite::Message as WsMessage;

type WsStream = SplitStream<tokio_tungstenite::WebSocketStream<TcpStream>>;

/// The client answers an empty message with an empty message and gives up on a connection it
/// heard nothing from for 90 s. A peer counts as offline after REG_TIMEOUT, so the interval
/// leaves room for one lost answer.
const HEARTBEAT_MS: u64 = if cfg!(test) { 100 } else { 12_000 };
/// A connection that sent nothing for this long is gone.
const IDLE_MS: u64 = if cfg!(test) { 1_000 } else { REG_TIMEOUT as u64 };
const SEND_TIMEOUT_MS: u64 = 10_000;
/// Requests waiting for one device. One that falls this far behind loses the newest.
const QUEUE_LEN: usize = 16;
/// Refused registrations before a connection that holds no session is closed.
const MAX_FAILED_REGISTRATIONS: u32 = 3;

static MAX_SESSIONS: Lazy<usize> = Lazy::new(|| {
    if cfg!(test) {
        4
    } else {
        get_arg("MAX_WS_SESSIONS").parse().unwrap_or(10_000)
    }
});
/// Sessions one source may hold, so that one network cannot fill the table. hbbs already stops
/// an address at 300 device ids; this also holds for an IPv6 network, where every device and
/// every attacker has addresses to spare.
static MAX_SESSIONS_PER_SOURCE: Lazy<usize> = Lazy::new(|| {
    if cfg!(test) {
        3
    } else {
        get_arg("MAX_WS_SESSIONS_PER_SOURCE").parse().unwrap_or(300)
    }
});
static NEXT_CONN_ID: AtomicU64 = AtomicU64::new(1);

/// Every punch hole request is recorded in one global list. A test that counts that list and the
/// tests that send such requests hold this lock, so they do not run at the same time.
#[cfg(test)]
pub(super) static PUNCH_REQS_TEST_LOCK: Lazy<TokioMutex<()>> = Lazy::new(|| TokioMutex::new(()));

pub(super) struct WsSession {
    /// Tells this connection from an older one of the same device.
    conn_id: u64,
    /// Where the device connected from, see `source_of`.
    source: IpAddr,
    tx: mpsc::Sender<RendezvousMessage>,
}

pub(super) type WsSessions = Arc<Mutex<HashMap<String, WsSession>>>;

/// The session a connection holds.
struct Bound {
    id: String,
    conn_id: u64,
    rx: mpsc::Receiver<RendezvousMessage>,
}

/// The RegisterPk in a frame, if it is one.
pub(super) fn as_register_pk(bytes: &[u8]) -> Option<RegisterPk> {
    match RendezvousMessage::parse_from_bytes(bytes).ok()?.union {
        Some(rendezvous_message::Union::RegisterPk(rk)) => Some(rk),
        _ => None,
    }
}

/// What the session limit counts as one source: an IPv4 address, or an IPv6 /64, the network a
/// single site is given.
fn source_of(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & !u128::from(u64::MAX))),
        },
    }
}

/// Whether the table takes a session of device `id` from `source`. A device that has a session
/// may always replace it.
fn has_room(sessions: &HashMap<String, WsSession>, id: &str, source: IpAddr) -> bool {
    sessions.contains_key(id)
        || (sessions.len() < *MAX_SESSIONS
            && sessions.values().filter(|x| x.source == source).count()
                < *MAX_SESSIONS_PER_SOURCE)
}

async fn next_queued(bound: &mut Option<Bound>) -> Option<RendezvousMessage> {
    match bound {
        Some(bound) => bound.rx.recv().await,
        None => std::future::pending().await,
    }
}

async fn ws_send_raw(sink: &mut WsSink, bytes: Bytes) -> bool {
    matches!(
        timeout(SEND_TIMEOUT_MS, sink.send(WsMessage::Binary(bytes))).await,
        Ok(Ok(()))
    )
}

async fn ws_send(sink: &mut WsSink, msg: &RendezvousMessage) -> bool {
    match msg.write_to_bytes() {
        Ok(bytes) => ws_send_raw(sink, Bytes::from(bytes)).await,
        Err(err) => {
            log::warn!("Failed to encode a message for a WebSocket session: {err}");
            true
        }
    }
}

impl RendezvousServer {
    pub(super) async fn has_ws_session(&self, id: &str) -> bool {
        self.ws_sessions.lock().await.contains_key(id)
    }

    /// Hands `msg` to the session of device `id`. Gives it back if the device has none, for the
    /// caller to send over UDP.
    pub(super) async fn send_via_ws_session(
        &self,
        id: &str,
        msg: RendezvousMessage,
    ) -> Option<RendezvousMessage> {
        let tx = match self.ws_sessions.lock().await.get(id) {
            Some(session) => session.tx.clone(),
            None => return Some(msg),
        };
        if let Err(err) = tx.try_send(msg) {
            log::warn!("Dropped a message for {id}: {err}");
        }
        None
    }

    /// Serves a connection whose first message is a RegisterPk, until it ends.
    pub(super) async fn serve_ws_device(
        &mut self,
        first: RegisterPk,
        mut sink: WsSink,
        stream: &mut WsStream,
        addr: SocketAddr,
    ) {
        let mut pending = Some(first);
        let mut bound: Option<Bound> = None;
        let mut failed = 0;
        let mut last_recv = Instant::now();
        let mut heartbeat = interval(Duration::from_millis(HEARTBEAT_MS));
        loop {
            if let Some(rk) = pending.take() {
                match self.ws_register(rk, addr, &mut bound).await {
                    Some(res) => {
                        if res != register_pk_response::Result::OK {
                            failed += 1;
                        }
                        let mut msg_out = RendezvousMessage::new();
                        msg_out.set_register_pk_response(RegisterPkResponse {
                            result: res.into(),
                            ..Default::default()
                        });
                        if !ws_send(&mut sink, &msg_out).await {
                            break;
                        }
                    }
                    None => failed += 1,
                }
                if bound.is_none() && failed >= MAX_FAILED_REGISTRATIONS {
                    break;
                }
            }
            tokio::select! {
                frame = stream.next() => {
                    last_recv = Instant::now();
                    match frame {
                        Some(Ok(WsMessage::Binary(bytes))) => {
                            if let Some(rk) = as_register_pk(&bytes) {
                                pending = Some(rk);
                            } else if let Some(bound) = &bound {
                                // The answer to a heartbeat shows the device is still there.
                                // The client sends nothing else here; anything else is ignored.
                                if bytes.is_empty() {
                                    self.ws_touch(&bound.id, bound.conn_id, addr).await;
                                }
                            } else {
                                // Without a session there is nothing but a registration to send.
                                break;
                            }
                        }
                        Some(Ok(WsMessage::Close(_))) | Some(Err(_)) | None => break,
                        Some(Ok(_)) => {}
                    }
                }
                msg = next_queued(&mut bound) => {
                    match msg {
                        Some(msg) => {
                            if !ws_send(&mut sink, &msg).await {
                                break;
                            }
                        }
                        // A newer connection took over the device.
                        None => break,
                    }
                }
                _ = heartbeat.tick() => {
                    if last_recv.elapsed().as_millis() as u64 >= IDLE_MS {
                        break;
                    }
                    if bound.is_some() && !ws_send_raw(&mut sink, Bytes::new()).await {
                        break;
                    }
                }
            }
        }
        if let Some(bound) = bound {
            self.ws_unbind(&bound.id, bound.conn_id).await;
        }
        timeout(1_000, sink.close()).await.ok();
    }

    /// Runs the registration check and, if it passes, binds this connection to the device.
    /// `None` means the request gets no reply, as over UDP.
    async fn ws_register(
        &mut self,
        rk: RegisterPk,
        addr: SocketAddr,
        bound: &mut Option<Bound>,
    ) -> Option<register_pk_response::Result> {
        use register_pk_response::Result::{OK, SERVER_ERROR};
        let id = rk.id.clone();
        // Asked first to spare the check and the database when the table is full; `ws_bind`
        // decides.
        if !has_room(&*self.ws_sessions.lock().await, &id, source_of(addr.ip())) {
            log::warn!("Refused {id} from {addr}: too many WebSocket sessions");
            return Some(SERVER_ERROR);
        }
        let res = self.register_pk(rk, addr).await?;
        if res != OK {
            return Some(res);
        }
        match bound {
            Some(bound) if bound.id == id => self.ws_touch(&id, bound.conn_id, addr).await,
            _ => {
                // A connection speaks for one device. Registering another id moves it.
                if let Some(old) = bound.take() {
                    self.ws_unbind(&old.id, old.conn_id).await;
                }
                *bound = self.ws_bind(id, addr).await;
                if bound.is_none() {
                    return Some(SERVER_ERROR);
                }
            }
        }
        Some(OK)
    }

    /// Makes this connection the session of device `id`. An older connection of the device loses
    /// its queue and ends. `None` if the table has no room.
    async fn ws_bind(&self, id: String, addr: SocketAddr) -> Option<Bound> {
        let source = source_of(addr.ip());
        let (tx, rx) = mpsc::channel(QUEUE_LEN);
        let conn_id = NEXT_CONN_ID.fetch_add(1, Ordering::Relaxed);
        let mut sessions = self.ws_sessions.lock().await;
        // Checked under the lock that covers the insert, so that registrations running at the
        // same time cannot pass the limits together.
        if !has_room(&sessions, &id, source) {
            log::warn!("Refused {id} from {addr}: too many WebSocket sessions");
            return None;
        }
        sessions.insert(id.clone(), WsSession { conn_id, source, tx });
        self.mark_registered(&id, addr).await;
        drop(sessions);
        log::info!("WebSocket session {conn_id} of {id} from {addr}");
        Some(Bound { id, conn_id, rx })
    }

    /// Keeps the device online, if this connection still is its session.
    async fn ws_touch(&self, id: &str, conn_id: u64, addr: SocketAddr) {
        let sessions = self.ws_sessions.lock().await;
        if sessions.get(id).map(|session| session.conn_id) == Some(conn_id) {
            self.mark_registered(id, addr).await;
        }
    }

    /// Ends the session of device `id`, unless a newer connection has taken it over.
    async fn ws_unbind(&self, id: &str, conn_id: u64) {
        let mut sessions = self.ws_sessions.lock().await;
        if sessions.get(id).map(|session| session.conn_id) != Some(conn_id) {
            return;
        }
        sessions.remove(id);
        if let Some(peer) = self.pm.get_in_memory(id).await {
            peer.write().await.last_reg_time = get_expired_time();
        }
        drop(sessions);
        log::info!("WebSocket session {conn_id} of {id} ended");
    }

    /// What a RegisterPeer does for a UDP device. Called with the session table locked, so a
    /// session that ends cannot mark a device offline that a newer one just marked online.
    async fn mark_registered(&self, id: &str, addr: SocketAddr) {
        if let Some(peer) = self.pm.get_in_memory(id).await {
            let mut peer = peer.write().await;
            peer.socket_addr = addr;
            peer.last_reg_time = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use register_pk_response::Result::{NOT_SUPPORT, OK, SERVER_ERROR};
    use std::future::Future;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    /// DB_URL is read from the environment, so servers are created one at a time.
    static DB_COUNTER: Lazy<TokioMutex<u32>> = Lazy::new(|| TokioMutex::new(0));

    struct TestServer {
        rs: RendezvousServer,
        ws: SocketAddr,
        tcp: SocketAddr,
        /// What the server would send over UDP.
        udp: Receiver,
        db: std::path::PathBuf,
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            std::fs::remove_file(&self.db).ok();
        }
    }

    impl TestServer {
        async fn start() -> Self {
            let (pm, db) = {
                let mut n = DB_COUNTER.lock().await;
                *n += 1;
                let db = std::env::temp_dir().join(format!(
                    "hbbs-ws-session-test-{}-{}.sqlite3",
                    std::process::id(),
                    *n
                ));
                std::fs::remove_file(&db).ok();
                std::env::set_var("DB_URL", &db);
                // The tests stand in for the reverse proxy.
                std::env::set_var("TRUSTED_PROXIES", "127.0.0.1");
                (PeerMap::new().await.unwrap(), db)
            };
            let (tx, udp) = mpsc::unbounded_channel();
            let rs = RendezvousServer {
                tcp_punch: Default::default(),
                ws_sessions: Default::default(),
                pm,
                tx,
                relay_servers: Default::default(),
                relay_servers0: Default::default(),
                rendezvous_servers: Default::default(),
                inner: Arc::new(Inner {
                    serial: 0,
                    version: String::new(),
                    software_url: String::new(),
                    mask: None,
                    local_ip: String::new(),
                    sk: None,
                }),
            };
            let ws = Self::listen(&rs, true).await;
            let tcp = Self::listen(&rs, false).await;
            Self { rs, ws, tcp, udp, db }
        }

        async fn listen(rs: &RendezvousServer, ws: bool) -> SocketAddr {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let rs = rs.clone();
            tokio::spawn(async move {
                while let Ok((stream, addr)) = listener.accept().await {
                    rs.handle_listener(stream, addr, "", ws).await;
                }
            });
            addr
        }

        async fn online(&self, id: &str) -> bool {
            match self.rs.pm.get_in_memory(id).await {
                Some(peer) => {
                    (peer.read().await.last_reg_time.elapsed().as_millis() as i64) < REG_TIMEOUT
                }
                None => false,
            }
        }
    }

    /// A WebSocket client behind the reverse proxy: the test connects from loopback, which
    /// `TestServer` trusts to name the client address in X-Real-IP.
    struct Client {
        ws: tokio_tungstenite::WebSocketStream<TcpStream>,
    }

    impl Client {
        async fn connect(server: SocketAddr, real_ip: &str) -> Self {
            let mut request = format!("ws://{server}").into_client_request().unwrap();
            request
                .headers_mut()
                .insert("X-Real-IP", real_ip.parse().unwrap());
            let stream = TcpStream::connect(server).await.unwrap();
            let (ws, _) = tokio_tungstenite::client_async(request, stream)
                .await
                .unwrap();
            Self { ws }
        }

        async fn send(&mut self, msg: RendezvousMessage) {
            self.ws
                .send(WsMessage::Binary(msg.write_to_bytes().unwrap().into()))
                .await
                .unwrap();
        }

        /// The next message within `ms`, answering heartbeats like the RustDesk client does.
        /// `Ok(None)` is a closed connection, `Err` is silence.
        async fn recv_within(&mut self, ms: u64) -> Result<Option<RendezvousMessage>, ()> {
            let deadline = Instant::now() + Duration::from_millis(ms);
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(left, self.ws.next()).await {
                    Err(_) => return Err(()),
                    Ok(Some(Ok(WsMessage::Binary(bytes)))) => {
                        if bytes.is_empty() {
                            self.ws.send(WsMessage::Binary(Bytes::new())).await.ok();
                        } else {
                            return Ok(Some(RendezvousMessage::parse_from_bytes(&bytes).unwrap()));
                        }
                    }
                    Ok(Some(Ok(WsMessage::Close(_)))) | Ok(Some(Err(_))) | Ok(None) => {
                        return Ok(None)
                    }
                    Ok(Some(Ok(_))) => {}
                }
            }
        }

        async fn recv(&mut self) -> Option<RendezvousMessage> {
            self.recv_within(5_000).await.expect("no message within 5 s")
        }

        async fn register(
            &mut self,
            id: &str,
            uuid: &[u8],
            pk: &[u8],
        ) -> register_pk_response::Result {
            self.send(register_pk(id, uuid, pk)).await;
            match self.recv().await.expect("connection closed").union {
                Some(rendezvous_message::Union::RegisterPkResponse(res)) => {
                    res.result.enum_value().unwrap()
                }
                other => panic!("expected RegisterPkResponse, got {other:?}"),
            }
        }
    }

    fn register_pk(id: &str, uuid: &[u8], pk: &[u8]) -> RendezvousMessage {
        let mut msg = RendezvousMessage::new();
        msg.set_register_pk(RegisterPk {
            id: id.to_owned(),
            uuid: uuid.to_vec().into(),
            pk: pk.to_vec().into(),
            ..Default::default()
        });
        msg
    }

    fn punch_hole_request(id: &str) -> RendezvousMessage {
        let mut msg = RendezvousMessage::new();
        msg.set_punch_hole_request(PunchHoleRequest {
            id: id.to_owned(),
            nat_type: NatType::ASYMMETRIC.into(),
            ..Default::default()
        });
        msg
    }

    fn request_relay(id: &str) -> RendezvousMessage {
        let mut msg = RendezvousMessage::new();
        msg.set_request_relay(RequestRelay {
            id: id.to_owned(),
            uuid: "relay-session".to_owned(),
            relay_server: "relay.example".to_owned(),
            ..Default::default()
        });
        msg
    }

    async fn eventually<F, Fut>(what: &str, mut check: F)
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = bool>,
    {
        for _ in 0..100 {
            if check().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{what}");
    }

    fn is_punch_hole(msg: &Option<RendezvousMessage>) -> bool {
        matches!(
            msg.as_ref().and_then(|msg| msg.union.as_ref()),
            Some(rendezvous_message::Union::PunchHole(_))
        )
    }

    #[hbb_common::tokio::test]
    async fn device_registers_and_is_online() {
        let s = TestServer::start().await;
        let mut device = Client::connect(s.ws, "10.1.0.1").await;
        assert_eq!(device.register("dev-online", b"uuid", b"pk").await, OK);
        assert!(s.rs.has_ws_session("dev-online").await);
        assert!(s.online("dev-online").await);
    }

    #[hbb_common::tokio::test]
    async fn server_sends_heartbeats_and_drops_a_silent_device() {
        let s = TestServer::start().await;
        let mut device = Client::connect(s.ws, "10.2.0.1").await;
        assert_eq!(device.register("dev-silent", b"uuid", b"pk").await, OK);
        // Read without answering.
        let frame = tokio::time::timeout(Duration::from_secs(2), device.ws.next())
            .await
            .expect("no heartbeat")
            .unwrap()
            .unwrap();
        assert!(matches!(frame, WsMessage::Binary(bytes) if bytes.is_empty()));
        eventually("a silent device keeps its session", || async {
            !s.rs.has_ws_session("dev-silent").await && !s.online("dev-silent").await
        })
        .await;
    }

    #[hbb_common::tokio::test]
    async fn answered_heartbeats_keep_the_session() {
        let s = TestServer::start().await;
        let mut device = Client::connect(s.ws, "10.3.0.1").await;
        assert_eq!(device.register("dev-alive", b"uuid", b"pk").await, OK);
        // Three times the idle limit of the test build.
        assert!(device.recv_within(3 * IDLE_MS).await.is_err());
        assert!(s.rs.has_ws_session("dev-alive").await);
        assert!(s.online("dev-alive").await);
    }

    #[hbb_common::tokio::test]
    async fn requests_reach_the_device_over_its_session() {
        let _punch_reqs = PUNCH_REQS_TEST_LOCK.lock().await;
        let mut s = TestServer::start().await;
        let mut device = Client::connect(s.ws, "10.4.0.1").await;
        assert_eq!(device.register("dev-target", b"uuid", b"pk").await, OK);

        let mut requester = Client::connect(s.ws, "10.4.0.2").await;
        requester.send(punch_hole_request("dev-target")).await;
        match device.recv().await.unwrap().union {
            Some(rendezvous_message::Union::PunchHole(ph)) => {
                let from = AddrMangle::decode(&ph.socket_addr);
                assert_eq!(from.ip().to_string(), "10.4.0.2");
            }
            other => panic!("expected PunchHole, got {other:?}"),
        }

        let mut requester = Client::connect(s.ws, "10.4.0.3").await;
        requester.send(request_relay("dev-target")).await;
        match device.recv().await.unwrap().union {
            Some(rendezvous_message::Union::RequestRelay(rr)) => {
                assert_eq!(rr.uuid, "relay-session");
                assert_eq!(AddrMangle::decode(&rr.socket_addr).ip().to_string(), "10.4.0.3");
            }
            other => panic!("expected RequestRelay, got {other:?}"),
        }
        assert!(s.udp.try_recv().is_err(), "nothing may go out over UDP");
    }

    #[hbb_common::tokio::test]
    async fn udp_device_is_still_reached_over_udp() {
        let _punch_reqs = PUNCH_REQS_TEST_LOCK.lock().await;
        let mut s = TestServer::start().await;
        let udp_addr: SocketAddr = "10.5.0.1:40000".parse().unwrap();
        let mut rs = s.rs.clone();
        let rk = RegisterPk {
            id: "dev-udp".to_owned(),
            uuid: b"uuid".to_vec().into(),
            pk: b"pk".to_vec().into(),
            ..Default::default()
        };
        assert_eq!(rs.register_pk(rk, udp_addr).await, Some(OK));
        assert!(!s.rs.has_ws_session("dev-udp").await);

        let mut requester = Client::connect(s.ws, "10.5.0.2").await;
        requester.send(punch_hole_request("dev-udp")).await;
        match tokio::time::timeout(Duration::from_secs(2), s.udp.recv()).await {
            Ok(Some(Data::Msg(msg, addr))) => {
                assert_eq!(addr, udp_addr);
                assert!(is_punch_hole(&Some(*msg)));
            }
            other => panic!("expected a UDP message, got {other:?}"),
        }
    }

    #[hbb_common::tokio::test]
    async fn closing_the_connection_takes_the_device_offline() {
        let s = TestServer::start().await;
        let mut device = Client::connect(s.ws, "10.6.0.1").await;
        assert_eq!(device.register("dev-closing", b"uuid", b"pk").await, OK);
        drop(device);
        eventually("a closed device keeps its session", || async {
            !s.rs.has_ws_session("dev-closing").await && !s.online("dev-closing").await
        })
        .await;
    }

    #[hbb_common::tokio::test]
    async fn reconnecting_device_keeps_the_newer_session() {
        let _punch_reqs = PUNCH_REQS_TEST_LOCK.lock().await;
        let s = TestServer::start().await;
        let mut old = Client::connect(s.ws, "10.7.0.1").await;
        assert_eq!(old.register("dev-reconnect", b"uuid", b"pk").await, OK);
        let mut new = Client::connect(s.ws, "10.7.0.1").await;
        assert_eq!(new.register("dev-reconnect", b"uuid", b"pk").await, OK);

        // The server ends the older connection, and that must not take the newer one with it.
        assert!(old.recv().await.is_none());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(s.rs.has_ws_session("dev-reconnect").await);
        assert!(s.online("dev-reconnect").await);

        let mut requester = Client::connect(s.ws, "10.7.0.2").await;
        requester.send(punch_hole_request("dev-reconnect")).await;
        assert!(is_punch_hole(&new.recv().await));
    }

    #[hbb_common::tokio::test]
    async fn another_uuid_cannot_take_over_a_device() {
        let _punch_reqs = PUNCH_REQS_TEST_LOCK.lock().await;
        let s = TestServer::start().await;
        let mut device = Client::connect(s.ws, "10.8.0.1").await;
        assert_eq!(device.register("dev-victim", b"uuid", b"pk").await, OK);

        // Same claimed address, same key, but not the uuid the device registered with.
        let mut attacker = Client::connect(s.ws, "10.8.0.1").await;
        assert_eq!(
            attacker.register("dev-victim", b"other-uuid", b"pk").await,
            UUID_MISMATCH
        );

        let mut requester = Client::connect(s.ws, "10.8.0.2").await;
        requester.send(punch_hole_request("dev-victim")).await;
        assert!(is_punch_hole(&device.recv().await));
        assert!(attacker.recv_within(300).await.is_err());
    }

    #[hbb_common::tokio::test]
    async fn key_change_is_only_taken_from_the_known_address() {
        let s = TestServer::start().await;
        let mut device = Client::connect(s.ws, "10.9.0.1").await;
        assert_eq!(device.register("dev-rekey", b"uuid", b"pk").await, OK);

        let mut elsewhere = Client::connect(s.ws, "10.9.0.2").await;
        assert_eq!(
            elsewhere.register("dev-rekey", b"uuid", b"other-pk").await,
            UUID_MISMATCH
        );
        assert!(s.rs.has_ws_session("dev-rekey").await);

        // From the known address the new key is taken, as over UDP. This is why only a trusted
        // proxy may name the address.
        let mut same_address = Client::connect(s.ws, "10.9.0.1").await;
        assert_eq!(same_address.register("dev-rekey", b"uuid", b"other-pk").await, OK);
    }

    #[hbb_common::tokio::test]
    async fn devices_behind_one_address_keep_their_own_sessions() {
        let _punch_reqs = PUNCH_REQS_TEST_LOCK.lock().await;
        let s = TestServer::start().await;
        let mut first = Client::connect(s.ws, "10.10.0.1").await;
        let mut second = Client::connect(s.ws, "10.10.0.1").await;
        assert_eq!(first.register("dev-first", b"uuid-1", b"pk-1").await, OK);
        assert_eq!(second.register("dev-second", b"uuid-2", b"pk-2").await, OK);
        assert!(s.rs.has_ws_session("dev-first").await);
        assert!(s.rs.has_ws_session("dev-second").await);

        let mut requester = Client::connect(s.ws, "10.10.0.2").await;
        requester.send(punch_hole_request("dev-first")).await;
        assert!(is_punch_hole(&first.recv().await));
        assert!(second.recv_within(300).await.is_err());
    }

    #[hbb_common::tokio::test]
    async fn plain_tcp_registration_stays_unsupported() {
        let s = TestServer::start().await;
        let stream = TcpStream::connect(s.tcp).await.unwrap();
        let mut tcp = FramedStream::from(stream, s.tcp);
        tcp.send(&register_pk("dev-plain-tcp", b"uuid", b"pk")).await.unwrap();
        let bytes = tcp.next_timeout(2_000).await.unwrap().unwrap();
        match RendezvousMessage::parse_from_bytes(&bytes).unwrap().union {
            Some(rendezvous_message::Union::RegisterPkResponse(res)) => {
                assert_eq!(res.result.enum_value().unwrap(), NOT_SUPPORT);
            }
            other => panic!("expected RegisterPkResponse, got {other:?}"),
        }
        assert!(!s.rs.has_ws_session("dev-plain-tcp").await);
        assert!(!s.online("dev-plain-tcp").await);
    }

    #[hbb_common::tokio::test]
    async fn websocket_device_is_never_asked_for_its_lan_address() {
        let _punch_reqs = PUNCH_REQS_TEST_LOCK.lock().await;
        let s = TestServer::start().await;
        // The device shows the address the TCP requester below connects from. For a UDP device
        // that means "same network" and FetchLocalAddr.
        let mut device = Client::connect(s.ws, "127.0.0.1").await;
        assert_eq!(device.register("dev-same-net", b"uuid", b"pk").await, OK);

        let stream = TcpStream::connect(s.tcp).await.unwrap();
        let mut requester = FramedStream::from(stream, s.tcp);
        requester.send(&punch_hole_request("dev-same-net")).await.unwrap();
        assert!(is_punch_hole(&device.recv().await));
    }

    #[hbb_common::tokio::test]
    async fn session_limit_refuses_further_devices() {
        let s = TestServer::start().await;
        let mut devices = Vec::new();
        for i in 0..*MAX_SESSIONS {
            let mut device = Client::connect(s.ws, &format!("10.13.0.{}", i + 1)).await;
            assert_eq!(device.register(&format!("dev-limit-{i}"), b"uuid", b"pk").await, OK);
            devices.push(device);
        }
        let mut one_more = Client::connect(s.ws, "10.13.0.100").await;
        assert_eq!(one_more.register("dev-limit-more", b"uuid", b"pk").await, SERVER_ERROR);
        assert!(!s.rs.has_ws_session("dev-limit-more").await);

        // A device that already has a session may still reconnect.
        let mut again = Client::connect(s.ws, "10.13.0.1").await;
        assert_eq!(again.register("dev-limit-0", b"uuid", b"pk").await, OK);
    }

    #[hbb_common::tokio::test]
    async fn one_source_cannot_fill_the_table() {
        let s = TestServer::start().await;
        let mut devices = Vec::new();
        // One IPv6 network, a different address for every device.
        for i in 0..*MAX_SESSIONS_PER_SOURCE {
            let mut device = Client::connect(s.ws, &format!("2001:db8:0:17:{}::1", i + 1)).await;
            assert_eq!(device.register(&format!("dev-source-{i}"), b"uuid", b"pk").await, OK);
            devices.push(device);
        }
        let mut one_more = Client::connect(s.ws, "2001:db8:0:17:ffff::9").await;
        assert_eq!(one_more.register("dev-source-more", b"uuid", b"pk").await, SERVER_ERROR);
        assert!(!s.rs.has_ws_session("dev-source-more").await);

        // Another network still gets in, and so does a device of the full one that reconnects.
        let mut elsewhere = Client::connect(s.ws, "2001:db8:0:18::1").await;
        assert_eq!(elsewhere.register("dev-source-elsewhere", b"uuid", b"pk").await, OK);
        let mut again = Client::connect(s.ws, "2001:db8:0:17:1::1").await;
        assert_eq!(again.register("dev-source-0", b"uuid", b"pk").await, OK);
    }

    #[test]
    fn source_is_the_ipv4_address_or_the_ipv6_network() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert_eq!(source_of(ip("203.0.113.7")), ip("203.0.113.7"));
        assert_eq!(source_of(ip("::ffff:203.0.113.7")), ip("203.0.113.7"));
        assert_eq!(source_of(ip("2001:db8:1:2:3:4:5:6")), ip("2001:db8:1:2::"));
    }

    #[hbb_common::tokio::test]
    async fn proxy_connection_without_client_address_is_refused() {
        let s = TestServer::start().await;
        let request = format!("ws://{}", s.ws).into_client_request().unwrap();
        let stream = TcpStream::connect(s.ws).await.unwrap();
        assert!(tokio_tungstenite::client_async(request, stream).await.is_err());
    }

    #[hbb_common::tokio::test]
    async fn repeated_refusals_close_the_connection() {
        let s = TestServer::start().await;
        let mut device = Client::connect(s.ws, "10.14.0.1").await;
        assert_eq!(device.register("dev-guarded", b"uuid", b"pk").await, OK);

        let mut attacker = Client::connect(s.ws, "10.14.0.2").await;
        for _ in 0..MAX_FAILED_REGISTRATIONS {
            assert_eq!(
                attacker.register("dev-guarded", b"guess", b"pk").await,
                UUID_MISMATCH
            );
        }
        assert!(attacker.recv().await.is_none());
        assert!(s.rs.has_ws_session("dev-guarded").await);
    }

    #[hbb_common::tokio::test]
    async fn connection_without_a_session_may_only_register() {
        let s = TestServer::start().await;
        let mut client = Client::connect(s.ws, "10.15.0.1").await;
        // Refused: an id has six characters at least.
        assert_eq!(client.register("short", b"uuid", b"pk").await, UUID_MISMATCH);
        client.ws.send(WsMessage::Binary(Bytes::new())).await.unwrap();
        assert!(client.recv().await.is_none());
    }

    #[hbb_common::tokio::test]
    async fn device_can_move_to_another_id_on_its_connection() {
        let s = TestServer::start().await;
        let mut device = Client::connect(s.ws, "10.16.0.1").await;
        assert_eq!(device.register("dev-old-id", b"uuid", b"pk").await, OK);
        assert_eq!(device.register("dev-new-id", b"uuid", b"pk").await, OK);
        assert!(s.rs.has_ws_session("dev-new-id").await);
        assert!(s.online("dev-new-id").await);
        assert!(!s.rs.has_ws_session("dev-old-id").await);
        assert!(!s.online("dev-old-id").await);
    }
}
