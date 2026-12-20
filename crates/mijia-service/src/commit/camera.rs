//! One primary camera and optional individually configured peers. Calibration has no readable postcondition
//! on the hub, so it must not enter graph recovery or replay.
use super::{Coordinator, active_identity};
use crate::{
    Error, Result,
    inventory::{Inventory, READ_TIMEOUT},
    ports::Operation,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::OnceCell;
use tokio::time::{Instant, timeout_at};

pub const MODEL: &str = "chuangmi.camera.061a01";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Ready,
    Sent,
    Rejected,
    Unknown,
    Cooldown,
}

/// Only return an error for a definite failure before dispatch. A lost
/// response after attempting a write is Status::Unknown.
pub trait CalibrationPort: Send + Sync {
    fn control<'a>(&'a self, _did: &'a str, _args: &'a Value) -> Operation<'a, Value> {
        Box::pin(async { Err(Error::Unavailable("camera controls disabled")) })
    }
    fn request<'a>(&'a self, did: &'a str, execute: bool) -> Operation<'a, Status>;
    /// A trusted timer may have an additional policy on the camera adapter.
    fn scheduled_request<'a>(&'a self, did: &'a str) -> Operation<'a, Status> {
        self.request(did, true)
    }
    /// Only the local visual worker can supply an observation timestamp.
    /// Ports without a position guard must never fall back to a manual write.
    fn visual_request<'a>(&'a self, _did: &'a str, _event_ms: u64) -> Operation<'a, Status> {
        Box::pin(async { Ok(Status::Rejected) })
    }
}

enum Trigger {
    Standard { execute: bool },
    Scheduled,
    Visual { event_ms: u64 },
}

#[derive(Clone, Copy)]
enum Access {
    Activity,
    Exclusive { execute: bool },
}

// Only overlapping activity requests on the same live inventory may share
// a refresh. Never reuse a completed lookup (including the 30s device cache).
struct ActivityRead {
    inventory: Arc<Inventory>,
    data: OnceCell<Arc<Map<String, Value>>>,
}

pub struct Camera {
    did: String,
    port: Box<dyn CalibrationPort>,
    peers: Vec<(String, String)>,
    activity: Mutex<Weak<ActivityRead>>,
}

impl Camera {
    pub fn did(&self) -> &str {
        &self.did
    }

    pub fn new(did: String, port: Box<dyn CalibrationPort>) -> Result<Self> {
        // The local camera session binds exactly one canonical decimal DID.
        if !did
            .parse::<u64>()
            .is_ok_and(|id| id != 0 && id.to_string() == did)
        {
            return Err(Error::Invalid("MIJIA_CAMERA_DID"));
        }
        Ok(Self {
            did,
            port,
            peers: Vec::new(),
            activity: Mutex::default(),
        })
    }

    pub fn with_peers(mut self, peers: Vec<(String, String)>) -> Result<Self> {
        for (i, (did, model)) in peers.iter().enumerate() {
            if !matches!(
                model.as_str(),
                "xiaomi.camera.083ac1" | "xiaomi.camera.pc02"
            ) || !did
                .parse::<u64>()
                .is_ok_and(|n| n > 0 && n.to_string() == *did)
                || did == self.did()
                || peers[..i].iter().any(|(d, m)| d == did || m == model)
            {
                return Err(Error::Invalid("camera peer"));
            }
        }
        self.peers = peers;
        Ok(self)
    }

    async fn activity_devices(
        &self,
        inventory: &Arc<Inventory>,
    ) -> Result<Arc<Map<String, Value>>> {
        let flight = {
            let mut slot = self
                .activity
                .lock()
                .map_err(|_| Error::Unavailable("camera inventory"))?;
            if let Some(read) = slot.upgrade()
                && Arc::ptr_eq(inventory, &read.inventory)
                && !read.data.initialized()
            {
                read
            } else {
                let read = Arc::new(ActivityRead {
                    inventory: inventory.clone(),
                    data: OnceCell::new(),
                });
                *slot = Arc::downgrade(&read);
                read
            }
        };
        flight
            .data
            .get_or_try_init(|| inventory.refresh_devices())
            .await
            .cloned()
    }

    pub fn model(&self, did: &str) -> Option<&str> {
        if did == self.did() {
            return Some(MODEL);
        }
        self.peers
            .iter()
            .find(|(id, _)| id == did)
            .map(|(_, model)| model.as_str())
    }
}

