//! Optional LAN inventory and redacted event feed. No raw command route.
use super::*;
use serde_json::Value;

pub(super) async fn get_api(State(shared): State<Arc<Shared>>, req: Request) -> Response {
    if !shared.options.allowed(req.headers())
        || req.headers().contains_key(header::ORIGIN)
        || req.method() != Method::GET
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let actor = if shared.options.authorized(req.headers()) {
        shared.handler.principal.clone()
    } else if let Some(p) = shared
        .options
        .access
        .as_ref()
        .and_then(|d| access::Principal::authenticate(d, req.headers()))
    {
        Some(p)
    } else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let route = req.uri().path();
    if route == "/api/v1/events/stream" {
        return stream::open(shared, actor, req);
    }
    if route != "/api/v1/events" && req.uri().query().is_some() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let (name, args) = match route {
        "/api/v1/status" => ("mijia_status", json!({"verify":true})),
        "/api/v1/devices" => ("mijia_get_devices", json!({"response_format":"json"})),
        "/api/v1/events" => {
            if actor.as_ref().is_some_and(access::Principal::scoped) {
                if let Some(a) = actor {
                    a.denied("mijia_status");
                }
                return StatusCode::FORBIDDEN.into_response();
            }
            let mut args = json!({"section":"events"});
            if let Some(query) = req.uri().query() {
                let Some(cursor) = query.strip_prefix("cursor=").filter(|s| {
                    !s.is_empty()
                        && s.len() <= 96
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
                }) else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                args["cursor"] = json!(cursor)
            }
            ("mijia_status", args)
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let reply = if let Some(actor) = actor {
        actor
            .call(&shared.handler.operations, name, args, None)
            .await
    } else {
        shared.handler.operations.invoke(name, args).await
    };
    let Some(data) = reply.structured_content.filter(|d| d["truncated"] != true) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let body = match route {
        "/api/v1/status" => {
            json!({"version":env!("CARGO_PKG_VERSION"),"connected":data["connected"]==true,"responsive":data["responsive"]==true})
        }
        "/api/v1/devices" => {
            let devices = data["devices"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|d| {
                    json!({
                        "device":id(d),"room":d["roomName"].as_str().map(room_id),"category":d["category"],"online":d["online"].as_bool()
                    })
                })
                .collect::<Vec<_>>();
            json!({"count":devices.len(),"devices":devices})
        }
        _ => {
            let local = &data["local"];
            let items=local["items"].as_array().into_iter().flatten().map(|v|json!({
                "device":id(v),"siid":v["siid"].as_u64(),"eiid":v["eiid"].as_u64(),"eventId":v["eventId"],"at":v["observedAt"].as_u64().or_else(||v["at"].as_u64())
            })).collect::<Vec<_>>();
            json!({"cursor":local["cursor"],"gap":local["gap"],"items":items})
        }
    };
    ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}
pub(super) fn room_id(room: &str) -> String {
    access::digest(format!("room:{room}").as_bytes())[..16].into()
}
pub(super) fn id(v: &Value) -> String {
    access::digest(v["did"].as_str().unwrap_or("").as_bytes())[..16].into()
}
