//! Tool implementations shared by stdio and HTTP with injected adapters.
pub mod alignment;
mod automation;
pub use automation::lint_automation;
mod bridge;
pub use bridge::{bridge_collection, bridge_template};
mod climate_stats;
mod display;
mod journal;
mod local;
mod metrics;
mod monitoring;
pub use monitoring::Monitoring;
mod observe;
mod read;
mod return_signal;
mod schedule;
mod write;

pub use mijia_rules::GraphId;
use mijia_rules::text::{self, Context};
use mijia_service::{
    Error, Result,
    commit::{Coordinator, camera::Camera},
    directory,
    drafts::Drafts,
    inventory::Inventory,
    ports::{Clock, Connections, IdSource, LoginCode, Models, ReadMethod, State},
    preferences,
    telemetry::{Reader, Telemetry},
};
use rmcp::model::CallToolResult;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex, atomic::AtomicU64},
    time::{Duration, Instant},
};

use crate::{catalog, result};

struct Connected {
    inventory: Arc<Inventory>,
    writer: Coordinator,
    state: Arc<dyn State>,
    telemetry: Telemetry,
}

pub struct Operations {
    activity: bool,
    monitoring: Monitoring,
    connections: Arc<dyn Connections>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
    models: Arc<dyn Models>,
    state: Arc<dyn State>,
    drafts: Drafts,
    automation: automation::Automation,
    bridge: bridge::Bridge,
    native: local::Native,
    metrics: metrics::Metrics,
    observations: observe::Observations,
    address: Option<String>,
    reader: Option<Arc<dyn Reader>>,
    camera: Option<Camera>,
    camera_window: AtomicU64,
    cache: Mutex<Option<Arc<Connected>>>,
}

fn decode<T: DeserializeOwned>(value: Value, field: &'static str) -> Result<T> {
    serde_json::from_value(value).map_err(|_| Error::Invalid(field))
}

fn string<'a>(value: &'a Value, field: &'static str) -> Result<&'a str> {
    value[field]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(Error::Invalid(field))
}

fn array(value: &Value, field: &'static str) -> Vec<Value> {
    value[field].as_array().cloned().unwrap_or_default()
}

/// Validate both sources before handing a single-use code to the connector.
pub fn gateway_url(input: &str) -> Result<String> {
    mijia_service::gateway_url::parse(input).map(|(address, _)| address)
}

fn bind_hub(value: &mut Value, hub: &dyn mijia_service::ports::Hub) {
    if let Some(key) = hub.identity() {
        use std::fmt::Write;
        let mut s = String::with_capacity(64);
        for byte in key.0 {
            let _ = write!(s, "{byte:02x}");
        }
        value["hubKey"] = json!(s);
    }
}

async fn status(connections: &dyn Connections, verify: bool) -> Value {
    let lease = connections.active().filter(|l| l.hub.is_connected());
    if !verify {
        return json!({"connected":lease.is_some()});
    }
    let Some(lease) = lease else {
        return json!({"connected":false,"responsive":false});
    };
    let now = Instant::now();
    let result = lease
        .hub
        .read(
            ReadMethod::GetVarScopeList,
            json!({}),
            Duration::from_secs(5),
        )
        .await;
    let mut value = json!({"connected":lease.hub.is_connected(),"responsive":result.is_ok(),"latencyMs":now.elapsed().as_millis()});
    if result.is_ok() && lease.hub.is_connected() {
        bind_hub(&mut value, lease.hub.as_ref());
    }
    if let Err(error) = result {
        value["error"] = json!(error.to_string());
    }
    value
}

impl Operations {
    pub(crate) fn connections(&self) -> &dyn Connections {
        self.connections.as_ref()
    }

    pub fn new(
        connections: Arc<dyn Connections>,
        models: Arc<dyn Models>,
        state: Arc<dyn State>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdSource>,
        address: Option<String>,
    ) -> Self {
        let drafts = Drafts::new(state.clone(), clock.clone(), ids.clone());
        Self {
            connections,
            models,
            state,
            clock,
            ids,
            address,
            activity: false,
            monitoring: Monitoring::default(),
            reader: None,
            camera: None,
            camera_window: AtomicU64::new(0),
            drafts,
            automation: automation::Automation::default(),
            bridge: bridge::Bridge::default(),
            native: local::Native::default(),
            metrics: metrics::Metrics::default(),
            observations: observe::Observations::default(),
            cache: Mutex::new(None),
        }
    }

