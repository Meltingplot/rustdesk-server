#!/bin/bash
# Startet einen RustDesk-Client unter Xvfb.
#   FW        Firewall-Profil des Client-Netzes (siehe fw.sh), Standard open
#   WS        Y = "WebSocket verwenden" und API-Server https://$SERVER, Standard N
#   SERVER    Name des RustDesk-Servers, Standard rustdesk.test
#   PASSWORD  festes Passwort für eingehende Sitzungen
set -euo pipefail
: "${FW:=open}" "${WS:=N}" "${SERVER:=rustdesk.test}" "${PASSWORD:=Testenv-1234}"

wait_for_file() {
	for _ in $(seq 120); do
		[ -s "$1" ] && return 0
		sleep 1
	done
	echo "entrypoint: $1 fehlt" >&2
	return 1
}

# Test-CA des Proxys als vertrauenswürdig eintragen, damit die normale Zertifikatsprüfung greift.
ca=/caddydata/caddy/pki/authorities/local/root.crt
wait_for_file "$ca"
cp "$ca" /usr/local/share/ca-certificates/testenv.crt
update-ca-certificates >/dev/null 2>&1

wait_for_file /serverdata/id_ed25519.pub
key=$(cat /serverdata/id_ed25519.pub)

mkdir -p /root/.config/rustdesk
{
	echo "[options]"
	echo "custom-rendezvous-server = '$SERVER'"
	echo "key = '$key'"
	if [ "$WS" = "Y" ]; then
		echo "allow-websocket = 'Y'"
		echo "api-server = 'https://$SERVER'"
	fi
} > /root/.config/rustdesk/RustDesk2.toml

fw.sh client "$FW"

export DISPLAY=:0 XDG_SESSION_TYPE=x11
Xvfb :0 -screen 0 1280x800x24 -nolisten tcp >/var/log/xvfb.log 2>&1 &
for _ in $(seq 30); do
	xdpyinfo >/dev/null 2>&1 && break
	sleep 0.5
done

rustdesk --server >/var/log/rustdesk-server.log 2>&1 &
sleep 3
rustdesk --password "$PASSWORD" || true
echo "entrypoint: bereit, id=$(rustdesk --get-id 2>/dev/null || echo '?') ws=$WS fw=$FW"
exec tail -F /var/log/rustdesk-server.log
