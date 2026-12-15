# Plan: Geräte-Registrierung über WebSocket (443-only-Modus)

Stand: 2026-12-15. Basis: `upstream/master` bei `691a45e` (1.1.16 plus 27 Commits, Cargo-Version 1.1.17).

## Ziel

RustDesk-Clients sollen unseren selbst gehosteten Server vollständig über TCP 443 nutzen können, als steuernde und als gesteuerte Seite. Das entspricht dem Bereitstellungsmodus aus der RustDesk-Doku, in dem nur 443 offen ist und alle Verbindungen über das WSS-Relay laufen.

Clients ohne WebSocket-Option arbeiten unverändert weiter über UDP 21116 und TCP 21116/21117 und können sich mit WebSocket-Clients in beide Richtungen verbinden.

## Ausgangslage

- **Gesteuerte Seite geht nicht.** Ein Client mit `allow-websocket=Y` registriert sich über die WebSocket-Verbindung statt per UDP (`start_tcp` in `rendezvous_mediator.rs` des Clients). `hbbs` beantwortet `RegisterPk` über TCP/WebSocket in `handle_tcp` mit `NOT_SUPPORT`. Das Gerät wird nie online.
- **Steuernde Seite geht bereits.** `PunchHoleRequest`, `RequestRelay` und `RelayResponse` verarbeitet `handle_tcp` auch über WebSocket, und `hbbr` koppelt eine WebSocket- mit einer TCP-Seite. Aus dem Code abgeleitet, noch nicht getestet.
- **Doku bestätigt es.** `allow-websocket` ist laut RustDesk-Doku nur mit dem Pro-Server ab 1.5.7 verfügbar.
- **Fork nur als Beleg der Machbarkeit.** Der Fork `lejianwen/rustdesk-server` (Zweig `forapi`) hat die Registrierung über WebSocket umgesetzt, liegt aber seit September 2025 hinter dem Original und ordnet Sitzungen nach Adresse zu. Hinter einem Proxy ist sein Schlüssel die IP aus `X-Real-IP` mit Port 0. Zwei Geräte hinter derselben öffentlichen IP überschreiben sich damit gegenseitig, und wer den Header setzen kann, übernimmt die Zustellung für ein fremdes Gerät, ohne irgendein Geheimnis zu kennen. Dieser Ansatz wird nicht übernommen.

## Entscheidungen

| Frage | Entscheidung |
|---|---|
| Transport | Nur WSS über 443. Reines TCP 21116 ohne WebSocket bleibt bei `NOT_SUPPORT`. |
| Zusatzfunktionen | Nur-lesende Geräte-Übersicht. Kein API-Server, kein Web-Client. |
| Plattformen | Linux als gesteuerte und als steuernde Seite, Windows nur als steuernde Seite. |
| Testumgebung | Docker Compose mit Server, Proxy und Linux-Clients; Firewall-Profile für Server und Clients. Keine eigene VM. |
| Pflege | Öffentlicher Fork mit CI, das Image zieht watchtower. Kein Pull Request an das Original. |
| Vorgehen | Kleiner Patch auf dem OSS-Server, kein Neubau. |

## Lösungsskizze

```
Client (allow-websocket=Y)
   │  wss://<domain>/ws/id      wss://<domain>/ws/relay
   ▼
Reverse-Proxy :443 (TLS, setzt X-Real-IP)
   │  /ws/id → hbbs:21118       /ws/relay → hbbr:21119
   ▼
hbbs: Registrierung + Dauersitzung pro Geräte-ID        hbbr: unverändert
```

Änderungen nur in `hbbs` (`src/rendezvous_server.rs`, `src/peer.rs`):