    pub fn with_activity(mut self, enabled: bool) -> Self {
        self.activity = enabled;
        self
    }

    pub fn with_reader(mut self, reader: Option<Arc<dyn Reader>>) -> Self {
        self.reader = reader;
        self
    }

    /// Read both local ring buffers against the same verified inventory. A
    /// room grant requires a live directory to honor subsequent room changes.
    pub(crate) async fn event_page(
        &self,
        properties: &str,
        signals: &str,
        rooms: bool,
    ) -> Result<([Value; 2], Arc<serde_json::Map<String, Value>>)> {
        let reader = self
            .reader
            .as_deref()
            .filter(|r| r.native_hub())
            .ok_or(Error::Disconnected)?;
        self.native_allowed(reader)?;
        let session = self.device_session()?;
        if session.inventory.lease().hub.identity() != Some(reader.identity())
            || (rooms && self.offline_session(&session))
        {
            return Err(Error::Disconnected);
        }
        let (a, b) = tokio::try_join!(
            reader.fetch(json!({"op":"events","cursor":properties})),
            reader.fetch(json!({"op":"signals","cursor":signals}))
        )?;
        let any = [&a, &b]
            .iter()
            .any(|page| page["items"].as_array().is_some_and(|a| !a.is_empty()));
        let roster = if !any {
            Arc::default()
        } else if rooms {
            session.inventory.refresh_devices().await?
        } else {
            session.inventory.devices(&[]).await?
        };
        self.native_allowed(reader)?;
        if !Arc::ptr_eq(&session, &self.device_session()?) {
            return Err(Error::Replaced);
        }
        Ok(([a, b], roster))
    }

    /// Poll the adapter's *local event queue*, never the Xiaomi cloud. A connection
    /// change retires pending work and snapshots along with the old inventory.
    pub async fn watch_properties(self: Arc<Self>) {
        if let Some(reader) = &self.reader {
            reader.start_native();
            if reader.native_hub() {
                tokio::spawn(self.clone().watch_roster());
                if self.activity && self.state.archive().is_some() {
                    tokio::spawn(self.clone().watch_journal());
                }
            }
            if reader.native_vrf().is_some() && self.state.archive().is_some() {
                tokio::spawn(self.clone().watch_climate());
            }
        }
        let mut cursor = String::new();
        let mut generation = None;
        let mut delay = 1;
        loop {
            tokio::time::sleep(Duration::from_secs(delay)).await;
            let Ok(session) = self.device_session() else {
                delay = 5;
                continue;
            };
            if generation != Some(session.inventory.generation()) {
                cursor.clear();
                generation = Some(session.inventory.generation());
            }
            match session.telemetry.events(&session.inventory, &cursor).await {
                Ok(next) => {
                    cursor = next;
                    delay = 2;
                }
                Err(_) => {
                    delay = (delay * 2).min(60);
                }
            }
        }
    }

    pub fn with_camera(mut self, camera: Option<Camera>) -> Self {
        self.camera = camera;
        self
    }

