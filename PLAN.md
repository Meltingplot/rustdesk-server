# Plan: Geräte-Registrierung über WebSocket (443-only-Modus)

Stand: 2026-12-15. Basis: `upstream/master` bei `691a45e` (1.1.16 plus 27 Commits, Cargo-Version 1.1.17).

## Ziel

RustDesk-Clients sollen unseren selbst gehosteten Server vollständig über TCP 443 nutzen können, als steuernde und als gesteuerte Seite. Das entspricht dem Bereitstellungsmodus aus der RustDesk-Doku, in dem nur 443 offen ist und alle Verbindungen über das WSS-Relay laufen.

Clients ohne WebSocket-Option arbeiten unverändert weiter über UDP 21116 und TCP 21116/21117 und können sich mit WebSocket-Clients in beide Richtungen verbinden.

## Ausgangslage

- **Gesteuerte Seite geht nicht.** Ein Client mit `allow-websocket=Y` registriert sich über die WebSocket-Verbindung statt per UDP (`start_tcp` in `rendezvous_mediator.rs` des Clients). `hbbs` beantwortet `RegisterPk` über TCP/WebSocket in `handle_tcp` mit `NOT_SUPPORT`. Das Gerät wird nie online.
- **Steuernde Seite geht bereits.** `PunchHoleRequest`, `RequestRelay` und `RelayResponse` verarbeitet `handle_tcp` auch über WebSocket, und `hbbr` koppelt eine WebSocket- mit einer TCP-Seite. Aus dem Code abgeleitet, noch nicht getestet.
- **Doku bestätigt es.** `allow-websocket` ist laut RustDesk-Doku nur mit dem Pro-Server ab 1.5.7 verfügbar.
- **Vorlage vorhanden.** Der Fork `lejianwen/rustdesk-server` (Zweig `forapi`) hat die Registrierung über WebSocket umgesetzt. Er ordnet Sitzungen nach Adresse statt nach ID zu und liegt seit September 2025 hinter dem Original, deshalb dient er nur als Referenz.

## Entscheidungen

| Frage | Entscheidung |
|---|---|
| Transport | Nur WSS über 443. Reines TCP 21116 ohne WebSocket bleibt bei `NOT_SUPPORT`. |
| Zusatzfunktionen | Nur-lesende Geräte-Übersicht. Kein API-Server, kein Web-Client. |
| Plattformen | Windows und Linux, jeweils in beiden Rollen. |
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

Sicherheitsrahmen: `hbbs` und `hbbr` übernehmen `X-Real-IP` ungeprüft. Die Ports 21118 und 21119 dürfen deshalb nur noch für den Proxy erreichbar sein, sonst lassen sich IP-Blocker und Ratenbegrenzung umgehen.

## Arbeitspakete

Schätzung in Personentagen für jemanden mit Rust- und Tokio-Erfahrung.

### 1. Fork und CI (0,5–1)

- Rust-Toolchain bereitstellen (lokal ist keine installiert) oder Build im Container.
- Öffentlichen Fork auf GitHub anlegen, als `origin` eintragen, `meltingplot` als Standardzweig.
- Eigener Workflow in neuer Datei: `cargo test`, dann Image im Aufbau von `docker-classic` mit `hbbs`, `hbbr` und `rustdesk-utils`, Veröffentlichung in der Registry.
- `latest` nur setzen, wenn die Tests bestanden sind.
- Den Workflow `build.yaml` des Originals im Fork deaktivieren statt ändern; er erwartet Docker-Hub-Zugangsdaten.

Fertig, wenn: ein unveränderter Build aus dem Fork als Image vorliegt und auf der Testinstanz läuft.

### 2. `hbbs`-Patch (2–3)

Die sieben Punkte der Lösungsskizze.

Fertig, wenn: ein WebSocket-Client sich registriert, online angezeigt wird, eine Verbindungsanfrage erhält und nach Verbindungsabbruch innerhalb von `REG_TIMEOUT` offline ist.

### 3. Automatische Tests (1–1,5)

Im Prozess gestarteter Server, Test-Clients nach dem Muster der vorhandenen WebSocket-Tests in `relay_server.rs`:

- Registrierung über WebSocket: OK, UUID-Konflikt, zu häufig.
- `PunchHoleRequest` und `RequestRelay` kommen beim WebSocket-Gerät an.
- Heartbeat hält das Gerät online; Verbindungsende setzt es offline.
- Wiederverbindung: neue Sitzung bleibt bestehen, wenn die alte endet.
- UDP-Gerät unverändert; reines TCP weiter `NOT_SUPPORT`.
- Gemischt: WebSocket-Anfrage an UDP-Gerät und umgekehrt.

Fertig, wenn: die Tests im CI laufen und die Veröffentlichung des Images davon abhängt.

### 4. Geräte-Übersicht (0,5)