1. **Registrierung teilen.** Die Prüfungen aus dem UDP-Zweig von `handle_udp` (ID-Länge, IP-Blocker, UUID- und Key-Vergleich, Ratenbegrenzung, IP-Wechsel) in eine gemeinsame Funktion auslagern. Der WebSocket-Zweig ruft dieselbe Funktion auf, damit keine zweite, schwächere Prüfung entsteht.
2. **Dauersitzung.** Nach erfolgreichem `RegisterPk` über WebSocket bleibt die Verbindung offen. Eine Tabelle Geräte-ID → Sitzung (Sendekanal plus Sitzungsnummer) ersetzt für dieses Gerät die UDP-Adresse als Zustellweg.
3. **Heartbeat.** Der Client beendet die Verbindung, wenn er länger als das 1,5-Fache von `keep_alive` (Standard 60 s) nichts empfängt, und beantwortet leere Nachrichten mit einer leeren Nachricht. Der Server sendet deshalb regelmäßig eine leere Nachricht und frischt bei jeder Antwort `last_reg_time` auf. Das Intervall muss unter `REG_TIMEOUT` (30 s) liegen, damit die vorhandene Online-Prüfung unverändert bleibt.
4. **Zustellung.** Wo `hbbs` heute per `Data::Msg` an die UDP-Adresse des Zielgeräts sendet (`PunchHole`, `FetchLocalAddr`, `RequestRelay`), entscheidet eine Hilfsfunktion: WebSocket-Sitzung, falls vorhanden, sonst UDP.
5. **Kein LAN-Pfad.** Für WebSocket-Ziele wird nie `FetchLocalAddr` gesendet; diese Clients gehen ohnehin immer über das Relay.
6. **Aufräumen.** Bei Verbindungsende wird die Sitzung entfernt und das Gerät offline gesetzt. Eine neue Sitzung desselben Geräts ersetzt die alte; die Sitzungsnummer verhindert, dass das Aufräumen der alten die neue entfernt.
7. **Grenzen.** Obergrenze für gleichzeitige Sitzungen, begrenzter Sendekanal pro Sitzung, unregistrierte Verbindungen laufen wie bisher nach 30 s ab.

## Sicherheitsanforderungen

Eine WebSocket-Sitzung ist der Zustellweg für Verbindungsanfragen an ein Gerät. Wer sie übernimmt, macht das Gerät unerreichbar und sieht, wer sich wann verbinden will. Den Inhalt einer Sitzung kann er nicht lesen, solange er den privaten Schlüssel des Geräts nicht hat. Daraus folgen feste Regeln:

1. **Zuordnung nur nach Geräte-ID.** Die Sitzungstabelle hat die ID als Schlüssel. Keine Adresse, weder die echte noch die aus einem Header, entscheidet darüber, an welche Verbindung zugestellt wird.
2. **Bindung erst nach bestandener Registrierung.** Eine Verbindung wird einer ID erst zugeordnet, nachdem `RegisterPk` dieselben Prüfungen bestanden hat wie über UDP: gespeicherte UUID stimmt, und ein Schlüsselwechsel wird nur von der zuletzt bekannten IP angenommen.
3. **Ersetzen nur über denselben Weg.** Eine bestehende Sitzung wird ausschließlich durch eine neue Verbindung ersetzt, die Regel 2 für dieselbe ID erfüllt. Das Ende einer alten Verbindung räumt nie eine neuere Sitzung ab (Sitzungsnummer).
4. **Header nur vom Proxy.** `hbbs` und `hbbr` übernehmen `X-Real-IP` heute ungeprüft. Weil die IP in Regel 2 als Merkmal zählt, wird der Header künftig nur ausgewertet, wenn die Verbindung von einer als Proxy eingetragenen Adresse kommt; sonst gilt die echte Gegenstelle. Das schützt auch dann, wenn der Port versehentlich offen bleibt.
5. **Ports zu.** 21118 und 21119 sind nur für den Proxy erreichbar, und der Proxy überschreibt `X-Real-IP`.
6. **Ein Header, ein Eintrag.** Gelesen wird genau ein Header (`REAL_IP_HEADER`, Standard `X-Real-IP`) und davon der letzte Eintrag, also der, den der Proxy selbst geschrieben hat. Einen zweiten Header als Ersatz zu lesen, ließe den Client seine Adresse wählen, sobald der Proxy nur einen von beiden setzt. Nennt ein eingetragener Proxy keine Client-Adresse, wird die Verbindung abgewiesen statt unter der Proxy-Adresse gezählt.
7. **Kein Vertrauen ohne Eintrag.** Ohne `TRUSTED_PROXIES` wird keinem Header geglaubt, auch nicht über Loopback.
8. **Grenzen für Sitzungen.** Höchstens `MAX_WS_SESSIONS` insgesamt und `MAX_WS_SESSIONS_PER_SOURCE` je Quelle (IPv4-Adresse oder IPv6-/64-Netz), geprüft unter derselben Sperre wie das Eintragen. Ein Gerät mit bestehender Sitzung darf sie immer ersetzen.
9. **Keine neuen Adress-Schlüssel.** Das Original legt kurzlebige Verbindungen der steuernden Seite nach Adresse ab (`tcp_punch`). Das bleibt unverändert, wird aber nicht auf Geräte-Sitzungen ausgedehnt.

