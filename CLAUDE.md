# rustdesk-server (Fork)

Fork von `rustdesk/rustdesk-server` (AGPL-3.0). Einziger Zweck: `hbbs` so erweitern, dass sich Geräte über WebSocket registrieren können und der Server vollständig über TCP 443 nutzbar ist. Umfang, Arbeitspakete und offene Punkte stehen in `PLAN.md`.

Die Regeln des Originals gelten weiter: @AGENTS.md

## Zweige und Remotes

- `upstream`: das Original. `master` folgt `upstream/master` und bekommt keine eigenen Commits.
- `meltingplot`: Original plus unsere Commits. Wird auf neue Stände des Originals rebased, nicht gemergt.
- `origin`: unser öffentlicher Fork `Meltingplot/rustdesk-server`.
- `libs/hbb_common` ist ein Submodul (Protokoll und gemeinsamer Code mit dem Client). Dort nichts ändern.

## Bauen und Testen

```bash
git submodule update --init --recursive
cargo build --release        # erzeugt hbbs, hbbr, rustdesk-utils
cargo test
cargo test <name>            # einzelner Test
```

Ende-zu-Ende-Tests mit echten RustDesk-Clients laufen in Docker Compose, siehe `testenv/README.md`:

```bash
cd testenv
docker compose build hbbr    # Server aus dem Arbeitsstand bauen
./run.sh                     # alle Szenarien aus scenarios.tsv
./run.sh zielbild            # ein Szenario
```

## Aufbau

| Binary | Einstieg | Aufgabe |
|---|---|---|
| `hbbs` | `src/main.rs` → `src/rendezvous_server.rs` | ID-/Rendezvous-Server |
| `hbbr` | `src/hbbr.rs` → `src/relay_server.rs` | Relay |
| `rustdesk-utils` | `src/utils.rs` | Schlüssel erzeugen und prüfen, `doctor` |

Ports von `hbbs`, abgeleitet vom Hauptport (Standard 21116): NAT-Test und Admin-Kommandos auf Port − 1, WebSocket auf Port + 2. `hbbr` lauscht auf 21117, WebSocket auf Port + 2.

In `rendezvous_server.rs`:

- `handle_udp`: Registrierung der Geräte (`RegisterPeer` etwa alle 12 s, `RegisterPk`).
- `handle_tcp`: Nachrichten über TCP und WebSocket; `handle_listener_inner` nimmt die Verbindungen an.
- `tcp_punch`: kurzlebige Verbindungen der steuernden Seite, nach Adresse abgelegt.
- `REG_TIMEOUT` (30 s): ein Gerät gilt als online, solange `last_reg_time` jünger ist.
- `check_cmd`: Admin-Kommandos, nur über Loopback erreichbar (`handle_listener2`).

`src/peer.rs` hält die Geräte im Speicher und schreibt über `src/database.rs` nach SQLite. Der Online-Status steht nur im Speicher.

Unsere Ergänzungen:

- `src/rendezvous_server/ws_session.rs`: Registrierung über WebSocket. Ein Gerät, das sich am WebSocket-Port registriert, behält die Verbindung als Sitzung; `PunchHole` und `RequestRelay` gehen darüber statt per UDP. Der Server schickt alle 12 s eine leere Nachricht, die Antwort hält das Gerät online.
- `register_pk` in `rendezvous_server.rs`: die Registrierungsprüfung, von UDP und WebSocket gemeinsam genutzt.
- `src/trusted_proxy.rs`: `X-Real-IP` und `X-Forwarded-For` gelten nur von Adressen aus `TRUSTED_PROXIES`, in `hbbs` und `hbbr`.

Neue Einstellungen (Umgebungsvariable oder `.env`, wie die übrigen):

| Name | Standard | Bedeutung |
|---|---|---|
| `TRUSTED_PROXIES` | Loopback | Adressen oder Netze des Reverse-Proxys, durch Komma getrennt. Läuft der Proxy in einem eigenen Container, muss dessen Adresse hier stehen, sonst sieht der Server alle Clients unter der Proxy-Adresse. |
| `MAX_WS_SESSIONS` | 10000 | Obergrenze gleichzeitiger Geräte-Sitzungen über WebSocket. |

## Verhalten des Clients nachschlagen

Der Pro-Server ist nicht offen; maßgeblich ist, was der Client erwartet.

- URL-Bildung im WebSocket-Modus: `check_ws` in `libs/hbb_common/src/websocket.rs`.
- Registrierung und Heartbeat: `start_tcp` in `src/rendezvous_mediator.rs` des Repos `rustdesk/rustdesk` (nicht Teil dieses Repos).

## Regeln für diesen Fork

- Abstand zum Original klein halten: neuer Code in eigene Funktionen und möglichst eigene Dateien, bestehende Zeilen nur ändern, wo es nötig ist.
- Die Registrierungsprüfungen für UDP und WebSocket laufen über dieselbe Funktion. Keine Prüfung für WebSocket abschwächen oder auslassen.
- Geräte-Sitzungen werden nur nach Geräte-ID zugeordnet und erst nach bestandener Registrierung gebunden. Keine Adresse, auch keine aus einem Header, darf über die Zustellung entscheiden. Die Regeln stehen in `PLAN.md` unter „Sicherheitsanforderungen“; jede hat einen Test, der den Angriff versucht.
- `X-Real-IP` zählt in der Registrierung als Merkmal. Die WebSocket-Ports sind nur hinter einem Reverse-Proxy zu betreiben, der den Header überschreibt.
- `Cargo.lock` ist gegenüber dem Original mit `cargo update` aktualisiert, `Cargo.toml` nicht. Bei einem Konflikt im Rebase die Datei des Originals nehmen und `cargo update` neu ausführen, dann `cargo audit`, `cargo test` und `testenv/run.sh`.
- Das Datenbankschema nicht ändern, damit der Rückweg auf das Original-Image offen bleibt.
- Jede Verhaltensänderung braucht einen Test; das veröffentlichte Image hängt an bestandenen Tests.
- Keine Zugangsdaten, Schlüssel oder internen Serverdetails in dieses Repo; es wird veröffentlicht.
