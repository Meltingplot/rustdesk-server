# Offizieller RustDesk-Client für Linux unter Xvfb. Build-Kontext ist testenv/.
FROM debian:bookworm-slim
ARG RUSTDESK_VERSION=1.5.5
ARG RUSTDESK_SHA256=351ad84e10042e061170287ef5332c9fd8d2c8a41596441ea1fefbc452f4f26f
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl iptables iproute2 procps netcat-openbsd \
      xvfb xauth x11-utils xdotool dbus-x11 \
      libegl1 libgles2 libgl1-mesa-dri libayatana-appindicator3-1 \
 && curl -fsSL -o /tmp/rustdesk.deb \
      "https://github.com/rustdesk/rustdesk/releases/download/${RUSTDESK_VERSION}/rustdesk-${RUSTDESK_VERSION}-x86_64.deb" \
 && echo "${RUSTDESK_SHA256}  /tmp/rustdesk.deb" | sha256sum -c - \
 && apt-get install -y --no-install-recommends /tmp/rustdesk.deb \
 && rm -rf /tmp/rustdesk.deb /var/lib/apt/lists/*
COPY fw.sh /usr/local/bin/fw.sh
COPY client/entrypoint.sh /usr/local/bin/entrypoint.sh
ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
