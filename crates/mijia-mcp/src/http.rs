use std::{
    net::{IpAddr, Ipv6Addr},
    sync::Arc,
    time::Duration,
};

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{Request, State},
    response::{IntoResponse, Response},
    routing::{any, get},
};
use http::{HeaderMap, HeaderValue, Method, StatusCode, Version, header, uri::Authority};
use http_body_util::BodyExt;
use rmcp::transport::{
    StreamableHttpServerConfig, StreamableHttpService,
    streamable_http_server::session::local::LocalSessionManager,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::Handler;
pub mod access;
mod readonly;
mod stream;

pub const MAX_BODY: usize = 8 * 1024 * 1024;
pub type Transport = StreamableHttpService<Handler, LocalSessionManager>;

pub fn transport(handler: Handler, hosts: Vec<String>, idle: Duration) -> Transport {
    make_transport(handler, hosts, idle, CancellationToken::new())
}

fn make_transport(
    handler: Handler,
    hosts: Vec<String>,
    idle: Duration,
    stop: CancellationToken,
) -> Transport {
    let mut sessions = LocalSessionManager::default();
    sessions.session_config.keep_alive = Some(idle);
    let config = StreamableHttpServerConfig::default()
        .with_allowed_hosts(hosts)
        .with_legacy_session_mode(true)
        .with_cancellation_token(stop)
        .with_max_request_body_bytes(MAX_BODY);
    Transport::new(move || Ok(handler.clone()), Arc::new(sessions), config)
}

/// Optional, authenticated, write-only traffic meter. It cannot call MCP tools.
pub trait CameraTraffic: Send + Sync {
    fn ingest(&self, signature: &str, body: &[u8]) -> bool;
}

pub struct Options {
    traffic: Option<Arc<dyn CameraTraffic>>,
    relay: Option<Arc<dyn CameraTraffic>>,
    wifi: Option<Arc<dyn CameraTraffic>>,
    host: String,
    port: u16,
    hosts: Vec<String>,
    idle: Duration,
    digest: Option<Zeroizing<[u8; 32]>>,
    access: Option<Arc<std::path::PathBuf>>,
    local_api: bool,
}

fn normalized_host(value: &str) -> Option<String> {
    if let Some(bracketed) = value.strip_prefix('[') {
        let ip = bracketed.strip_suffix(']')?;
        ip.parse::<Ipv6Addr>().ok()?;
        return Some(ip.to_ascii_lowercase());
    }
    if value.parse::<IpAddr>().is_err() {
        let name = value.strip_suffix('.').unwrap_or(value);
        if name.len() > 253
            || name.split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return None;
        }
    }
    Some(value.to_ascii_lowercase())
}

// 端口映射不改变白名单中的主机，但错误端口不能被当作省略端口。
fn authority_host(value: &str) -> Option<String> {
    if value.contains('@') {
        return None;
    }
    let authority = value.parse::<Authority>().ok()?;
    let host = authority.host();
    if host != value {
        let port = value.strip_prefix(host)?.strip_prefix(':')?;
        if port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        authority.port_u16()?;
    }
    normalized_host(host)
}

