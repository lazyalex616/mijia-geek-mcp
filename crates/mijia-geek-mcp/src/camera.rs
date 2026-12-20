//! Camera credentials are private deployment inputs. Read only on demand,
//! never from a tool argument, and keep out of command lines and responses.
use crate::{
    account::read,
    prewarm::Prewarm,
    returns::{Report, Watch},
    vision::Vision,
};
use mijia_gateway::cloud::activity;
use mijia_mcp::tools::alignment::AlignmentPort;
use mijia_service::commit::camera::MODEL;
use mijia_service::{
    Error, Result,
    commit::camera::{CalibrationPort, Camera, Status},
    ports::Operation,
};
use mijia_state::FileState;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const VISUAL_COOLDOWN_MS: u64 = 21_600_000;

#[derive(Clone, Copy)]
struct VisualTarget {
    angle: i32,
    elevation: i32,
}

impl VisualTarget {
    fn accepts(self, (angle, elevation): (i32, i32)) -> bool {
        self.angle.abs_diff(angle) <= 6 && self.elevation.abs_diff(elevation) <= 9
    }
}

enum Calibration {
    Preview,
    Standard,
    Guarded,
    Visual { target: VisualTarget, event_ms: u64 },
}

pub struct Schedule {
    pub graph: mijia_mcp::tools::GraphId,
    pub hour: u8,
    pub minute: u8,
    pub extra: Option<(u8, u8)>,
}

fn schedule(
    env: &impl Fn(&str) -> Option<String>,
) -> std::result::Result<Option<Schedule>, &'static str> {
    const INVALID: &str =
        "MIJIA_CAMERA_CALIBRATION requires graph_id@HH:MM in UTC+8 and a configured camera";
    let Some(value) = env("MIJIA_CAMERA_CALIBRATION").filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    let (graph, hm) = value.split_once('@').ok_or(INVALID)?;
    let graph = graph.parse().map_err(|_| INVALID)?;
    let (hm, extra) = hm.split_once(',').map_or((hm, None), |(a, b)| (a, Some(b)));
    let parse_time = |hm: &str| -> std::result::Result<(u8, u8), &'static str> {
        let (h, m) = hm.split_once(':').ok_or(INVALID)?;
        if h.len() != 2 || m.len() != 2 || !h.bytes().chain(m.bytes()).all(|c| c.is_ascii_digit()) {
            return Err(INVALID);
        }
        let hour = h.parse::<u8>().map_err(|_| INVALID)?;
        let minute = m.parse::<u8>().map_err(|_| INVALID)?;
        if hour > 23 || minute > 59 {
            return Err(INVALID);
        }
        Ok((hour, minute))
    };
    let (hour, minute) = parse_time(hm)?;
    let extra = extra.map(parse_time).transpose()?;
    if extra == Some((hour, minute)) {
        return Err(INVALID);
    }
    Ok(Some(Schedule {
        extra,
        graph,
        hour,
        minute,
    }))
}

pub struct Settings {
    pub vision: Option<Arc<Vision>>,
    pub schedule: Option<Schedule>,
    pub watch: Option<Watch>,
    pub prewarm: Option<Prewarm>,
    peers: Vec<(String, String)>,
    path: PathBuf,
    did: String,
    visual_target: Option<VisualTarget>,
}
struct DirectCamera {
    primary: String,
    peers: Vec<(String, String)>,
    report: Option<Report>,
    vision: Option<Arc<Vision>>,
    path: PathBuf,
    state: FileState,
    visual_target: Option<VisualTarget>,
}
impl Settings {
    /// A trusted, deployment-local reference for preset 1 in camera units.
    pub fn with_visual_target(mut self, angle: i32, elevation: i32) -> Self {
        self.visual_target = ((1..=101).contains(&angle) && (1..=101).contains(&elevation))
            .then_some(VisualTarget { angle, elevation });
        self
    }