Jede Regel bekommt einen Test, der den Angriff versucht: fremde UUID für eine vergebene ID, zweite Verbindung mit derselben vorgetäuschten Adresse, gefälschter Header von einer Nicht-Proxy-Adresse, Schlüsselwechsel von fremder IP.

Bekannte Grenze der Sitzungsgrenzen: Wer über viele Netze verfügt, kann die Tabelle trotzdem füllen; neue Geräte werden dann abgewiesen, bestehende Sitzungen bleiben. Über UDP hat das Original gar keine Obergrenze. Zusätzlich kann der Proxy Verbindungen je Adresse begrenzen.

Bekannte Grenze des Originals, die bleibt: Die Registrierung beweist nicht den Besitz des privaten Schlüssels. Wer UUID und Schlüssel eines Geräts kennt, kann dessen ID auch heute schon über UDP von anderer Stelle registrieren.

## Post-Quanten-Kryptografie

Gemessen in der Testumgebung am 2026-12-15, Client 1.5.5 unter Linux:

- **Proxy:** handelt `X25519MLKEM768` aus, wenn die Gegenseite es anbietet (geprüft mit OpenSSL 3.5).
- **Client:** bietet im TLS-Handshake nur `x25519`, `secp256r1` und `secp384r1` an. Ausgehandelt wird TLS 1.3 mit `x25519`. Der Client baut auf rustls mit dem Krypto-Anbieter ring, der kein ML-KEM enthält. Für Windows ist dasselbe zu erwarten, aber nicht gemessen.
- **Innere Schicht:** Die Ende-zu-Ende-Verschlüsselung zwischen den Clients und die Signatur des Serverschlüssels nutzen X25519 und Ed25519 aus libsodium. Das liegt im Client und im Protokoll, nicht im Server.

Folgerung: Mit den offiziellen Clients lässt sich Post-Quanten-Schutz serverseitig nicht herstellen. Der Proxy ist vorbereitet und nutzt das Verfahren von selbst, sobald ein Client es anbietet. Die Testumgebung soll die ausgehandelte Gruppe mitprotokollieren, damit ein Wechsel bei einer neuen Client-Version auffällt.

Nicht im Umfang: ein eigener Client-Build mit anderem Krypto-Anbieter. Er würde nur die TLS-Strecke zum Server absichern, müsste für Windows und Linux gebaut und gepflegt werden und ändert an der inneren Schicht nichts.

## Arbeitspakete

Schätzung in Personentagen für jemanden mit Rust- und Tokio-Erfahrung.

### 1. Fork und CI (0,5–1)

- Der öffentliche Fork `Meltingplot/rustdesk-server` ist als `origin` eingetragen; der Zweig `meltingplot` liegt dort.
- Eigener Workflow `.github/workflows/meltingplot.yml`, nur mit Actions von GitHub selbst:
  - bei jedem Push: `cargo test` im Image `rust:1-trixie`, `cargo audit`, Probe-Build des Images für amd64 und arm64.
  - bei einem veröffentlichten GitHub-Release zusätzlich: Image nach `ghcr.io/meltingplot/rustdesk-server`, Tag = Name des Release-Tags. `latest` nur für vollwertige Releases, nicht für Vorabversionen.
- `latest` hält ein täglicher Lauf aktuell (`meltingplot-rebuild.yml`): Er baut das neueste Release neu, sobald Debian Updates für Pakete des Images hat, und nur dann. Das Dockerfile spielt die Updates selbst ein, weil das Basis-Image `debian:trixie-slim` nur alle ein bis drei Wochen neu gebaut wird; am 2026-12-15 fehlten darin sieben Sicherheitsupdates, darunter glibc und OpenSSL.
- Das Image hängt an bestandenen Tests. `cargo audit` läuft daneben und blockiert kein Release; bekannte, nicht behebbare Meldungen stehen in `.cargo/audit.toml`.
- Das Image entsteht aus `docker-meltingplot/Dockerfile`: Aufbau wie `docker-classic` (Programme in `/usr/bin`, Arbeitsverzeichnis `/root`), aber auf `debian:trixie-slim` statt `scratch` und mit `rustdesk-utils`. Die Testumgebung baut aus derselben Datei, getestet wird also, was veröffentlicht wird.
- Release-Tags heißen `<Version des Originals>-mp<n>`, zum Beispiel `1.1.17-mp1`. Auf dieses Muster reagiert `build.yaml` des Originals nicht; die Datei bleibt unverändert.

