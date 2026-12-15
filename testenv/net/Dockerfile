# Besitzt die Netzadresse des Servers (hbbs, hbbr und Proxy hängen sich daran)
# und setzt die Server-Firewall.
FROM alpine:3.21
RUN apk add --no-cache iptables
COPY fw.sh /usr/local/bin/fw.sh
ENV FW=open
CMD ["/bin/sh", "-c", "fw.sh server \"$FW\" && exec sleep infinity"]
