# Testumgebung

Docker-Compose-Projekt mit RustDesk-Server (aus dem Arbeitsstand gebaut), Reverse-Proxy und zwei Linux-Clients. Läuft lokal und berührt keinen echten Server.

## Aufbau

| Dienst | Inhalt |
|---|---|
| `server` | Besitzt die Adresse `rustdesk.test` und setzt die Server-Firewall. |
| `hbbs`, `hbbr` | Aus dem Repo gebaut, teilen sich die Adresse von `server`. |
| `proxy` | Caddy mit TLS 1.3 auf 443, leitet `/ws/id` an 21118 und `/ws/relay` an 21119. |
| `controlled` | RustDesk-Client unter Xvfb, die gesteuerte Seite. |
| `controller` | RustDesk-Client unter Xvfb, die steuernde Seite. |

Der Proxy stellt sein Zertifikat aus einer eigenen Test-CA aus. Die Clients tragen diese CA beim Start als vertrauenswürdig ein, damit die normale Zertifikatsprüfung greift.

## Einstellungen

Über Umgebungsvariablen beim Start:

| Variable | Werte | Bedeutung |
|---|---|---|
| `SERVER_FW` | Profil | Firewall vor dem Server (eingehend) |
| `CONTROLLED_FW`, `CONTROLLER_FW` | Profil | Firewall im Netz des Clients (ausgehend) |
| `CONTROLLED_WS`, `CONTROLLER_WS` | `Y`, `N` | „WebSocket verwenden“ und API-Server `https://rustdesk.test` |
| `PROXY_CONF` | Dateiname in `proxy/` | Proxy-Konfiguration, Standard `Caddyfile` |

Firewall-Profile (`fw.sh`):

| Profil | Wirkung |
|---|---|
| `open` | keine Einschränkung |
| `only-443` | nur TCP 443 |
| `web` | nur TCP 80 und 443 |
| `no-udp` | UDP gesperrt |
| `no-443` | alles außer TCP 443 |
| `no-ws-direct` | 21118 und 21119 gesperrt (Soll-Zustand am Server) |
| `blocked` | nichts geht |

## Von Hand

```bash
cd testenv
docker compose build
CONTROLLED_WS=Y CONTROLLED_FW=only-443 docker compose up -d
docker compose logs -f controlled
docker compose exec controlled rustdesk --get-id
docker compose down -v        # -v verwirft Schlüssel, Peer-Datenbank und Test-CA
```

## Szenarien automatisch

```bash
./run.sh --list               # Szenarien auflisten
./run.sh                      # alle Szenarien
./run.sh regression zielbild  # ausgewählte Szenarien
```

`scenarios.tsv` legt pro Szenario die Einstellungen und das Soll-Ergebnis fest. Geprüft wird zweistufig:

- **registriert:** `hbbs` protokolliert die erste Registrierung der ID des gesteuerten Clients.
- **sitzung:** der steuernde Client meldet das erste empfangene Videobild.

Jedes Szenario startet die Umgebung frisch. Bei einer Abweichung liegen die Logs aller Dienste unter `out/<name>/`. Der Rückgabewert ist 0, wenn alle Szenarien das Soll-Ergebnis liefern.

Nach einer Änderung am Server-Code vor dem Lauf neu bauen: `docker compose build hbbr`.