    fn connected(&self) -> Result<Arc<Connected>> {
        let lease = self.connections.active().ok_or(Error::Disconnected)?;
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| Error::Unavailable("inventory cache"))?;
        if let Some(current) = cache.as_ref()
            && current.inventory.generation() == lease.generation
            && Arc::ptr_eq(&current.inventory.lease().hub, &lease.hub)
        {
            return Ok(current.clone());
        }
        let active = self.session_for(lease, self.models.clone());
        *cache = Some(active.clone());
        Ok(active)
    }

    fn session_for(
        &self,
        lease: mijia_service::ports::Lease,
        models: Arc<dyn Models>,
    ) -> Arc<Connected> {
        let inventory = Arc::new(Inventory::new(lease, self.clock.clone(), models));
        let writer = Coordinator::new(
            self.connections.clone(),
            inventory.clone(),
            self.state.clone(),
            self.clock.clone(),
        );
        Arc::new(Connected {
            telemetry: Telemetry::new(
                self.clock.clone(),
                self.reader.clone(),
                inventory.lease().hub.identity(),
            )
            .with_archive(self.state.archive()),
            inventory,
            writer,
            state: self.state.clone(),
        })
    }

    async fn auth(&self, args: &mut Value) -> Result<Value> {
        // 在所有提前返回路径中也清除由本层拥有的登录码。
        let Value::String(input) = args["passcode"].take() else {
            return Err(Error::Invalid("passcode"));
        };
        let code = LoginCode::parse(input)?;
        let replace = args["reconnect"] == true;
        if self.connections.active().is_some() && !replace {
            return Err(Error::Conflict("网关已连接且可直接使用"));
        }
        let address = args["gateway_url"]
            .as_str()
            .or(self.address.as_deref())
            .ok_or(Error::Invalid("missing gateway_url"))?;
        let normalized = gateway_url(address)?;
        self.connections
            .login(normalized.clone(), code, replace)
            .await?;
        Ok(json!({"success":true,"connected":true,"gateway_url":normalized}))
    }

    /// The adapter checks schema declarations without printing rejected values.
    /// This method does not register additional names with either transport.
    pub async fn invoke(&self, name: &str, args: Value) -> CallToolResult {
        self.invoke_from(name, args, None).await
    }
    pub(crate) async fn invoke_from(
        &self,
        name: &str,
        mut args: Value,
        guard: Option<&dyn mijia_service::control::DeviceGuard>,
    ) -> CallToolResult {
        let Ok(contract) = catalog::contract(name) else {
            return result::error("Error: 未知工具");
        };
        if !contract.input.is_valid(&args) {
            if name == "mijia_auth"
                && let Some(Value::String(code)) = args.get_mut("passcode")
            {
                use zeroize::Zeroize;
                code.zeroize();
            }
            let revision = contract
                .definition
                .input_schema
                .get("required")
                .and_then(Value::as_array)
                .is_some_and(|keys| keys.iter().any(|key| key == "baseHash"));
            return result::error(if revision {
                "Error: 请核对参数，必须传入读取规则时的 baseHash，挪动卡片还需 baseLayoutHash"
            } else {
                "Error: 工具参数无效"
            });
        }
        if let Some(fields) = contract.definition.input_schema["properties"].as_object() {
            for (key, field) in fields {
                if args.get(key).is_none()
                    && let Some(default) = field.get("default")
                {
                    args[key] = default.clone();
                }
            }
        }
        let limit = args["max_bytes"]
            .as_u64()
            .unwrap_or(result::DISPLAY_LIMIT as u64) as usize;
        let markdown = args["response_format"] == "markdown";
        let mutating = contract.mutating(&args);
        let measure = matches!(
            name,
            "mijia_get_devices"
                | "mijia_get_properties"
                | "mijia_get_data_sources"
                | "mijia_snapshot"
                | "mijia_climate"
                | "mijia_control"
                | "mijia_control_capabilities"
        )
        .then(|| args.clone());
        let started = Instant::now();
        let outcome = match name {
            "mijia_auth" => self.auth(&mut args).await,
            "mijia_status" if args.get("section").is_some() => self.inspect_local(&args).await,
            "mijia_status" => {
                let mut value = status(self.connections.as_ref(), args["verify"] == true).await;
                if let Some(state) = self.connections.automatic_login() {
                    value["autoLogin"] = json!(state);
                }
                Ok(value)
            }
            "mijia_disconnect" => self
                .connections
                .disconnect()
                .await
                .map(|()| json!({"success":true,"connected":false})),
            "mijia_set_variable" | "mijia_create_variable" | "mijia_delete_variable"
                if self.bridge_reserved(&args).await =>
            {
                Err(Error::Conflict("reserved bridge variable"))
            }
            "mijia_control" if args.get("bridge").is_some() => self.bridge_command(&args).await,
            "mijia_control" if args.get("automation").is_some() => {
                let exec = args["execute"] == true;
                let mut item = args["automation"].clone();
                if exec {
                    self.automation_manage(&item).await.map(
                        |v| json!({"execute":true,"complete":true,"items":[v],"localOnly":true}),
                    )
                } else {
                    item["status"] = json!("preview");
                    Ok(json!({"execute":false,"complete":true,"items":[item],"localOnly":true}))
                }
            }
            "mijia_climate" | "mijia_control_capabilities" | "mijia_control" => {
                if name == "mijia_climate" && args["execute"] == true {
                    self.manual_climate(&args);
                }
                self.device_control_for(name, &args, guard).await
            }
            "mijia_device_preferences" => self.preferences(&args).await,
            "mijia_calibrate_camera" => self.calibrate_camera(&args).await,
            "mijia_camera_ptz" | "mijia_camera_presets" => self.camera_control(&args).await,
            "mijia_graph_draft_begin"
            | "mijia_graph_draft_append"
            | "mijia_graph_draft_edit"
            | "mijia_graph_draft_status"
            | "mijia_graph_draft_commit"
            | "mijia_graph_draft_discard" => self.draft(name, &args).await,
            _ if contract.write => self.write(name, args).await,
            _ => self.read(name, &args).await,
        };
        if let Some(parameters) = measure {
            let elapsed = started.elapsed().as_millis() as u64;
            match &outcome {
                Ok(v) => self.record_metrics(name, &parameters, v, elapsed).await,
                Err(Error::Timeout(_)) => {
                    self.record_metrics(name, &parameters, &json!({"timeout":true}), elapsed)
                        .await
                }
                Err(_) => {}
            }
        }
        let mut value = match outcome {
            Ok(value) => value,
            Err(error) => return self.failure(name, error),
        };
        // Older write tools have a closed success schema. Keep the warning
        // in display text without changing that object.
        let notice = if mutating
            && contract
                .definition
                .output_schema
                .as_ref()
                .is_some_and(|s| s["properties"].get("warnings").is_none())
        {
            value
                .as_object_mut()
                .and_then(|map| map.shift_remove("warnings"))
        } else {
            None
        };
        if !contract.output.is_valid(&value) {
            if !mutating {
                return result::error("Error: 网关返回的数据不完整");
            }
            return result::confirmed_receipt(&value);
        }
        let display = notice
            .map(|warnings| format!("{warnings}\n{value}"))
            .or_else(|| markdown.then(|| display::markdown(name, &value)).flatten());
        result::reply(value, mutating, display.as_deref(), limit)
    }

    async fn device_control(&self, name: &str, args: &Value) -> Result<Value> {
        self.device_control_for(name, args, None).await
    }
    async fn device_control_for(
        &self,
        name: &str,
        args: &Value,
        access: Option<&dyn mijia_service::control::DeviceGuard>,
    ) -> Result<Value> {
        use mijia_service::control;
        let reader = self.reader.as_deref();
        if name == "mijia_climate"
            && let Some(r) = reader.filter(|r| r.native_vrf().is_some())
        {
            if args["execute"] == true {
                let _guard = self.native.climate.write().await;
                self.native_allowed(r)?;
                let reply = control::climate::native(r, args).await?;
                self.record_climate(r, &reply).await;
                return Ok(reply);
            }
            let _guard = self.native.climate.read().await;
            self.native_allowed(r)?;
            let reply = control::climate::native(r, args).await?;
            self.record_climate(r, &reply).await;
            return Ok(reply);
        }
        let session = self.device_session()?;
        if name == "mijia_control_capabilities" {
            return control::capabilities(
                &session.inventory,
                &session.preferences().await?,
                reader,
                args,
            )
            .await;
        }
        let _serial = self.native.actions.lock().await;
        let _guard = if self.offline_session(&session) {
            None
        } else {
            Some(self.connections.writer().lock().await)
        };
        if !Arc::ptr_eq(&session, &self.device_session()?) {
            return Err(Error::Conflict("gateway session changed"));
        }
        if name == "mijia_climate" {
            return control::climate::run(&session.inventory, reader, args).await;
        }
        let zoom = return_signal::HomeZoom(self, &session);
        let result = control::control_authorized(
            &session.inventory,
            &session.preferences().await?,
            reader,
            args,
            Some(&zoom),
            access,
        )
        .await?;
        if args["execute"] == true {
            for item in result["items"].as_array().into_iter().flatten() {
                if let Some(did) = item["did"].as_str() {
                    session.telemetry.invalidate_device(did);
                }
            }
        }
        Ok(result)
    }

    async fn camera_control(&self, args: &Value) -> Result<Value> {
        let camera = self
            .camera
            .as_ref()
            .ok_or(Error::Unavailable("摄像机直连未启用"))?;
        self.connected()?
            .writer
            .camera_control(camera, string(args, "did")?, args)
            .await
    }

    async fn calibrate_camera(&self, args: &Value) -> Result<Value> {
        let camera = self
            .camera
            .as_ref()
            .ok_or(Error::Unavailable("摄像机校准未启用"))?;
        self.connected()?
            .writer
            .calibrate_camera(camera, string(args, "did")?, args["execute"] == true)
            .await
    }

    async fn preferences(&self, args: &Value) -> Result<Value> {
        // 仅更新本地偏好。切换网关和绑定目标不能交错。
        let _guard = self.connections.writer().lock().await;
        let active = self.connected()?;
        preferences::manage(self.state.as_ref(), &active.inventory, args).await
    }

    fn failure(&self, name: &str, error: Error) -> CallToolResult {
        if name == "mijia_auth" {
            let detail = json!({
                "success": false, "connected": self.connections.active().is_some(),
                "error": error.to_string()
            });
            return result::error(&detail.to_string());
        }
        let tool = name.trim_start_matches("mijia_");
        let message = match error {
            Error::Invalid(message @ "必须提供 id 或 graph 之一") => {
                format!("Error: {message} ({tool})")
            }
            Error::Disconnected => format!(
                "Error: 网关未连接。请先调用 mijia_auth 进行认证。原始错误: 网关未连接，请先调用 mijia_auth ({tool})"
            ),
            Error::Reconciled(prior) => {
                format!("回读已确认上次操作：{prior}。本次未写入，请先核对规则和变量")
            }
            Error::Blocked(prior) => {
                format!("本次未写入，请先核对上次未完成的操作：{prior}")
            }
            Error::Unknown(prior) => format!(
                "操作结果未知，相关写入已暂停：{prior}。请只读核对原网关，不要重复提交或清理"
            ),
            Error::Partial(detail) => {
                format!("操作部分完成：{detail}。先通过只读查询核对当前状态，不要重复提交")
            }
            other => format!("Error: {other} ({tool})"),
        };
        result::error(&message)
    }
}