impl Options {
    pub fn parse(env: impl Fn(&str) -> Option<String>) -> Result<Self, &'static str> {
        let bind = env("MCP_HTTP_HOST")
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "127.0.0.1".into());
        let host = normalized_host(bind.trim()).ok_or("invalid MCP_HTTP_HOST")?;
        let port = match env("MCP_HTTP_PORT").filter(|v| !v.trim().is_empty()) {
            Some(port) => port
                .trim()
                .parse::<u16>()
                .map_err(|_| "invalid MCP_HTTP_PORT")?,
            None => 3790,
        };
        let minutes = match env("MCP_SESSION_TTL_MINUTES").filter(|v| !v.trim().is_empty()) {
            Some(ttl) => ttl
                .trim()
                .parse::<f64>()
                .map_err(|_| "invalid MCP_SESSION_TTL_MINUTES")?,
            None => 30.0,
        };
        let idle = Duration::try_from_secs_f64(minutes * 60.0)
            .map_err(|_| "invalid MCP_SESSION_TTL_MINUTES")?;
        if idle.is_zero() || std::time::Instant::now().checked_add(idle).is_none() {
            return Err("invalid MCP_SESSION_TTL_MINUTES");
        }
        let loopback =
            host == "localhost" || host.parse::<IpAddr>().is_ok_and(|addr| addr.is_loopback());
        let token = env("MCP_AUTH_TOKEN").map(Zeroizing::new);
        // HTTP 请求头不能传递首尾空白或非可见字符。拒绝无法匹配的配置，
        // 也不能把全空白的配置当成关闭鉴权。
        if token.as_ref().is_some_and(|value| {
            value.trim() != value.as_str()
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_graphic() || matches!(b, b' ' | b'\t'))
        }) {
            return Err("invalid MCP_AUTH_TOKEN");
        }
        let digest = token
            .filter(|value| !value.is_empty())
            .map(|secret| Zeroizing::new(Sha256::digest(secret.as_bytes()).into()));
        if !loopback && digest.is_none() {
            return Err("MCP_AUTH_TOKEN is required off loopback");
        }
        let mut hosts = vec![
            "127.0.0.1".to_owned(),
            "localhost".to_owned(),
            "::1".to_owned(),
        ];
        let list = env("MCP_ALLOWED_HOSTS").unwrap_or_default();
        let mut extra = list
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .peekable();
        if extra.peek().is_none()
            && !host.parse::<IpAddr>().is_ok_and(|ip| ip.is_unspecified())
            && !hosts.contains(&host)
        {
            hosts.push(host.clone());
        }
        for value in extra {
            // 配置里允许裸 IPv6，带端口时和 HTTP Host 一样必须加方括号。
            let entry = if value.parse::<Ipv6Addr>().is_ok() {
                value.to_ascii_lowercase()
            } else {
                authority_host(value).ok_or("invalid MCP_ALLOWED_HOSTS")?
            };
            if !hosts.contains(&entry) {
                hosts.push(entry);
            }
        }
        let access = env("MIJIA_ACCESS_DIR")
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from)
            .map(Arc::new);
        if access
            .as_ref()
            .is_some_and(|p| digest.is_none() || !access::private(p, true))
        {
            return Err(
                "MIJIA_ACCESS_DIR requires a bearer and an existing private absolute directory",
            );
        }
        let local_api = match env("MIJIA_LOCAL_API").as_deref() {
            Some("1") if digest.is_some() => true,
            Some("0" | "") | None => false,
            _ => return Err("MIJIA_LOCAL_API requires 0 or 1 and authentication"),
        };
        Ok(Self {
            access,
            local_api,
            traffic: None,
            relay: None,
            wifi: None,
            host,
            port,
            hosts,
            idle,
            digest,
        })
    }

    pub fn with_traffic(mut self, traffic: Arc<dyn CameraTraffic>) -> Self {
        self.traffic = Some(traffic);
        self
    }

    pub fn with_camera_relay(mut self, relay: Option<Arc<dyn CameraTraffic>>) -> Self {
        self.relay = relay;
        self
    }
    pub fn with_camera_wifi(mut self, wifi: Option<Arc<dyn CameraTraffic>>) -> Self {
        self.wifi = wifi;
        self
    }

    pub fn address(&self) -> (&str, u16) {
        (&self.host, self.port)
    }

    fn allowed(&self, headers: &HeaderMap) -> bool {
        let mut hosts = headers.get_all(header::HOST).iter();
        let Some(host) = hosts.next().and_then(|h| h.to_str().ok()) else {
            return false;
        };
        hosts.next().is_none()
            && authority_host(host).is_some_and(|name| self.hosts.contains(&name))
    }

    fn authorized(&self, headers: &HeaderMap) -> bool {
        let Some(expected) = &self.digest else {
            return true;
        };
        let mut values = headers.get_all(header::AUTHORIZATION).iter();
        let Some((kind, token)) = values
            .next()
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.trim().split_once(char::is_whitespace))
        else {
            return false;
        };
        if values.next().is_some() || !kind.eq_ignore_ascii_case("bearer") {
            return false;
        }
        let digest: [u8; 32] = Sha256::digest(token.trim().as_bytes()).into();
        bool::from(expected.as_ref().ct_eq(&digest))
    }
}