    pub fn bind(self, state: FileState) -> Result<Camera> {
        Camera::new(
            self.did.clone(),
            Box::new(DirectCamera {
                primary: self.did,
                peers: self.peers.clone(),
                report: self.watch.map(|w| w.report),
                vision: self.vision,
                path: self.path,
                state,
                visual_target: self.visual_target,
            }),
        )?
        .with_peers(self.peers)
    }
}

pub fn configured(
    env: impl Fn(&str) -> Option<String>,
) -> std::result::Result<Option<Settings>, &'static str> {
    let path = env("MIJIA_CAMERA_CREDENTIALS").unwrap_or_default();
    let did = env("MIJIA_CAMERA_DID").unwrap_or_default();
    let vision = Vision::configured(&env, &did)?;
    let schedule = schedule(&env)?;
    let mut peers = Vec::new();
    for (key, model) in [
        ("MIJIA_CAMERA_ZOOM_DID", "xiaomi.camera.083ac1"),
        ("MIJIA_CAMERA_MAX_DID", "xiaomi.camera.pc02"),
    ] {
        if let Some(id) = env(key).filter(|s| !s.is_empty()) {
            peers.push((id, model.to_string()));
        }
    }
    let key_path = env("MIJIA_CAMERA_TRAFFIC_KEY").filter(|s| !s.is_empty());
    let relay_key = env("MIJIA_CAMERA_RELAY_KEY").filter(|s| !s.is_empty());
    let wifi_key = env("MIJIA_CAMERA_WIFI_KEY").filter(|s| !s.is_empty());
    let wifi_ids = env("MIJIA_CAMERA_WIFI_DIDS").filter(|s| !s.is_empty());
    if wifi_key.is_some() != wifi_ids.is_some() || (wifi_key.is_some() && key_path.is_none()) {
        return Err(
            "camera Wi-Fi metering needs a WAN meter, separate key and explicit camera list",
        );
    }
    if relay_key.is_some() && key_path.is_none() {
        return Err("camera relay requires a WAN meter");
    }
    let prewarm = env("MIJIA_CAMERA_PREWARM").filter(|s| !s.is_empty());
    let graph = env("MIJIA_CAMERA_RETURN_GRAPH").filter(|v| !v.is_empty());
    if graph.is_none() && (key_path.is_some() || prewarm.is_some()) {
        return Err("camera traffic and preview require a return monitor");
    }
    if path.is_empty()
        && did.is_empty()
        && schedule.is_none()
        && peers.is_empty()
        && graph.is_none()
    {
        return Ok(None);
    }
    if !Path::new(&path).is_absolute()
        || path.chars().any(char::is_control)
        || !did
            .parse::<u64>()
            .is_ok_and(|n| n != 0 && n.to_string() == did)
    {
        return Err(
            "set MIJIA_CAMERA_CREDENTIALS to an absolute file and MIJIA_CAMERA_DID to its decimal device ID",
        );
    }
    let watch = if let Some(id) = graph {
        if vision.as_ref().is_some_and(|v| v.automatic) {
            return Err("disable automatic visual motion for guarded returns");
        }
        let viewers = if let Some(key) = key_path {
            let mut allowed = vec![did.clone()];
            allowed.extend(peers.iter().map(|(d, _)| d.clone()));
            let feed = crate::viewers::Viewers::configured(Path::new(&key), &allowed)?;
            let mut feed = feed;
            if let Some(path) = relay_key {
                feed = feed.with_relay(Path::new(&path), &allowed)?;
            }
            if let (Some(path), Some(ids)) = (wifi_key, wifi_ids.as_deref()) {
                let ids: Vec<_> = ids.split(',').map(|id| id.trim().to_owned()).collect();
                feed = feed.with_wifi(Path::new(&path), &ids)?;
            }
            feed
        } else {
            crate::viewers::Viewers::default()
        };
        Some(Watch {
            viewers,
            path: PathBuf::from(&path),
            primary: did.clone(),
            peers: peers.clone(),
            graph: id.parse().map_err(|_| "invalid return graph")?,
            report: Report::default(),
        })
    } else {
        None
    };
    let prewarm = prewarm
        .as_deref()
        .zip(watch.as_ref())
        .map(|(input, watch)| Prewarm::configured(input, watch, wifi_ids.as_deref()))
        .transpose()?;
    Ok(Some(Settings {
        prewarm,
        watch,
        peers,
        vision,
        schedule,
        path: PathBuf::from(path),
        did,
        visual_target: None,
    }))
}