Fertig, wenn: ein Build aus dem Fork als Image in der Registry vorliegt.

Stand 2026-12-15: Die Vorabversion `1.1.17-mp1` liegt für amd64 und arm64 in der Registry; das Paket ist öffentlich. `latest` ist noch nicht gesetzt.

Offen: die Ende-zu-Ende-Szenarien laufen noch nicht im CI.

### 2. `hbbs`-Patch (2–3)

Die sieben Punkte der Lösungsskizze und die Sicherheitsanforderungen, einschließlich der Proxy-Liste für `X-Real-IP`.

Fertig, wenn: ein WebSocket-Client sich registriert, online angezeigt wird, eine Verbindungsanfrage erhält und nach Verbindungsabbruch innerhalb von `REG_TIMEOUT` offline ist.

Stand 2026-12-15: umgesetzt in `src/rendezvous_server/ws_session.rs` und `src/trusted_proxy.rs`. In `rendezvous_server.rs` ist die Registrierungsprüfung zur Funktion `register_pk` geworden; sonst sind es wenige Zeilen an fünf Stellen. Abweichungen von der Skizze:

- Der Server setzt `keep_alive` nicht, weil der Heartbeat alle 12 s unter dem Standardwert des Clients bleibt.
- Eine Verbindung ohne Sitzung wird nach drei abgelehnten Registrierungen geschlossen und darf nichts anderes als eine Registrierung senden.
- Registriert ein Gerät auf seiner Verbindung eine andere ID, wandert die Sitzung dorthin.

### 3. Automatische Tests (1–1,5)

Im Prozess gestarteter Server, Test-Clients nach dem Muster der vorhandenen WebSocket-Tests in `relay_server.rs`:

- Registrierung über WebSocket: OK, UUID-Konflikt, zu häufig.
- `PunchHoleRequest` und `RequestRelay` kommen beim WebSocket-Gerät an.
- Heartbeat hält das Gerät online; Verbindungsende setzt es offline.
- Wiederverbindung: neue Sitzung bleibt bestehen, wenn die alte endet.
- UDP-Gerät unverändert; reines TCP weiter `NOT_SUPPORT`.
- Angriffsversuche zu den Sicherheitsanforderungen 1 bis 4 scheitern.
- Gemischt: WebSocket-Anfrage an UDP-Gerät und umgekehrt.

Fertig, wenn: die Tests im CI laufen und die Veröffentlichung des Images davon abhängt.

Stand 2026-12-15: 19 Tests zur Sitzung und 6 zur Proxy-Prüfung. Die Angriffsversuche zu den Sicherheitsanforderungen 1 bis 3 sind abgedeckt, die Anforderungen 4, 6 und 7 über die Tests der Proxy-Prüfung, Anforderung 8 über die Tests der Sitzungsgrenzen. Die Tests laufen im CI (Paket 1).

### 4. Geräte-Übersicht (0,5)

- Neues Admin-Kommando `peers` in `check_cmd`: ID, IP, Online-Status, Transportweg (UDP oder WSS), Zeit seit letzter Registrierung.
- Das Admin-Kommando ist nur über Loopback auf dem NAT-Test-Port erreichbar, und das Classic-Image enthält keine Shell. Deshalb bekommt `rustdesk-utils` einen Unterbefehl, der das Kommando sendet, aufrufbar per `docker exec`.
- Nur lesend, keine Schlüssel in der Ausgabe.

Fertig, wenn: ein Aufruf in der Testumgebung die Liste liefert und die Tests sie zur Prüfung des Online-Status nutzen.

### 5. Testumgebung in Docker Compose (1–1,5)

Liegt in `testenv/` und läuft lokal, ohne den Produktivserver zu berühren.

