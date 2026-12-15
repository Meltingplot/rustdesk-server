#!/usr/bin/env bash
# Führt Ende-zu-Ende-Szenarien aus scenarios.tsv aus und vergleicht Ist mit Soll.
#   ./run.sh              alle Szenarien
#   ./run.sh NAME...      ausgewählte Szenarien
#   ./run.sh --list       Szenarien auflisten
# Jedes Szenario startet die Umgebung frisch (neue Schlüssel, leere Peer-Datenbank).
# Bei Abweichung liegen die Logs unter out/<name>/.
set -uo pipefail
cd "$(dirname "$0")"

REG_TIMEOUT=${REG_TIMEOUT:-40}          # Sekunden bis zur Registrierung am Server
SESSION_TIMEOUT=${SESSION_TIMEOUT:-60}  # Sekunden bis zum ersten Videobild
PASSWORD=Testenv-1234
FFI_LOG=/root/.local/share/logs/RustDesk/flutter_ffi/rustdesk_rCURRENT.log

scenarios() { grep -v '^#' scenarios.tsv | grep -v '^[[:space:]]*$'; }

if [ "${1:-}" = "--list" ]; then
	scenarios | cut -f1
	exit 0
fi

compose() { docker compose "$@"; }

# Wartet, bis der Client seine Bereit-Zeile ausgibt, und liefert seine ID.
client_id() {
	local svc=$1 line
	for _ in $(seq 90); do
		line=$(compose logs --no-log-prefix "$svc" 2>/dev/null | grep -m1 'entrypoint: bereit' || true)
		if [ -n "$line" ]; then
			sed -E 's/.*id=([^ ]*).*/\1/' <<<"$line"
			return 0
		fi
		sleep 1
	done
	return 1
}

# Registrierung: hbbs protokolliert die erste Registrierung einer ID mit "update_pk <id>".
is_registered() {
	local id=$1
	for _ in $(seq "$REG_TIMEOUT"); do
		compose logs --no-log-prefix hbbs 2>/dev/null | grep -q "update_pk $id " && return 0
		sleep 1
	done
	return 1
}

# Sitzung: der steuernde Client meldet das erste empfangene Videobild.
has_session() {
	local id=$1 timeout=$2
	compose exec -T -d controller bash -c \
		"DISPLAY=:0 XDG_SESSION_TYPE=x11 rustdesk --connect $id --password $PASSWORD >/var/log/rustdesk-connect.log 2>&1"
	for _ in $(seq "$timeout"); do
		compose exec -T controller grep -q 'Received first video frame' "$FFI_LOG" 2>/dev/null && return 0
		sleep 1
	done
	return 1
}

# Weg der Sitzung laut Log des steuernden Clients, nur zur Information.
session_path() {
	local log
	log=$(compose exec -T controller cat "$FFI_LOG" 2>/dev/null || true)
	if grep -q 'Hole Punched' <<<"$log"; then
		echo direkt
	elif grep -qi 'relay' <<<"$log"; then
		echo relay
	else
		echo '?'
	fi
}

save_logs() {
	local dir=out/$1
	mkdir -p "$dir"
	for svc in hbbs hbbr proxy server controlled controller; do
		compose logs --no-log-prefix "$svc" >"$dir/$svc.log" 2>&1
	done
	for svc in controlled controller; do
		compose exec -T "$svc" bash -c \
			'for f in /root/.local/share/logs/RustDesk/{server,flutter_ffi}/rustdesk_rCURRENT.log; do [ -f "$f" ] && { echo "=== $f"; cat "$f"; }; done' \
			>"$dir/$svc.rustdesk.log" 2>&1
	done
}

run_one() {
	local name=$1 server_fw=$2 proxy_conf=$3 cd_ws=$4 cd_fw=$5 cr_ws=$6 cr_fw=$7 want_reg=$8 want_sess=$9
	export SERVER_FW=$server_fw PROXY_CONF=$proxy_conf
	export CONTROLLED_WS=$cd_ws CONTROLLED_FW=$cd_fw CONTROLLER_WS=$cr_ws CONTROLLER_FW=$cr_fw

	compose down -v --remove-orphans >/dev/null 2>&1
	if ! compose up -d >/dev/null 2>&1; then
		printf '%-38s FEHLER  Umgebung startet nicht\n' "$name"
		return 1
	fi

	local id got_reg=nein got_sess=nein path=-
	if ! id=$(client_id controlled) || ! client_id controller >/dev/null; then
		printf '%-38s FEHLER  Client wird nicht bereit\n' "$name"
		save_logs "$name"
		return 1
	fi
	is_registered "$id" && got_reg=ja
	# Ohne Registrierung kann keine Sitzung entstehen; der Versuch läuft trotzdem, aber kürzer.
	local timeout=$SESSION_TIMEOUT
	[ "$got_reg" = nein ] && timeout=20
	if has_session "$id" "$timeout"; then
		got_sess=ja
		path=$(session_path)
	fi

	local verdict=ok
	if [ "$got_reg" != "$want_reg" ] || [ "$got_sess" != "$want_sess" ]; then
		verdict=ABWEICHUNG
		save_logs "$name"
	fi
	printf '%-38s %-10s  registriert %s (soll %s)  sitzung %s (soll %s)  weg %s\n' \
		"$name" "$verdict" "$got_reg" "$want_reg" "$got_sess" "$want_sess" "$path"
	[ "$verdict" = ok ]
}

failed=0
total=0
while IFS=$'\t' read -r name rest; do
	if [ $# -gt 0 ]; then
		case " $* " in *" $name "*) ;; *) continue ;; esac
	fi
	total=$((total + 1))
	# shellcheck disable=SC2086
	IFS=$'\t' read -r -a cols <<<"$rest"
	run_one "$name" "${cols[@]}" </dev/null || failed=$((failed + 1))
done < <(scenarios)

docker compose down -v --remove-orphans >/dev/null 2>&1
echo "---"
echo "$total Szenarien, $failed mit Abweichung"
[ "$failed" -eq 0 ]
