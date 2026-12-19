# Native Rust server. Only the executable and runtime dependencies enter the final image.
FROM rust:1.99.1-bookworm AS native-build
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY tests/fixtures/mcp/catalog.json ./tests/fixtures/mcp/catalog.json
RUN apt-get update && apt-get install -y --no-install-recommends cmake \
    && rm -rf /var/lib/apt/lists/* \
    && cargo build --release --locked --bin mijia-geek-mcp \
    && cd target/release && sha256sum mijia-geek-mcp > SHA256SUMS

FROM debian:bookworm-slim AS native
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 1000 mijia && useradd --uid 1000 --gid mijia --create-home mijia \
    && install -d -m 0700 -o mijia -g mijia /var/lib/mijia-geek-mcp
COPY --from=native-build /build/target/release/mijia-geek-mcp /usr/local/bin/mijia-geek-mcp
COPY --from=native-build /build/target/release/SHA256SUMS /usr/share/doc/mijia-geek-mcp/SHA256SUMS
COPY --chmod=0644 LICENSE /usr/share/doc/mijia-geek-mcp/LICENSE
COPY --chmod=0644 crates/mijia-gateway/licenses/go2rtc.txt /usr/share/doc/mijia-geek-mcp/go2rtc.txt
ENV MCP_TRANSPORT=http MCP_HTTP_HOST=0.0.0.0 MCP_HTTP_PORT=3790 OH_MY_SAGE_STATE_DIR=/var/lib/mijia-geek-mcp
USER 1000:1000
STOPSIGNAL SIGTERM
EXPOSE 3790
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl --noproxy '*' -fsS --max-time 3 "http://127.0.0.1:${MCP_HTTP_PORT}/healthz" >/dev/null || exit 1
ENTRYPOINT ["/usr/local/bin/mijia-geek-mcp"]
CMD ["--http"]