- **Server:** `hbbs` und `hbbr` aus dem Arbeitsstand gebaut, dazu ein Reverse-Proxy mit TLS auf 443. Alle drei teilen sich eine Adresse unter dem Namen `rustdesk.test`.
- **Proxy:** Pfade `/ws/id` und `/ws/relay`, nur TLS 1.3; `X-Real-IP` wird vom Proxy überschrieben. Die Test-CA wird in den Clients als vertrauenswürdig eingetragen, damit die normale Zertifikatsprüfung greift.
- **Clients:** zwei Linux-Container mit dem offiziellen RustDesk-Client unter Xvfb, einer gesteuert, einer steuernd. Pro Client einstellbar: WebSocket an oder aus, Firewall-Profil.
- **Firewall-Profile:** per `iptables` im jeweiligen Container, für den Server und jeden Client getrennt. Damit lassen sich richtige und falsche Konfigurationen gezielt herstellen.
- **Ablauf:** ein Skript startet ein Szenario, wartet auf die Registrierung, baut eine Sitzung auf und vergleicht das Ergebnis mit der Erwartung.

Fertig, wenn: das Szenario „beide Seiten über UDP“ grün ist und das Szenario „gesteuerte Seite nur 443“ mit dem unveränderten Server erwartungsgemäß rot ist.

Stand 2026-12-15: umgesetzt, 12 Szenarien in `testenv/scenarios.tsv`. Gegen den unveränderten Server liefern 7 das Soll-Ergebnis; die 5 Abweichungen sind genau die Szenarien, die eine Registrierung über WSS brauchen. Steuern über WSS hinter einer Nur-443-Firewall funktioniert bereits mit dem Original. Noch offen: Proxy mit Leerlauf-Timeout, gefälschter `X-Real-IP`, Neustarts und Dauerlauf.

Mit dem Patch aus Paket 2 liefern alle 12 Szenarien das Soll-Ergebnis, auch mit dem auf TLS 1.3 beschränkten Proxy.

### 6. Ende-zu-Ende-Tests (1–1,5, plus 2–3 Kalendertage Dauerlauf)

Client-Einstellungen: ID-Server und Key wie üblich, `allow-websocket=Y`, API-Server `https://<domain>`. Ohne `https` im API-Server wählt der Client `ws://` auf Port 80 (`check_ws` in `libs/hbb_common/src/websocket.rs`).

Automatisch in der Testumgebung, Linux → Linux:

| Szenario | Server-Firewall | Gesteuert | Steuernd | Erwartung |
|---|---|---|---|---|
| Regression | alles offen | UDP, offen | UDP, offen | Sitzung steht |
| Zielbild | alles offen | WSS, nur 443 | WSS, nur 443 | Sitzung steht |
| Doku-Modus | nur 443 offen | WSS | WSS | Sitzung steht |
| Gemischt A | alles offen | WSS, nur 443 | UDP, offen | Sitzung steht |
| Gemischt B | alles offen | UDP, offen | WSS, nur 443 | Sitzung steht |
| Falsch: Client ohne WSS hinter 443-Firewall | alles offen | UDP, nur 443 | beliebig | Gerät offline |
| Falsch: Server nur 443, Client ohne WSS | nur 443 offen | UDP, offen | beliebig | Gerät offline |
| Falsch: 443 gesperrt | alles außer 443 | WSS | beliebig | Gerät offline, kein Rückfall auf UDP |
| Falsch: UDP gesperrt, Client ohne WSS | alles offen | UDP, kein UDP | beliebig | Gerät offline |
| Falsch: Proxy ohne `/ws/relay` | alles offen | WSS | WSS | Gerät online, Sitzung scheitert |
| Falsch: Proxy-Timeout unter 60 s | alles offen | WSS | WSS | Gerät verliert die Registrierung nicht dauerhaft |
| Falsch: WebSocket-Port direkt mit gefälschtem `X-Real-IP` | 21118 offen | – | – | nur als Nachweis, warum der Port geschlossen sein muss |

Zusätzlich in der Testumgebung:

- Neustart von `hbbs`: Geräte sind ohne Eingriff wieder online.
- Neustart des Proxys und kurzer Netzausfall am Client.
- Dauerlauf: WSS-Gerät bleibt über 48 Stunden online und erreichbar.
- Ausgehandelte TLS-Gruppe zwischen Client und Proxy mitprotokollieren.
- Falscher Key: Client meldet „Key mismatch“.

Von Hand, Windows → Linux:

- Windows-Client steuert ein Linux-Gerät, einmal über WSS und einmal über UDP.
- Dateitransfer und Zwischenablage über WSS.