impl DirectCamera {
    async fn credentials(&self) -> Result<zeroize::Zeroizing<Vec<u8>>> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || read(&path))
            .await
            .map_err(|_| Error::Storage("camera credential reader stopped"))?
    }

    async fn calibrate(&self, did: &str, trigger: Calibration) -> Result<Status> {
        let data = self.credentials().await?;
        if matches!(trigger, Calibration::Guarded) {
            if !self.report.as_ref().is_some_and(|r| r.ready(did)) {
                return Ok(Status::Rejected);
            }
            let io = activity::open(&data, did, &[])
                .await
                .map_err(Error::Unavailable)?;
            let now = mijia_service::ports::Clock::millis(&mijia_service::ports::WallClock);
            if io
                .last_visit(did, now)
                .await
                .map_err(Error::Unavailable)?
                .is_some_and(|t| now.saturating_sub(t) < 90_000)
            {
                return Ok(Status::Rejected);
            }
        }
        let result = mijia_gateway::camera::connect(&data, did).await;
        drop(data);
        let mut session = result.map_err(Error::Unavailable)?;
        let reserved = match trigger {
            Calibration::Preview => return Ok(Status::Ready),
            Calibration::Standard => self.state.reserve_calibration().await?,
            Calibration::Guarded => {
                let position = session.position().await.map_err(Error::Unavailable)?;
                let Some(report) = self.report.as_ref().filter(|r| r.ready(did)) else {
                    return Ok(Status::Rejected);
                };
                if report.status(did)["position"] != coordinates(position) {
                    return Ok(Status::Rejected);
                }
                self.state
                    .reserve_visual_calibration(
                        mijia_service::ports::Clock::millis(&mijia_service::ports::WallClock),
                        VISUAL_COOLDOWN_MS,
                    )
                    .await?
            }
            Calibration::Visual { target, event_ms } => {
                // Confirm the camera did not move to the door view while the
                // optical observation was being evaluated. Never reconnect
                // between this check and the single calibration dispatch.
                let Ok(position) = session.position().await else {
                    return Ok(Status::Rejected);
                };
                if !target.accepts(position) {
                    return Ok(Status::Rejected);
                }
                self.state
                    .reserve_visual_calibration(event_ms, VISUAL_COOLDOWN_MS)
                    .await?
            }
        };
        if !reserved {
            return Ok(Status::Cooldown);
        }
        Ok(match session.calibrate().await {
            Ok(()) => Status::Sent,
            Err(_) => Status::Unknown,
        })
    }
}

fn coordinates((angle, elevation): (i32, i32)) -> Value {
    json!({"angle":angle,"elevation":elevation})
}