impl Connected {
    async fn preferences(&self) -> Result<Value> {
        preferences::load(self.state.as_ref(), self.inventory.lease().hub.identity()).await
    }
    async fn context(&self, id: &GraphId, text: &str, nodes: &[Value]) -> Result<Context> {
        let mut tokens = text::device_tokens(text);
        tokens.extend(
            nodes
                .iter()
                .filter_map(|n| n["props"]["did"].as_str().map(str::to_owned)),
        );
        let mut ctx = Context::empty(id.scope());
        if tokens.is_empty() {
            return Ok(ctx);
        }
        ctx.devices = self.inventory.devices(&tokens).await?.as_ref().clone();
        let prefs = self.preferences().await?;
        directory::attach_aliases(&mut ctx.devices, &prefs);
        let mut ids = HashSet::new();
        for token in tokens {
            let did = directory::resolve(&ctx, &prefs, &token)?;
            ids.insert(did);
        }
        let ids = ids.into_iter().collect::<Vec<_>>();
        let details = self.inventory.detail(&ids).await?;
        for (did, record) in ids.into_iter().zip(details) {
            if record["found"] == true {
                ctx.devices.insert(did, record);
            }
        }
        directory::attach_aliases(&mut ctx.devices, &prefs);
        Ok(ctx)
    }
}