Fertig, wenn: alle Szenarien das erwartete Ergebnis liefern, der Dauerlauf ohne Abbruch durchgelaufen ist und die Windows-Prüfung bestanden ist.

### 7. Umstellung des Produktivservers (0,5)

- Vorher `who` prüfen und ein Wartungsfenster vereinbaren; die Umstellung trennt alle Sitzungen.
- Proxy-Container ergänzen, Image von `rustdesk/rustdesk-server` auf das eigene umstellen, Veröffentlichung von 21118 und 21119 entfernen.
- `TRUSTED_PROXIES` für `hbbs` und `hbbr` auf die Adresse des Proxy-Containers setzen; ohne das sieht der Server alle WSS-Clients unter der Proxy-Adresse, und die Ratenbegrenzung trifft alle gemeinsam. Im Log steht dann bei jeder Verbindung ein Hinweis auf den ignorierten Header.
- Proxy nur mit TLS 1.3 betreiben.
- Schlüssel und Peer-Datenbank bleiben unverändert.
- Rückweg: Image-Zeile zurücksetzen und Container neu erstellen; die Datenbank ist kompatibel, weil das Schema nicht geändert wird.
- Betriebsdokumentation nachziehen.

Stand 2026-12-15: umgestellt auf die Vorabversion `1.1.17-mp1`, Unterbrechung etwa 9 Sekunden. Aufbau:

- Caddy läuft im Netz des Hosts, damit er die echte Client-Adresse sieht, auch über IPv6. Ein Proxy im Compose-Netz sähe IPv6-Clients alle unter der Adresse des Docker-Gateways.
- `hbbs` und `hbbr` veröffentlichen ihre WebSocket-Ports nur auf `127.0.0.1`. Der Proxy kommt bei ihnen unter der Gateway-Adresse des Compose-Netzes an; das Netz hat deshalb ein festes Subnetz, und genau diese eine Adresse steht in `TRUSTED_PROXIES`.
- Geprüft von außen: Zertifikat gültig, TLS 1.2 abgelehnt, `/ws/id` und `/ws/relay` antworten auf den WebSocket-Handshake, 21118 und 21119 nicht erreichbar. Geprüft auf dem Server: Handshake mit Header angenommen, ohne Header abgewiesen.
- Vor der Umstellung fehlte die Freigabe von TCP 80 und 443 in der vorgelagerten Firewall; ohne sie scheitert der Zertifikatsabruf.
- Der neue Server setzt die Rechte der privaten Schlüsseldatei auf 0600.

Test am 2026-12-15 mit echten Clients, während in der vorgelagerten Firewall nur TCP 80 und 443 offen waren (21115 bis 21117 von außen geschlossen): zwei Geräte über WSS registriert, zwei Sitzungen über das Relay aufgebaut. Am Server kam in dieser Zeit ausschließlich Verkehr auf 443 an.

Seit dem Abend des 2026-12-15 folgt der Server `latest`; Watchtower übernimmt Neubauten selbst. Nach der Umstellung hat sich ein Gerät über IPv6 per WSS registriert, im Log steht seine echte IPv6-Adresse.

Offen: Dauerbetrieb über mehrere Tage, Windows als steuernde Seite ausdrücklich festhalten, vollwertiges Release.

**Summe: 6,5–10 Personentage.** Die Testumgebung kostet gegenüber einer einfachen Testinstanz etwa einen halben bis ganzen Tag mehr und ersetzt dafür den größten Teil der Handtests.

## Pflege

- Das Original hatte von Januar 2025 bis Juli 2026 vier Releases; `rendezvous_server.rs` wurde im letzten Jahr knapp 20-mal geändert.
- Pro Release: `meltingplot` auf den neuen Stand rebasen, Tests, Image. Ohne Konflikte etwa eine Stunde, mit Konflikten bis zu einem halben Tag.
- Neuen Code in eigene Funktionen und, wo möglich, eigene Dateien legen, damit Rebase-Konflikte selten bleiben.
- AGPL-3.0: Der Quellcode des laufenden Servers bleibt öffentlich.
- CI führt `cargo audit` aus und meldet neue Einträge.
- `Cargo.lock` weicht vom Original ab. Beim Rebase die Datei des Originals übernehmen und `cargo update` erneut ausführen, statt Konflikte von Hand zu lösen; danach Unit-Tests und Szenarienlauf.
- Die Umstellung auf `sqlx` 0.8 beim Original melden, nicht im Fork durchführen.