struct Shared {
    grants: access::Leases,
    streams: stream::Registry,
    transports: std::collections::HashMap<&'static str, Transport>,
    options: Options,
    handler: Handler,
    stop: CancellationToken,
}

fn rpc_error(status: StatusCode, code: i32, message: &str) -> Response {
    (
        status,
        Json(json!({"jsonrpc":"2.0","id":null,"error":{"code":code,"message":message}})),
    )
        .into_response()
}

fn reject_upload(version: Version, unread: Body, mut response: Response) -> Response {
    // 丢弃接收端，让 Hyper 关闭未读完的请求。不能等待客户端发完，也不能复用此 HTTP/1 连接。
    drop(unread);
    if matches!(version, Version::HTTP_10 | Version::HTTP_11) {
        response
            .headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
    }
    response
}

fn oversized(version: Version, unread: Body) -> Response {
    reject_upload(
        version,
        unread,
        rpc_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            -32000,
            "请求体过大（上限 8 MiB）",
        ),
    )
}

async fn dispatch(State(shared): State<Arc<Shared>>, req: Request) -> Response {
    if !shared.options.allowed(req.headers()) {
        return rpc_error(StatusCode::FORBIDDEN, -32000, "Host 不在允许列表中");
    }
    let owner = shared.options.authorized(req.headers());
    let agent = if !owner {
        shared
            .options
            .access
            .as_ref()
            .and_then(|d| access::Principal::authenticate(d, req.headers()))
    } else {
        None
    };
    if !owner && agent.is_none() {
        let mut response = rpc_error(StatusCode::UNAUTHORIZED, -32001, "未授权");
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer realm=\"mijia-geek\""),
        );
        return response;
    }
    if !matches!(*req.method(), Method::GET | Method::POST | Method::DELETE) {
        let mut response = rpc_error(StatusCode::METHOD_NOT_ALLOWED, -32000, "Method not allowed");
        response
            .headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("POST, GET, DELETE"));
        return response;
    }
    let (mut parts, mut body) = req.into_parts();
    parts.headers.remove(header::AUTHORIZATION);
    if parts.method == Method::POST {
        if parts
            .headers
            .get(header::CONTENT_LENGTH)
            .and_then(|h| h.to_str().ok()?.parse::<u64>().ok())
            .is_some_and(|n| n > MAX_BODY as u64)
        {
            return oversized(parts.version, body);
        }
        // This is the adapter's copy of the POST, which may contain a login
        // code. Wipe it on early return and when rmcp drops the final Bytes.
        let mut data = Zeroizing::new(Vec::<u8>::new());
        loop {
            // 尚未提交给 rmcp 的请求可以直接中止，不能让半个 POST 拖住停机。
            let frame = tokio::select! {
                biased;
                _ = shared.stop.cancelled() => return reject_upload(
                    parts.version, body,
                    rpc_error(StatusCode::SERVICE_UNAVAILABLE, -32000, "服务正在关闭"),
                ),
                frame = body.frame() => frame,
            };
            let Some(frame) = frame else { break };
            let Ok(frame) = frame else {
                return rpc_error(StatusCode::BAD_REQUEST, -32000, "读取请求体失败");
            };
            if let Ok(chunk) = frame.into_data() {
                if chunk.len() > MAX_BODY - data.len() {
                    return oversized(parts.version, body);
                }
                let required = data.len() + chunk.len();
                if required > data.capacity() {
                    // Vec's normal growth would release an unwiped allocation.
                    let capacity = required
                        .max(data.capacity().saturating_mul(2))
                        .min(MAX_BODY);
                    let mut next = Zeroizing::new(Vec::with_capacity(capacity));
                    next.extend_from_slice(&data);
                    data = next;
                }
                data.extend_from_slice(&chunk);
            }
        }
        body = Body::from(Bytes::from_owner(data));
    }
    let Some(transport) = shared.transports.get(parts.uri.path()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let bound;
    let target = if let Some(agent) = agent {
        let Some(t) = shared.grants.service(agent, &shared, parts.uri.path()) else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        bound = t;
        &*bound
    } else {
        transport
    };
    target
        .handle(Request::from_parts(parts, body))
        .await
        .map(Body::new)
}