impl CalibrationPort for DirectCamera {
    fn control<'a>(&'a self, did: &'a str, args: &'a Value) -> Operation<'a, Value> {
        Box::pin(async move {
            let op = args["op"]
                .as_str()
                .ok_or(Error::Invalid("camera operation"))?;
            if op == "alignment" {
                let watch = self
                    .vision
                    .as_ref()
                    .ok_or(Error::Unavailable("visual alignment is disabled"))?;
                let reading = watch.sample().await?;
                return Ok(match reading {
                    Some(m) => {
                        json!({"status":"ok","dx":m.dx,"dy":m.dy,"automatic":watch.automatic,"referenceWidth":2960,"referenceHeight":1666,"threshold":90})
                    }
                    None => {
                        json!({"status":"unknown","message":"未可靠匹配关门位标记，不能据此判断偏差。"})
                    }
                });
            }
            if op == "activity" {
                return Ok(self
                    .report
                    .as_ref()
                    .ok_or(Error::Unavailable("camera monitor disabled"))?
                    .status(did));
            }
            if let Some(report) = &self.report {
                if op == "position"
                    && let Some(channel) = report.channel(did)
                {
                    let pos = channel
                        .lock()
                        .await
                        .position()
                        .await
                        .map_err(Error::Unavailable)?;
                    return Ok(json!({"status":"ok","position":coordinates(pos)}));
                }
                if op == "list"
                    && let Some(reader) = report.reader()
                {
                    return reader.list_presets(did).await.map_err(Error::Unavailable);
                }
            }
            let model = if did == self.primary {
                MODEL
            } else {
                self.peers
                    .iter()
                    .find(|(id, _)| id == did)
                    .map(|(_, model)| model.as_str())
                    .ok_or(Error::Invalid("unbound camera"))?
            };
            let data = self.credentials().await?;
            if matches!(op, "list" | "goto" | "add" | "update" | "delete") {
                return mijia_gateway::cloud::presets::access_bound(
                    &data,
                    &self.primary,
                    did,
                    model,
                    op,
                    args,
                )
                .await
                .map_err(Error::Unavailable);
            }
            if did != self.primary {
                if op != "position" {
                    return Err(Error::Invalid("position query only"));
                }
                let reader =
                    activity::open(&data, &self.primary, &[(did.to_string(), model.to_owned())])
                        .await
                        .map_err(Error::Unavailable)?;
                let mut peer = reader
                    .position_session(did)
                    .await
                    .map_err(Error::Unavailable)?;
                let current = peer.position().await.map_err(Error::Unavailable)?;
                return Ok(json!({"status":"ok","position":coordinates(current)}));
            }
            let mut session = mijia_gateway::camera::connect(&data, did)
                .await
                .map_err(Error::Unavailable)?;
            drop(data);
            if op == "position" {
                let pos = session.position().await.map_err(Error::Unavailable)?;
                return Ok(json!({"status":"ok","position":coordinates(pos)}));
            }
            let direction = args["direction"]
                .as_str()
                .filter(|d| matches!(*d, "left" | "right" | "up" | "down"))
                .ok_or(Error::Invalid("direction"))?;
            if op != "nudge" {
                return Err(Error::Invalid("camera operation"));
            }
            if args["execute"] != true {
                return Ok(
                    json!({"status":"preview","direction":direction,"message":"仅预检。执行时只点动一次，不改常看位。"}),
                );
            }
            if session.nudge(direction).await.is_err() {
                return Ok(
                    json!({"status":"unknown","direction":direction,"message":"点动结果不确定，先看画面，不自动重发。"}),
                );
            }
            let mut result = json!({"status":"sent","direction":direction});
            if let Ok(current) = session.position().await {
                result["position"] = coordinates(current);
            }
            Ok(result)
        })
    }

    fn request<'a>(&'a self, did: &'a str, execute: bool) -> Operation<'a, Status> {
        let trigger = if execute {
            Calibration::Standard
        } else {
            Calibration::Preview
        };
        Box::pin(self.calibrate(did, trigger))
    }

    fn scheduled_request<'a>(&'a self, did: &'a str) -> Operation<'a, Status> {
        Box::pin(self.calibrate(
            did,
            if self.report.is_some() {
                Calibration::Guarded
            } else {
                Calibration::Standard
            },
        ))
    }
    fn visual_request<'a>(&'a self, did: &'a str, event_ms: u64) -> Operation<'a, Status> {
        let Some(target) = self.visual_target else {
            return Box::pin(async { Ok(Status::Rejected) });
        };
        Box::pin(self.calibrate(did, Calibration::Visual { target, event_ms }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_position_guard_uses_both_axes_and_inclusive_limits() {
        let settings = Settings {
            watch: None,
            prewarm: None,
            peers: vec![],
            vision: None,
            schedule: None,
            path: PathBuf::new(),
            did: "101".into(),
            visual_target: None,
        }
        .with_visual_target(50, 50);
        let target = settings.visual_target.unwrap();
        for position in [(44, 41), (56, 59), (50, 50)] {
            assert!(target.accepts(position));
        }
        for position in [(43, 50), (57, 50), (50, 40), (50, 60), (i32::MIN, i32::MAX)] {
            assert!(!target.accepts(position));
        }
        assert!(settings.with_visual_target(102, 50).visual_target.is_none());
        assert_eq!(VISUAL_COOLDOWN_MS, 6 * 60 * 60 * 1000);
    }

    #[tokio::test]
    async fn visual_write_without_reference_does_not_open_credentials_or_reserve() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let port = DirectCamera {
            primary: "101".to_owned(),
            peers: vec![],
            report: None,
            vision: None,
            path: root.path().join("missing"),
            visual_target: None,
            state: FileState::new(state.clone()),
        };
        assert_eq!(
            port.visual_request("101", 1).await.unwrap(),
            Status::Rejected
        );
        assert!(!state.exists());
    }

    #[test]
    fn strict_schedule() {
        assert!(schedule(&|_| None).unwrap().is_none());
        assert_eq!(
            schedule(&|_| Some("demo@04:10,16:10".into()))
                .unwrap()
                .unwrap()
                .extra,
            Some((16, 10))
        );
        let entry = schedule(&|_| Some("graph_demo@04:10".into()))
            .unwrap()
            .unwrap();
        assert_eq!(
            (entry.graph.as_str(), entry.hour, entry.minute),
            ("graph_demo", 4, 10)
        );
        for input in [
            "@04:10",
            "demo@24:00",
            "demo@04:60",
            "demo@4:5",
            "demo@04:10:00",
            "demo@04:10@05:15",
        ] {
            assert!(schedule(&|_| Some(input.to_string())).is_err());
        }
    }
    #[test]
    fn explicit_camera_settings_only() {
        assert!(configured(|_| None).unwrap().is_none());
        assert!(configured(|_| Some("123".into())).is_err());
        let temp = tempfile::tempdir().unwrap();
        for did in ["0", "1", "123", "001", "x", ""] {
            let result = configured(|k| {
                if matches!(
                    k,
                    "MIJIA_CAMERA_CALIBRATION"
                        | "MIJIA_CAMERA_ZOOM_DID"
                        | "MIJIA_CAMERA_MAX_DID"
                        | "MIJIA_CAMERA_RELAY_KEY"
                        | "MIJIA_CAMERA_WIFI_KEY"
                        | "MIJIA_CAMERA_WIFI_DIDS"
                        | "MIJIA_CAMERA_TRAFFIC_KEY"
                        | "MIJIA_CAMERA_PREWARM"
                        | "MIJIA_CAMERA_RETURN_GRAPH"
                        | "MIJIA_CAMERA_VISION_FILE"
                        | "MIJIA_CAMERA_AUTO_ALIGN"
                ) {
                    return None;
                }
                Some(if k == "MIJIA_CAMERA_DID" {
                    did.into()
                } else {
                    temp.path()
                        .join("camera.json")
                        .to_string_lossy()
                        .into_owned()
                })
            });
            assert_eq!(result.is_ok(), matches!(did, "1" | "123"));
            if let Ok(Some(settings)) = result {
                assert!(settings.visual_target.is_none());
            }
        }
    }
    #[test]
    fn private_input_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let secret = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        assert!(read(secret.path()).is_err());
        std::fs::write(secret.path(), b"dummy").unwrap();
        assert_eq!(&**read(secret.path()).unwrap(), b"dummy");
        std::fs::write(secret.path(), vec![0; 8193]).unwrap();
        assert!(read(secret.path()).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            let link = dir.path().join("link");
            std::fs::write(secret.path(), b"dummy").unwrap();
            symlink(secret.path(), &link).unwrap();
            assert!(read(&link).is_err());
            std::fs::set_permissions(secret.path(), std::fs::Permissions::from_mode(0o644))
                .unwrap();
            assert!(read(secret.path()).is_err());
        }
    }
}