## Versionen und Abhängigkeiten

Geprüft am 2026-12-15.

Eigene Dateien (`testenv/`):

| Baustein | Stand | Bewertung |
|---|---|---|
| `alpine` | 3.21 → 3.25 | 3.21 war seit 2026-11-01 ohne Support. Umgestellt. |
| `debian` (Server-Laufzeit, Client) | 12 → 13 | 12 ist nur noch Altversion. Umgestellt. |
| `rust` (Build) | `1-bookworm` → `1-trixie` | folgt der stabilen Rust-Version. |
| `caddy:2` | 2.11.9 | aktuell; folgt der Hauptversion 2. |
| RustDesk-Client | 1.5.5 | aktuell (2026-12-08), mit Prüfsumme festgelegt. |

Nach der Umstellung liefern alle 12 Szenarien weiter das Soll-Ergebnis.

Aus dem Original übernommen, von uns nicht verwendet:

| Baustein | Stand | Aktuell |
|---|---|---|
| `.github/workflows/build.yaml`: `actions-rs/toolchain`, `actions-rs/cargo` | v1 | beide Projekte sind archiviert, letztes Release 2020 |
| `actions/checkout`, `actions/setup-node` | v3, Node 16 | v7 |
| `docker/*`-Actions | v2 bis v5 | v4 bis v7 |
| `softprops/action-gh-release` | v1 | v3 |
| `docker/Dockerfile`: s6-overlay | 3.2.0.0 | 3.2.3.2 |

Der eigene Workflow aus Paket 1 entsteht in einer neuen Datei mit aktuellen Versionen; die Datei des Originals bleibt unverändert und im Fork deaktiviert.

Rust-Abhängigkeiten (`cargo audit` über `Cargo.lock`, 587 Pakete):

- Stand des Originals: 31 Schwachstellenmeldungen, 14 Pakete ohne Pflege, 17 Meldungen zu unsicherem Code. Keine stammt aus unserem Patch; er fügt keine Abhängigkeit hinzu.
- Im Fork ist die Lock-Datei mit `cargo update` aktualisiert (`Cargo.toml` unverändert): 10 Schwachstellenmeldungen, 13 Pakete ohne Pflege, 3 Meldungen zu unsicherem Code. Mit diesem Stand laufen alle Unit-Tests und alle 12 Szenarien, diese zugleich auf den neuen Basis-Images.
- Von den verbleibenden 10 hängen 7 an `sqlx` 0.6 (mitgeliefertes SQLite, `rustls` 0.20, `webpki-roots`, `ring` 0.16); das zu beheben heißt, auf `sqlx` 0.8 umzustellen. `users` hat keine Korrektur. `curve25519-dalek` und `crypto-bigint` werden für Linux nicht gebaut.
- `axum` ist als Abhängigkeit eingetragen, wird im Server-Code aber nicht benutzt.
- Das Submodul `hbb_common` steht auf dem Stand vom 2026-07-26, 152 Commits hinter dessen Hauptzweig. Den Stand legt das Original fest.

Die Einstufung beruht auf den Abhängigkeitswegen, nicht auf einer Analyse der Ausnutzbarkeit.

## Risiken

- **Protokoll nur aus dem Client ablesbar.** Der Pro-Server ist nicht offen. Heartbeat-Richtung und `keep_alive` stammen aus dem Client-Quellcode und sind am echten Client noch nicht geprüft.
- **API-Server-Einstellung.** Mit gesetztem API-Server ruft der Client Endpunkte auf, die es beim OSS-Server nicht gibt. Zu prüfen ist, ob Antworten mit 404 vom Proxy folgenlos bleiben.
- **Automatische Updates.** watchtower zieht jedes neue `latest`. Ein fehlerhaftes Image trennt alle Geräte, deshalb hängt `latest` an den Tests aus Paket 3.
- **Annäherung an Pro.** Das Original kann die Client-Seite jederzeit so ändern, dass sie mehr vom Pro-Server erwartet.

## Offene Punkte

1. Basis des ersten Produktiv-Images: Stand von `upstream/master` oder das nächste Release des Originals. Empfehlung: gegen `master` entwickeln und zum Zeitpunkt der Umstellung entscheiden.
2. Mindestversion des Clients (Doku nennt 1.4.0, der Fork 1.4.1); im Test festhalten. Die Testumgebung nutzt 1.5.5.
