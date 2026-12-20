//! Private, deployment-specific exceptions. Never change raw transport state.
use super::*;
use mijia_service::ports::HubIdentity;
use std::collections::BTreeMap;
type Entries = BTreeMap<String, (String, String)>;
#[derive(Default)]
pub struct Monitoring {
    hub: String,
    devices: Entries,
}
impl Monitoring {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let err = || Error::Invalid("invalid health policy");
        let data: Value = serde_json::from_slice(bytes).map_err(|_| err())?;
        if data.as_object().is_none_or(|m| m.len() != 2) {
            return Err(err());
        }
        let hub = data["hubKey"]
            .as_str()
            .filter(|v| v.len() == 64 && v.bytes().all(|c| c.is_ascii_hexdigit()))
            .ok_or_else(err)?;
        let mut devices = Entries::new();
        let mut meters = 0;
        for d in data["devices"]
            .as_array()
            .filter(|a| a.len() <= 128)
            .ok_or_else(err)?
        {
            if d.as_object().is_none_or(|m| m.len() != 3) {
                return Err(err());
            }
            let field = |key: &str| {
                d[key]
                    .as_str()
                    .filter(|s| {
                        !s.is_empty()
                            && s.len() <= 128
                            && s.bytes()
                                .all(|c| c.is_ascii_alphanumeric() || b".:_-".contains(&c))
                    })
                    .ok_or_else(err)
            };
            let (did, model, kind) = (field("did")?, field("model")?, field("kind")?);
            match kind {
                "removable" | "local_unreachable" | "event_only" => {}
                "metered_plug" if model == "cuco.plug.v3" && meters < 4 => meters += 1,
                _ => return Err(err()),
            }
            if devices
                .insert(did.into(), (model.into(), kind.into()))
                .is_some()
            {
                return Err(err());
            }
        }
        Ok(Self {
            hub: hub.to_ascii_lowercase(),
            devices,
        })
    }
    pub(super) fn rules(&self, hub: Option<HubIdentity>) -> Entries {
        if !self.devices.is_empty()
            && hub.is_some_and(|h| {
                h.0.iter().map(|b| format!("{b:02x}")).collect::<String>() == self.hub
            })
        {
            self.devices.clone()
        } else {
            Entries::new()
        }
    }
}
fn meter(read: &Value) -> Value {
    let get = |s: u64, p: u64, name: &str| {
        read["properties"].as_array()?.iter().find(|x| {
            x["siid"] == s
                && x["piid"] == p
                && x["name"] == name
                && x["source"] == "hub"
                && x["transport"] == "native_mips"
                && x["stale"] == false
                && x["cached"] != true
                && x["error"].is_null()
        })
    };
    let on = get(2, 1, "on").and_then(|v| v["value"].as_bool());
    let watts = get(11, 2, "electric-power")
        .filter(|v| matches!(v["unit"].as_str(), Some("W" | "watt" | "watts")))
        .and_then(|v| v["value"].as_f64())
        .filter(|w| *w >= 0.);
    let fault = get(2, 3, "fault").and_then(|v| v["value"].as_u64());
    let status = match (fault, on, watts) {
        (Some(1..), _, _) => "fault",
        (Some(0), Some(false), Some(0.) | None) => "off",
        (Some(0), Some(true), Some(0.)) => "no_measured_load",
        (Some(0), Some(true), Some(_)) => "loaded",
        _ => "unknown",
    };
    json!({"status":status,"on":on,"fault":fault,"watts":watts,"evidence":"native_mips","loadIdentified":false})
}
impl Operations {
    pub fn with_monitoring(mut self, settings: Monitoring) -> Self {
        self.monitoring = settings;
        self
    }
    pub(super) async fn monitored(
        &self,
        hub: HubIdentity,
    ) -> (HashSet<String>, Vec<Value>, Vec<Value>) {
        let mut ignored = HashSet::new();
        let mut notes = vec![];
        let mut readings = vec![];
        let rules = self.monitoring.rules(Some(hub));
        if !rules.is_empty()
            && let Ok(s) = self.device_session()
            && s.inventory.lease().hub.identity() == Some(hub)
            && let Ok(devices) = s.inventory.devices(&[]).await
        {
            for (did, (model, kind)) in rules {
                let Some(d) = devices.get(&did).filter(|d| d["model"] == model) else {
                    continue;
                };
                ignored.insert(did.clone());
                notes.push(json!({"did":did,"kind":kind,"name":d["name"],"hubOnline":d["online"]}));
                if kind != "metered_plug" {
                    continue;
                }
                let mut value = json!({"status":"unavailable"});
                if d["online"]==true && let Ok(pref)=s.preferences().await
                   && let Ok(report)=s.telemetry.snapshot(&s.inventory,&pref,
                      &json!({"device":did,"properties":["2/1","11/2","2/3"],"allowHa":false,"maxAgeSeconds":0}),false).await
                   && let Some([row])=report["devices"].as_array().map(Vec::as_slice)
                   && row["did"]==did && row["model"]==model {
                    value=meter(row)
                }
                value["did"] = json!(did);
                value["name"] = d["name"].clone();
                readings.push(value);
            }
        }
        (ignored, notes, readings)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plug_load_requires_valid_local_evidence() {
        let p = |s: u64, i: u64, n: &str, v: Value| json!({"source":"hub","transport":"native_mips","stale":false,"siid":s,"piid":i,"name":n,"value":v,"unit":"watt"});
        let mut d = json!({"properties":[p(2,1,"on",json!(true)),p(11,2,"electric-power",json!(0)),p(2,3,"fault",json!(0))]});
        assert_eq!(meter(&d)["status"], "no_measured_load");
        d["properties"][1]["value"] = json!(4.5);
        assert_eq!(meter(&d)["status"], "loaded");
        d["properties"][1]["cached"] = json!(true);
        assert_eq!(meter(&d)["status"], "unknown");
        d["properties"][2]["value"] = json!(3);
        assert_eq!(meter(&d)["status"], "fault");
        d["properties"][2]["transport"] = json!("ha_adapter");
        assert_eq!(meter(&d)["status"], "unknown");
    }
    #[test]
    fn exceptions_never_follow_a_different_home() {
        let mut data = json!({"hubKey":"ab".repeat(32),"devices":[{"did":"fixture","model":"a","kind":"event_only"}]});
        let p = Monitoring::parse(data.to_string().as_bytes()).unwrap();
        assert_eq!(p.rules(Some(HubIdentity([171; 32]))).len(), 1);
        assert!(p.rules(Some(HubIdentity([9; 32]))).is_empty());
        data["devices"][0]["kind"] = json!("metered_plug");
        assert!(Monitoring::parse(data.to_string().as_bytes()).is_err());
    }
}