impl Coordinator {
    async fn prepare_camera(
        &self,
        camera: &Camera,
        did: &str,
        access: Access,
    ) -> Result<(Option<tokio::sync::MutexGuard<'_, ()>>, Instant)> {
        let model = camera
            .model(did)
            .ok_or(Error::Invalid("仅允许指定摄像机的完整 DID"))?;
        // Only the local activity report is safe alongside a writer.
        // Keep connection-opening queries, previews and all actions serialized.
        let guard = match access {
            Access::Activity => None,
            Access::Exclusive { .. } => Some(
                self.connections
                    .writer()
                    .try_lock()
                    .map_err(|_| Error::Busy("网关正在处理其他操作"))?,
            ),
        };
        let verify = || {
            let hub = self.hub()?;
            if matches!(access, Access::Exclusive { execute: true }) {
                active_identity(hub)?;
            } else if !hub.is_connected() {
                return Err(Error::Disconnected);
            }
            Ok(())
        };
        verify()?;
        // A successful fresh read also proves the authenticated hub responds.
        let deadline = Instant::now() + READ_TIMEOUT;
        let devices = timeout_at(deadline, async {
            match access {
                Access::Activity => camera.activity_devices(&self.inventory).await,
                Access::Exclusive { .. } => self.inventory.refresh_devices().await,
            }
        })
        .await
        .map_err(|_| Error::Timeout("刷新网关设备清单"))??;
        let device = devices
            .get(did)
            .ok_or(Error::Unavailable("当前网关没有指定摄像机"))?;
        if device["model"] != model
            || device
                .get("did")
                .is_some_and(|id| id != did && !id.as_u64().is_some_and(|n| n.to_string() == did))
        {
            return Err(Error::Conflict("摄像机型号或设备标识不匹配"));
        }
        if device["online"] != true {
            return Err(Error::Unavailable("无法确认摄像机在线"));
        }
        verify()?;
        if Instant::now() >= deadline {
            return Err(Error::Timeout("核对摄像机状态"));
        }
        Ok((guard, deadline))
    }

    pub async fn camera_control(&self, camera: &Camera, did: &str, args: &Value) -> Result<Value> {
        let execute = args["execute"] == true;
        if did != camera.did() && matches!(args["op"].as_str(), Some("nudge" | "alignment")) {
            return Err(Error::Invalid("此操作只支持绑定的 3 Pro"));
        }
        let access = match args["op"].as_str() {
            Some("activity") if args.get("execute").is_none_or(|v| v == false) => Access::Activity,
            Some("list" | "position" | "alignment") if !execute => Access::Exclusive { execute },
            Some("nudge" | "add" | "goto" | "update" | "delete") => Access::Exclusive { execute },
            _ => return Err(Error::Invalid("camera operation")),
        };
        let (_guard, deadline) = self.prepare_camera(camera, did, access).await?;
        match timeout_at(deadline, camera.port.control(did, args)).await {
            Ok(v) => {
                // A session replacement may have raced the lock-free report.
                if matches!(access, Access::Activity) && !self.hub()?.is_connected() {
                    return Err(Error::Disconnected);
                }
                v
            }
            Err(_) if execute => Ok(
                json!({"status":"unknown","message":"可能已执行，请核对实际画面或常看位，勿自动重发。"}),
            ),
            Err(_) => Err(Error::Timeout("camera query")),
        }
    }

    pub async fn calibrate_camera(
        &self,
        camera: &Camera,
        did: &str,
        execute: bool,
    ) -> Result<Value> {
        self.dispatch_calibration(camera, did, Trigger::Standard { execute })
            .await
    }

    pub async fn scheduled_calibration(&self, camera: &Camera) -> Result<Value> {
        self.dispatch_calibration(camera, camera.did(), Trigger::Scheduled)
            .await
    }

    /// A local observation cannot select a different device or bypass the
    /// verified writer lease. Never expose this as an MCP request parameter.
    pub async fn visual_calibration(&self, camera: &Camera, event_ms: u64) -> Result<Value> {
        self.dispatch_calibration(camera, camera.did(), Trigger::Visual { event_ms })
            .await
    }

    async fn dispatch_calibration(
        &self,
        camera: &Camera,
        did: &str,
        trigger: Trigger,
    ) -> Result<Value> {
        if did != camera.did() {
            return Err(Error::Invalid("云台校准直连仅支持绑定的 3 Pro"));
        }
        let execute = !matches!(trigger, Trigger::Standard { execute: false });
        let (_guard, deadline) = self
            .prepare_camera(camera, did, Access::Exclusive { execute })
            .await?;
        let request = match trigger {
            Trigger::Standard { execute } => camera.port.request(did, execute),
            Trigger::Scheduled => camera.port.scheduled_request(did),
            Trigger::Visual { event_ms } => camera.port.visual_request(did, event_ms),
        };
        let status = match timeout_at(deadline, request).await {
            Ok(reply) => reply?,
            Err(_) if execute => Status::Unknown,
            Err(_) => return Err(Error::Timeout("摄像机预检")),
        };
        let status = match (execute, status) {
            (true, Status::Ready) => Status::Unknown,
            (false, Status::Sent) => return Err(Error::Protocol("摄像机预检响应无效")),
            _ => status,
        };
        let message = match status {
            Status::Ready => "摄像机通道已就绪，仅预检，未发送校准指令。",
            Status::Sent => "校准指令已下发，请查看实时画面确认云台是否到位。",
            Status::Rejected => "摄像机通道拒绝了请求。",
            Status::Cooldown => "摄像机正在冷却，本次未发送校准指令。",
            Status::Unknown if execute => "校准结果未知，请查看实时画面确认，切勿自动重试。",
            Status::Unknown => "预检结果未知，未发送校准指令。",
        };
        Ok(json!({"status":status, "message":message}))
    }
}
