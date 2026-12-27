FROM rust:1.100-slim-trixie AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY apps/server ./apps/server
COPY plugins/endprobe/skills ./plugins/endprobe/skills
RUN cargo build --release --locked && strip target/release/endprobe

FROM debian:trixie-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates tini \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 10001 --create-home app \
    && install -d -o app -g app -m 700 /data
COPY --from=build /app/target/release/endprobe /usr/local/bin/endprobe
ENV ENDPROBE_DATA_DIR=/data \
    ENDPROBE_FILES_DIR=/workspace
USER app
WORKDIR /data
VOLUME /data
LABEL org.opencontainers.image.title="Endprobe" \
      org.opencontainers.image.description="MCP server that lets AI coding agents test backend APIs" \
      org.opencontainers.image.source="https://github.com/nilavtalukdar06/endprobe"
ENTRYPOINT ["/usr/bin/tini", "--", "endprobe"]