- Neues Admin-Kommando `peers` in `check_cmd`: ID, IP, Online-Status, Transportweg (UDP oder WSS), Zeit seit letzter Registrierung.
- Das Admin-Kommando ist nur über Loopback auf dem NAT-Test-Port erreichbar, und das Classic-Image enthält keine Shell. Deshalb bekommt `rustdesk-utils` einen Unterbefehl, der das Kommando sendet, aufrufbar per `docker exec`.
- Nur lesend, keine Schlüssel in der Ausgabe.

Fertig, wenn: ein Aufruf vom Arbeitsrechner die Liste liefert.

### 5. Proxy und Testinstanz (0,5)

- Reverse-Proxy mit automatischem Zertifikat auf 80/443, Pfade `/ws/id` und `/ws/relay`, Lese-Timeout mindestens 120 s, `X-Real-IP` wird vom Proxy überschrieben.
- Testinstanz mit eigenem Schlüssel und eigener Subdomain, getrennt vom Produktivserver.

Fertig, wenn: `wss://<testdomain>/ws/id` den WebSocket-Handshake beantwortet.

### 6. Client-Tests (1–1,5, plus 2–3 Kalendertage Dauerlauf)

Client-Einstellungen: ID-Server und Key wie üblich, `allow-websocket=Y`, API-Server `https://<domain>`. Ohne `https` im API-Server wählt der Client `ws://` auf Port 80 (`check_ws` in `libs/hbb_common/src/websocket.rs`).

| Steuernd → Gesteuert | Windows → Linux | Linux → Windows |
|---|---|---|
| WSS → WSS | ☐ | ☐ |
| WSS → UDP | ☐ | ☐ |
| UDP → WSS | ☐ | ☐ |
| UDP → UDP (Regression) | ☐ | ☐ |

Zusätzlich je einmal:

- Gesteuertes Gerät hinter einer Firewall, die ausgehend nur TCP 443 erlaubt.
- Dateitransfer und Zwischenablage über WSS.
- Neustart von `hbbs`: Geräte sind ohne Eingriff wieder online.
- Neustart des Proxys und Netzwechsel am Client.
- Dauerlauf: WSS-Gerät bleibt über 48 Stunden online und erreichbar.
- Falscher Key: Client meldet „Key mismatch“.

Fertig, wenn: alle Felder abgehakt sind und der Dauerlauf ohne Abbruch durchgelaufen ist.

### 7. Umstellung des Produktivservers (0,5)

- Vorher `who` prüfen und ein Wartungsfenster vereinbaren; die Umstellung trennt alle Sitzungen.
- Proxy-Container ergänzen, Image von `rustdesk/rustdesk-server` auf das eigene umstellen, Veröffentlichung von 21118 und 21119 entfernen.
- Schlüssel und Peer-Datenbank bleiben unverändert.
- Rückweg: Image-Zeile zurücksetzen und Container neu erstellen; die Datenbank ist kompatibel, weil das Schema nicht geändert wird.
- Betriebsdokumentation nachziehen.

**Summe: 6–9 Personentage.**

## Pflege

- Das Original hatte von Januar 2025 bis Juli 2026 vier Releases; `rendezvous_server.rs` wurde im letzten Jahr knapp 20-mal geändert.
- Pro Release: `meltingplot` auf den neuen Stand rebasen, Tests, Image. Ohne Konflikte etwa eine Stunde, mit Konflikten bis zu einem halben Tag.
- Neuen Code in eigene Funktionen und, wo möglich, eigene Dateien legen, damit Rebase-Konflikte selten bleiben.
- AGPL-3.0: Der Quellcode des laufenden Servers bleibt öffentlich.

## Risiken

- **Protokoll nur aus dem Client ablesbar.** Der Pro-Server ist nicht offen. Heartbeat-Richtung und `keep_alive` stammen aus dem Client-Quellcode und sind am echten Client noch nicht geprüft.
- **API-Server-Einstellung.** Mit gesetztem API-Server ruft der Client Endpunkte auf, die es beim OSS-Server nicht gibt. Zu prüfen ist, ob Antworten mit 404 vom Proxy folgenlos bleiben.
- **Automatische Updates.** watchtower zieht jedes neue `latest`. Ein fehlerhaftes Image trennt alle Geräte, deshalb hängt `latest` an den Tests aus Paket 3.
- **Annäherung an Pro.** Das Original kann die Client-Seite jederzeit so ändern, dass sie mehr vom Pro-Server erwartet.

## Offene Punkte

1. GitHub-Konto oder Organisation für den öffentlichen Fork.
2. Testinstanz auf eigener kleiner VM oder als zweites Compose-Projekt auf dem Produktivserver. Empfehlung: eigene VM, nach der Umstellung gelöscht.
3. Basis des ersten Produktiv-Images: Stand von `upstream/master` oder das nächste Release des Originals. Empfehlung: gegen `master` entwickeln und zum Zeitpunkt der Umstellung entscheiden.
4. Mindestversion des Clients (Doku nennt 1.4.0, der Fork 1.4.1); im Test festhalten.
