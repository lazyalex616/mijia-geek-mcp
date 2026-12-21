//! A file client uses an explicitly configured MCP URL. Never consume a new
//! gateway login, transparently recover a session, or retry a mutation.
use std::time::Duration;

use mijia_service::{Error, Result, ports::Operation};
use rmcp::{
    RoleClient, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, ClientCapabilities, ClientConfig, Implementation,
        ProtocolVersion,
    },
    service::RunningService,
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::Value;

/// Offline inspection of the exact compiled schema. No transport or authentication.
pub fn tool_definition(name: &str) -> Option<Value> {
    serde_json::to_value(&crate::catalog::contract(name).ok()?.definition).ok()
}

/// The file client shares an existing session. Keep one-time codes out of
/// command arguments and leave disconnects to the interactive MCP client.
pub fn require_callable(name: &str) -> std::result::Result<(), &'static str> {
    match name {
        "mijia_auth" => {
            Err("use mijia_auth in your MCP client, never put a login code on the command line")
        }
        "mijia_disconnect" => {
            Err("use mijia_disconnect in your MCP client to close the shared session")
        }
        _ => Ok(()),
    }
}

fn checked_contract(name: &str, arguments: &Value) -> Result<&'static crate::catalog::Contract> {
    require_callable(name).map_err(Error::Invalid)?;
    let schema = crate::catalog::contract(name).map_err(|_| Error::Invalid("Mijia tool"))?;
    if !schema.input.is_valid(arguments) {
        return Err(Error::Invalid("arguments or required baseHash"));
    }
    // Full nodes and upserts can carry unchanged positions. Only the service
    // can compare them with the saved graph and check actual moves.
    let moving = arguments["layout"]["mode"] == "full"
        || arguments["positions"]
            .as_object()
            .is_some_and(|p| !p.is_empty())
        || arguments["merge"]
            .as_array()
            .is_some_and(|entries| entries.iter().any(|n| n["cfg"].get("pos").is_some()));
    if moving
        && schema.definition.input_schema["properties"]
            .get("baseLayoutHash")
            .is_some()
        && arguments.get("baseLayoutHash").is_none()
    {
        return Err(Error::Invalid("baseLayoutHash"));
    }
    Ok(schema)
}

pub trait Tools: Send + Sync {
    fn call<'a>(&'a self, name: &'a str, arguments: Value) -> Operation<'a, Value>;
}

pub struct Client {
    reason: Option<String>,
    service: RunningService<RoleClient, ClientConfig>,
}

impl Client {
    pub async fn connect(endpoint: &str, token: Option<String>) -> Result<Self> {
        let url = reqwest::Url::parse(endpoint).map_err(|_| Error::Invalid("OH_MY_SAGE_URL"))?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::Invalid("OH_MY_SAGE_URL"));
        }
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| Error::Unavailable("HTTP client"))?;
        let mut cfg = StreamableHttpClientTransportConfig::with_uri(url.to_string())
            .reinit_on_expired_session(false);
        if let Some(value) = token.filter(|s| !s.is_empty()) {
            cfg = cfg.auth_header(value);
        }
        let transport = StreamableHttpClientTransport::with_client(http, cfg);
        let info = ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("mijia-geek-rules", env!("CARGO_PKG_VERSION")),
        )
        .with_protocol_version(ProtocolVersion::V_2025_06_18);
        let service = tokio::time::timeout(Duration::from_secs(15), info.serve(transport))
            .await
            .map_err(|_| Error::Timeout("MCP initialize"))?
            .map_err(|_| Error::Unavailable("MCP initialize"))?;
        Ok(Self {
            service,
            reason: None,
        })
    }

    pub fn with_reason(mut self, reason: String) -> Result<Self> {
        if !crate::http::access::reason_code(&reason) {
            return Err(Error::Invalid("MIJIA_CHANGE_REASON"));
        }
        self.reason = Some(reason);
        Ok(self)
    }

    /// One explicit, interactive login. Never log, retry or return its payload.
    pub async fn login_once(&self, mut code: String) -> Result<()> {
        use zeroize::Zeroize;
        if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
            code.zeroize();
            return Err(Error::Invalid("passcode"));
        }
        let mut args = serde_json::Map::new();
        args.insert("passcode".into(), Value::String(code));
        let request = CallToolRequestParams::new("mijia_auth").with_arguments(args);
        let result = tokio::time::timeout(
            Duration::from_secs(45),
            self.service.call_tool_once(request),
        )
        .await;
        if let Ok(Ok(CallToolResponse::Complete(r))) = result
            && r.is_error != Some(true)
            && r.structured_content
                .is_some_and(|v| v["connected"] == true && v["success"] == true)
        {
            return Ok(());
        }
        Err(Error::Unavailable(
            "check login status before requesting another code",
        ))
    }

    /// Compare the remote catalog to this build without executing a tool.
    pub async fn catalog_status(&self) -> Result<Value> {
        use std::collections::BTreeSet;
        let remote = tokio::time::timeout(Duration::from_secs(12), self.service.list_all_tools())
            .await
            .map_err(|_| Error::Timeout("MCP tools/list"))?
            .map_err(|_| Error::Unavailable("MCP tools/list"))?;
        let server = self
            .service
            .peer_info()
            .ok_or(Error::Unavailable("MCP peer"))?;
        let info = server
            .server_info
            .as_ref()
            .ok_or(Error::Unavailable("MCP server version"))?;
        let local = crate::catalog::tools().map_err(|_| Error::Invalid("MCP catalog"))?;
        let expected: BTreeSet<_> = local.iter().map(|t| t.name.as_ref()).collect();
        let actual: BTreeSet<_> = remote.iter().map(|t| t.name.as_ref()).collect();
        let version = env!("CARGO_PKG_VERSION");
        Ok(serde_json::json!({
            "serverVersion":info.version, "clientVersion":version, "tools":remote.len(),
            "missing":expected.difference(&actual).collect::<Vec<_>>(),
            "extra":actual.difference(&expected).collect::<Vec<_>>(),
            "match":expected == actual && actual.len()==remote.len() && info.version==version
        }))
    }

    pub async fn close(mut self) {
        let _ = self
            .service
            .close_with_timeout(Duration::from_secs(3))
            .await;
    }
}

