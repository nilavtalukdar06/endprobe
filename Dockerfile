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
    ENDPROBE_FILES_DIR=/workspace \
    ENDPROBE_LISTEN=0.0.0.0:4010 \
    ENDPROBE_SMTP_LISTEN=0.0.0.0:1025
USER app
WORKDIR /data
VOLUME /data
EXPOSE 4010 1025
LABEL io.modelcontextprotocol.server.name="io.github.nilavtalukdar06/endprobe" \
      org.opencontainers.image.title="Endprobe" \
      org.opencontainers.image.licenses="MIT" \
      org.opencontainers.image.description="Lets AI coding agents discover, test, load test and mock APIs" \
      org.opencontainers.image.source="https://github.com/nilavtalukdar06/endprobe"
ENTRYPOINT ["/usr/bin/tini", "--", "endprobe"]