async fn traffic_sample(State(shared): State<Arc<Shared>>, req: Request) -> StatusCode {
    let feed = match req.uri().path() {
        "/internal/camera-traffic" => &shared.options.traffic,
        "/internal/camera-relay" => &shared.options.relay,
        "/internal/camera-wifi" => &shared.options.wifi,
        _ => return StatusCode::NOT_FOUND,
    };
    let Some(traffic) = feed else {
        return StatusCode::NOT_FOUND;
    };
    if !shared.options.allowed(req.headers())
        || req.headers().contains_key(header::ORIGIN)
        || req.uri().query().is_some()
    {
        return StatusCode::FORBIDDEN;
    }
    let (parts, body) = req.into_parts();
    let mut headers = parts.headers.get_all("x-camera-signature").iter();
    let Some(signature) = headers
        .next()
        .and_then(|h| h.to_str().ok())
        .filter(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
    else {
        return StatusCode::UNAUTHORIZED;
    };
    if headers.next().is_some() {
        return StatusCode::UNAUTHORIZED;
    }
    let Ok(Ok(data)) =
        tokio::time::timeout(Duration::from_secs(2), axum::body::to_bytes(body, 4096)).await
    else {
        return StatusCode::BAD_REQUEST;
    };
    if traffic.ingest(signature, &data) {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::FORBIDDEN
    }
}

async fn health(State(shared): State<Arc<Shared>>) -> impl IntoResponse {
    Json(json!({"ok":true,"connected":shared.handler.connected()}))
}

pub fn router(mut handler: Handler, options: Options, stop: CancellationToken) -> Router {
    handler.principal = options.access.as_ref().map(access::Principal::owner);
    let transport = |h| make_transport(h, options.hosts.clone(), options.idle, stop.clone());
    let mut transports = std::collections::HashMap::from([("/mcp", transport(handler.clone()))]);
    let mut routes = Router::new()
        .route("/healthz", get(health))
        .route("/mcp", any(dispatch));
    if options.traffic.is_some() {
        routes = routes.route(
            "/internal/camera-traffic",
            axum::routing::post(traffic_sample),
        );
    }
    if options.traffic.is_some() && options.relay.is_some() {
        routes = routes.route(
            "/internal/camera-relay",
            axum::routing::post(traffic_sample),
        );
    }
    if options.traffic.is_some() && options.wifi.is_some() {
        routes = routes.route("/internal/camera-wifi", axum::routing::post(traffic_sample));
    }
    for (path, profile) in crate::profiles::Profile::PATHS {
        transports.insert(path, transport(handler.scoped(profile)));
        routes = routes.route(path, any(dispatch));
    }
    if options.local_api {
        for route in [
            "/api/v1/status",
            "/api/v1/devices",
            "/api/v1/events",
            "/api/v1/events/stream",
        ] {
            routes = routes.route(route, get(readonly::get_api));
        }
    }
    routes.with_state(Arc::new(Shared {
        grants: access::Leases::default(),
        streams: stream::Registry::default(),
        transports,
        options,
        handler,
        stop,
    }))
}

pub async fn serve(
    handler: Handler,
    options: Options,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    serve_with_startup(handler, options, shutdown, || ()).await
}

pub async fn serve_with_startup(
    handler: Handler,
    options: Options,
    shutdown: impl Future<Output = ()> + Send + 'static,
    ready: impl FnOnce() + Send,
) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(options.address()).await?;
    let address = listener.local_addr()?;
    if options.host == "localhost" && !address.ip().is_loopback() {
        return Err(std::io::Error::other("invalid loopback address"));
    }
    let token = CancellationToken::new();
    let app = router(handler, options, token.clone());
    eprintln!("mijia-geek-mcp listening on {address}/mcp");
    ready();
    // A streamable response sends small headers and SSE frames separately.
    // Do not wait for the client's delayed ACK between those writes.
    use axum::serve::ListenerExt;
    let listener = listener.tap_io(|socket| {
        let _ = socket.set_nodelay(true);
    });
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown.await;
            token.cancel();
        })
        .await
}
