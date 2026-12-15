# Baut hbbs, hbbr und rustdesk-utils aus dem Arbeitsstand des Repos.
# Build-Kontext ist das Repo-Wurzelverzeichnis.
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked \
 && mkdir /out \
 && cp target/release/hbbs target/release/hbbr target/release/rustdesk-utils /out/

FROM debian:bookworm-slim
COPY --from=build /out/ /usr/bin/
WORKDIR /root
ENV HOME=/root
