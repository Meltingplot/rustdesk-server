# Image des Forks: hbbs, hbbr und rustdesk-utils, gebaut aus dem Stand des Repos.
# Aufbau wie docker-classic (Programme in /usr/bin, Arbeitsverzeichnis /root),
# damit es das Original-Image ohne Änderung der Aufrufe ersetzt.
# Build-Kontext ist das Repo-Wurzelverzeichnis. Die Testumgebung in testenv/
# und die Veröffentlichung bauen aus dieser Datei.
FROM rust:1-trixie AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked \
 && mkdir /out \
 && cp target/release/hbbs target/release/hbbr target/release/rustdesk-utils /out/

FROM debian:trixie-slim
# Das Basis-Image wird nur alle paar Wochen neu gebaut; Sicherheitsupdates, die
# seither erschienen sind, kommen hier dazu. Der Workflow meltingplot-rebuild
# vergleicht genau diesen Paketstand, der Befehl muss dort derselbe bleiben.
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get -y upgrade \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /out/ /usr/bin/
WORKDIR /root
ENV HOME=/root