impl Tools for Client {
    fn call<'a>(&'a self, name: &'a str, arguments: Value) -> Operation<'a, Value> {
        Box::pin(async move {
            let schema = checked_contract(name, &arguments)?;
            let mutating = schema.mutating(&arguments);
            let Value::Object(args) = arguments else {
                return Err(Error::Invalid("tool arguments"));
            };
            let mut request = CallToolRequestParams::new(name.to_owned()).with_arguments(args);
            if mutating && let Some(reason) = self.reason.as_ref() {
                request.meta.get_or_insert_with(Default::default).insert(
                    crate::http::access::REASON.to_owned(),
                    Value::String(reason.clone()),
                );
            }
            let result = tokio::time::timeout(
                Duration::from_secs(125),
                self.service.call_tool_once(request),
            )
            .await;
            let Ok(Ok(CallToolResponse::Complete(response))) = result else {
                return Err(if mutating {
                    Error::Unknown(format!("MCP {name}"))
                } else {
                    Error::Unavailable("MCP read response")
                });
            };
            let text = response
                .content
                .first()
                .and_then(|v| v.as_text())
                .map(|t| t.text.as_str())
                .unwrap_or_default();
            if response.is_error == Some(true) {
                return Err(Error::Validation(text.to_owned()));
            }
            let data = response
                .structured_content
                .or_else(|| serde_json::from_str(text).ok());
            data.filter(|value| {
                schema.output.is_valid(value)
                    && value.to_string().len() <= crate::result::STRUCTURED_LIMIT
            })
            .ok_or_else(|| {
                if mutating {
                    Error::Unknown(format!("MCP {name}: incomplete receipt"))
                } else {
                    Error::Protocol("incomplete MCP read response")
                }
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const BASE: &str = "eff114b7f6403aad";
    const LAYOUT: &str = "9631aae30524fd11";

    #[test]
    fn file_client_cannot_change_the_shared_session() {
        for name in ["mijia_auth", "mijia_disconnect"] {
            assert!(
                matches!(checked_contract(name, &json!({})), Err(Error::Invalid(message)) if message.contains(name))
            );
        }
        assert!(checked_contract("mijia_status", &json!({})).is_ok());
    }

    #[test]
    fn saved_coordinates_in_full_nodes_defer_to_the_server() {
        let node = json!({
            "id":"a","type":"onLoad","cfg":{"pos":{"x":0,"y":10}},
            "props":{},"inputs":{},"outputs":{"output":[]}
        });
        for (name, mut args) in [
            ("mijia_update_graph", json!({"id":"demo","nodes":[node]})),
            (
                "mijia_patch_graph",
                json!({"id":"demo","upsert":[node],"positions":{}}),
            ),
        ] {
            assert!(checked_contract(name, &args).is_err());
            args["baseHash"] = json!(BASE);
            assert!(checked_contract(name, &args).is_ok());
            args["baseLayoutHash"] = json!("bad");
            assert!(checked_contract(name, &args).is_err());
        }
    }

    #[test]
    fn explicit_layout_requests_require_both_revisions_even_in_previews() {
        for mut args in [
            json!({"positions":{"a":{"x":1,"y":2}}}),
            json!({"merge":[{"id":"a","cfg":{"pos":{"x":1,"y":2}}}]}),
            json!({"merge":[{"id":"a","cfg":{"pos":null}}]}),
            json!({"layout":{"mode":"full"}}),
        ] {
            args["id"] = json!("demo");
            args["baseHash"] = json!(BASE);
            args["dryRun"] = json!(true);
            assert!(matches!(
                checked_contract("mijia_patch_graph", &args),
                Err(Error::Invalid("baseLayoutHash"))
            ));
            args["baseLayoutHash"] = json!(LAYOUT);
            assert!(checked_contract("mijia_patch_graph", &args).is_ok());
        }
    }
}
