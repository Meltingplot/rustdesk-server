#!/bin/sh
# Setzt ein Firewall-Profil im eigenen Netzwerk-Namensraum.
#   fw.sh client <profil>   filtert ausgehenden Verkehr (Netz, in dem der Client steht)
#   fw.sh server <profil>   filtert eingehenden Verkehr (Firewall vor dem Server)
# Gesperrter Verkehr wird verworfen, nicht abgelehnt: so verhalten sich Firewalls in der Praxis.
set -eu
role="$1"
profile="$2"

[ "$profile" = "open" ] && { echo "fw: $role open"; exit 0; }

case "$role" in
client) chain=OUTPUT; lo="-o lo" ;;
server) chain=INPUT; lo="-i lo" ;;
*) echo "fw: unbekannte Rolle $role" >&2; exit 2 ;;
esac

r() { iptables -w -A "$chain" "$@"; }

# shellcheck disable=SC2086
r $lo -j ACCEPT
r -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT

case "$profile" in
only-443)      # nur TCP 443, alles andere zu
	r -p tcp --dport 443 -j ACCEPT
	r -j DROP ;;
web)           # nur TCP 80 und 443
	r -p tcp -m multiport --dports 80,443 -j ACCEPT
	r -j DROP ;;
no-udp)        # UDP gesperrt, TCP offen
	r -p udp -j DROP ;;
no-443)        # alles offen außer TCP 443
	r -p tcp --dport 443 -j DROP ;;
no-ws-direct)  # WebSocket-Ports von hbbs/hbbr nicht direkt erreichbar (Soll-Zustand am Server)
	r -p tcp -m multiport --dports 21118,21119 -j DROP ;;
blocked)       # nichts geht
	r -j DROP ;;
*) echo "fw: unbekanntes Profil $profile" >&2; exit 2 ;;
esac
echo "fw: $role $profile"
