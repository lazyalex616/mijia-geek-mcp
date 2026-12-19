# mijia-geek（原 oh-my-sage）MCP Server（Streamable HTTP 模式）
#
# 构建：docker build -t oh-my-sage-mcp .
# 运行：参见 deploy/docker-compose.yml

# The unreleased native target is opt-in. Keep the existing default during
# compatibility checks so a rebuild cannot switch runtimes implicitly.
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
ENV MCP_TRANSPORT=http MCP_HTTP_HOST=0.0.0.0 MCP_HTTP_PORT=3790 OH_MY_SAGE_STATE_DIR=/var/lib/mijia-geek-mcp
USER 1000:1000
STOPSIGNAL SIGTERM
EXPOSE 3790
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl --noproxy '*' -fsS --max-time 3 "http://127.0.0.1:${MCP_HTTP_PORT}/healthz" >/dev/null || exit 1
ENTRYPOINT ["/usr/local/bin/mijia-geek-mcp"]
CMD ["--http"]

# ==================== 构建阶段 ====================
FROM node:22-alpine AS build
WORKDIR /app

COPY package.json package-lock.json ./
# 跳过 install 脚本：MCP 构建只需 TypeScript，bufferutil 等原生可选依赖在构建阶段无用
RUN npm ci --ignore-scripts --no-audit --no-fund

COPY tsconfig.mcp.json ./
COPY src ./src
RUN npm run build:mcp

# 根据编译产物生成只含运行时依赖的 package.json，并以根锁文件锁定版本
COPY deploy/mcp-runtime-package.mjs ./deploy/
RUN node deploy/mcp-runtime-package.mjs package.json dist/mcp runtime/package.json \
    && cp package-lock.json runtime/ \
    && cd runtime \
    && npm install --omit=dev --ignore-scripts --no-audit --no-fund \
    && rm -f package-lock.json \
    && npm cache clean --force

# ==================== 运行阶段 ====================
FROM node:22-alpine AS legacy
ENV NODE_ENV=production \
    MCP_TRANSPORT=http \
    MCP_HTTP_HOST=0.0.0.0 \
    MCP_HTTP_PORT=3790
WORKDIR /app

COPY --from=build --chown=node:node /app/runtime/package.json ./package.json
COPY --from=build --chown=node:node /app/runtime/node_modules ./node_modules
COPY --from=build --chown=node:node /app/dist/mcp ./dist/mcp

# Docker seeds an empty named volume from this private, writable mount point.
RUN mkdir /var/lib/mijia-geek-mcp && chown node:node /var/lib/mijia-geek-mcp && chmod 0700 /var/lib/mijia-geek-mcp
ENV OH_MY_SAGE_STATE_DIR=/var/lib/mijia-geek-mcp

USER node
EXPOSE 3790

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD node -e "fetch('http://127.0.0.1:'+(process.env.MCP_HTTP_PORT||3790)+'/healthz').then(r=>process.exit(r.ok?0:1),()=>process.exit(1))"

CMD ["node", "dist/mcp/mcp/cli.js", "--http"]
