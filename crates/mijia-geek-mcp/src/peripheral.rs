//! Optional local go2rtc metadata. No playback, media request, discovery,
//! camera login, controls or unauthenticated fallback.
use mijia_gateway::enrollment::read_private;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, net::Ipv4Addr, path::PathBuf, time::Duration};
use zeroize::Zeroizing;

const USAGE: &str = "mijia camera streams [ALIAS] [--json]";
const INVALID: &str =
    "Expected an explicit private MIJIA_STREAM_FILE with a local IPv4 endpoint and unique aliases";
const UNAVAILABLE: &str = "Cannot read the configured local go2rtc status";
const BAD: &str = "Invalid or oversized local stream status";
type Result<T> = std::result::Result<T, String>;
const MAX: usize = 2 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Endpoint {
    host: Ipv4Addr,
    port: u16,
    streams: Vec<Binding>,
    #[serde(default)]
    basic: Option<Credentials>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    username: String,
    password: String,
}
impl Drop for Credentials {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.username.zeroize();
        self.password.zeroize()
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    alias: String,
    stream: String,
}
fn label(s: &str) -> bool {
    (1..=96).contains(&s.len())
        && s.trim() == s
        && !s.starts_with('-')
        && s.chars().all(|c| c.is_alphanumeric() || " _-.".contains(c))
}
impl Endpoint {
    fn parse(raw: &[u8]) -> Result<Self> {
        let cfg: Self = serde_json::from_slice(raw).map_err(|_| INVALID)?;
        let mut aliases = BTreeSet::new();
        let mut names = BTreeSet::new();
        if cfg.port == 0
            || !(cfg.host.is_private() || cfg.host == Ipv4Addr::LOCALHOST)
            || matches!(cfg.host.octets()[3], 0 | 255)
            || !(1..=64).contains(&cfg.streams.len())
            || cfg.streams.iter().any(|s| {
                !label(&s.alias)
                    || !label(&s.stream)
                    || !aliases.insert(s.alias.to_lowercase())
                    || !names.insert(&s.stream)
            })
            || cfg.basic.as_ref().is_some_and(|x| {
                cfg.host != Ipv4Addr::LOCALHOST
                    || x.username.contains(':')
                    || [&x.username, &x.password]
                        .iter()
                        .any(|v| v.is_empty() || v.len() > 256 || v.chars().any(char::is_control))
            })
        {
            return Err(INVALID.into());
        }
        Ok(cfg)
    }
    async fn inspect(&self, filter: Option<&str>) -> Result<Value> {
        if let Some(s) = filter
            && !self.streams.iter().any(|b| b.alias == s)
        {
            return Err("No such enrolled camera alias".into());
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| UNAVAILABLE)?;
        let mut request = client.get(format!("http://{}:{}/api/streams", self.host, self.port));
        if let Some(auth) = self.basic.as_ref() {
            request = request.basic_auth(&auth.username, Some(&auth.password))
        }
        let mut res = request.send().await.map_err(|_| UNAVAILABLE)?;
        if res.status() != reqwest::StatusCode::OK {
            return Err(UNAVAILABLE.into());
        }
        if res.content_length().is_some_and(|v| v > MAX as u64) {
            return Err(BAD.into());
        }
        let mut body = Zeroizing::new(Vec::new());
        while let Some(chunk) = res.chunk().await.map_err(|_| UNAVAILABLE)? {
            if body.len() + chunk.len() > MAX {
                return Err(BAD.into());
            }
            body.extend_from_slice(&chunk)
        }
        self.report(filter, &serde_json::from_slice(&body).map_err(|_| BAD)?)
    }
    fn report(&self, filter: Option<&str>, raw: &Value) -> Result<Value> {
        let streams = raw.as_object().ok_or(BAD)?;
        let mut items = vec![];
        let mut missing = 0;
        let mut unknown = 0;
        for b in self
            .streams
            .iter()
            .filter(|b| filter.is_none_or(|k| b.alias == k))
        {
            let Some(meta) = streams.get(&b.stream) else {
                missing += 1;
                items.push(json!({"alias":b.alias,"status":"missing","registered":false}));
                continue;
            };
            let producers = meta["producers"].as_array();
            let consumers = meta["consumers"].as_array();
            let connected = producers
                .into_iter()
                .flatten()
                .filter(|p| {
                    p["medias"].as_array().is_some_and(|m| !m.is_empty())
                        || p["recv"].as_u64().is_some_and(|n| n > 0)
                })
                .count();
            let state = if !meta.is_object()
                || producers.is_none() && !meta.get("producers").is_some_and(Value::is_null)
            {
                unknown += 1;
                "unknown"
            } else if connected > 0 {
                "upstream_reported"
            } else {
                "idle_or_unverified"
            };
            items.push(json!({"alias":b.alias,"status":state,"registered":true,"sources":producers.map(Vec::len),
                "upstreamsReportingMedia":connected,"clients":consumers.map(Vec::len)}))
        }
        Ok(
            json!({"readOnly":true,"execute":false,"streamStarted":false,"framesVerified":false,
            "complete":missing==0&&unknown==0,"missing":missing,"unknown":unknown,"items":items}),
        )
    }
}
pub(crate) fn run(args: &[String]) -> Result<Value> {
    let words = args
        .iter()
        .map(String::as_str)
        .filter(|s| *s != "--json")
        .collect::<Vec<_>>();
    let filter = match words.as_slice() {
        ["camera", "streams"] => None,
        ["camera", "streams", "--help" | "-h"] => {
            return Ok(json!({"usage":USAGE,"readOnly":true}));
        }
        ["camera", "streams", name] if label(name) => Some(*name),
        _ => return Err(USAGE.into()),
    };
    let file = std::env::var_os("MIJIA_STREAM_FILE")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or(INVALID)?;
    #[cfg(windows)]
    if !matches!(file.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)|std::path::Prefix::VerbatimDisk(_)))
    {
        return Err(INVALID.into());
    }
    let raw = read_private(&file).map_err(|_| INVALID)?;
    let cfg = Endpoint::parse(&raw)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| UNAVAILABLE)?
        .block_on(cfg.inspect(filter))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cfg() -> Value {
        json!({"host":"127.0.0.1","port":1984,"streams":[{"alias":"Entry","stream":"private_alias"},{"alias":"Study","stream":"office"}]})
    }
    #[test]
    fn rejects_urls_remote_credentials_and_ambiguous_bindings() {
        for host in [
            "example.invalid",
            "169.254.169.254",
            "192.168.1.255",
            "127.0.0.2",
            "255.255.255.255",
        ] {
            let mut c = cfg();
            c["host"] = json!(host);
            assert!(Endpoint::parse(c.to_string().as_bytes()).is_err())
        }
        let mut c = cfg();
        c["host"] = json!("10.0.0.4");
        c["basic"] = json!({"username":"example","password":"fixture"});
        assert!(Endpoint::parse(c.to_string().as_bytes()).is_err());
        let mut c = cfg();
        c["streams"][0]["alias"] = json!("STUDY");
        assert!(Endpoint::parse(c.to_string().as_bytes()).is_err());
    }
    #[tokio::test]
    async fn reads_only_the_list_and_discards_sensitive_metadata() {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let mut c = cfg();
        c["port"] = json!(listener.local_addr().unwrap().port());
        let cfg = Endpoint::parse(c.to_string().as_bytes()).unwrap();
        let peer = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut msg = vec![0; 2048];
            let n = socket.read(&mut msg).await.unwrap();
            assert!(msg[..n].starts_with(b"GET /api/streams HTTP/1.1"));
            let body=json!({"private_alias":{"producers":[{"url":"rtsp://private-host/path","medias":["video"]}],"consumers":[{"remote_addr":"private-host"}]},"unrelated":{"producers":[]}}).to_string();
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap()
        });
        let v = cfg.inspect(None).await.unwrap();
        peer.await.unwrap();
        assert_eq!(v["items"][0]["status"], "upstream_reported");
        assert_eq!(v["missing"], 1);
        assert_eq!(v["framesVerified"], false);
        for text in ["private_alias", "private-host", "unrelated", "rtsp"] {
            assert!(!v.to_string().contains(text))
        }
        assert!(cfg.inspect(Some("not-enrolled")).await.is_err());
    }
}
