//! Explicit assignment of each physical transport. Fail closed on a missing
//! or retired native route. Never replay a command on the legacy adapter.
mod monitor;
pub use monitor::Central;

use crate::vrf::Vrf;
use mijia_service::{
    Error, Result,
    control::{Address, Command},
    ports::{HubIdentity, Operation},
    telemetry::Reader,
};
use serde_json::{Value, json};
use std::sync::Arc;

pub struct Local {
    identity: HubIdentity,
    central: Option<Arc<Central>>,
    vrf: Option<Arc<Vrf>>,
    legacy: Option<Arc<dyn Reader>>,
}

fn child(address: &Address) -> bool {
    let did = match address {
        Address::Property { did, .. } | Address::Action { did, .. } => did,
    };
    did.starts_with("proxy.")
}

impl Local {
    pub fn new(
        central: Option<Arc<Central>>,
        vrf: Option<Arc<Vrf>>,
        legacy: Option<Arc<dyn Reader>>,
    ) -> Result<Self> {
        let ids = [
            central.as_ref().map(|b| b.identity()),
            vrf.as_ref().map(|b| b.identity()),
            legacy.as_ref().map(|b| b.identity()),
        ];
        let mut ids = ids.into_iter().flatten();
        let identity = ids.next().ok_or(Error::Invalid("missing transport"))?;
        if ids.any(|id| id != identity) {
            return Err(Error::Invalid("transport hub mismatch"));
        }
        Ok(Self {
            identity,
            central,
            vrf,
            legacy,
        })
    }

    fn destination(&self, vrf: bool) -> Option<&dyn Reader> {
        if vrf {
            if let Some(bus) = &self.vrf {
                return Some(bus.as_ref());
            }
        } else if let Some(hub) = &self.central {
            return Some(hub.as_ref());
        }
        self.legacy.as_deref()
    }
}

impl Reader for Local {
    fn native_hub(&self) -> bool {
        self.central.is_some()
    }

    fn start_native(&self) {
        if let Some(central) = &self.central {
            central.start_native();
        }
    }

    fn identity(&self) -> HubIdentity {
        self.identity
    }
    fn native_vrf(&self) -> Option<mijia_service::control::climate::VrfRoster> {
        self.vrf.as_ref()?.native_vrf()
    }
    fn control_vrf(&self, cmd: Command, before: Value) -> Operation<'_, Value> {
        match self.vrf.as_deref() {
            Some(bus) => bus.control_vrf(cmd, before),
            None => Box::pin(async { Err(Error::NotSent("native VRF not configured")) }),
        }
    }
    fn allows(&self, a: &Address) -> bool {
        self.destination(child(a))
            .is_some_and(|route| route.allows(a))
    }
    fn fetch(&self, request: Value) -> Operation<'_, Value> {
        Box::pin(async move {
            let op = request["op"]
                .as_str()
                .ok_or(Error::Invalid("reader op"))?
                .to_owned();
            if op == "network_audit" {
                let mut report = crate::network::audit();
                if let Some(bus) = &self.vrf {
                    report["vrf"] = bus.audit();
                }
                return Ok(report);
            }
            if op == "cert_doctor" {
                return self
                    .central
                    .as_ref()
                    .ok_or(Error::Unavailable("native MIPS disabled"))?
                    .doctor()
                    .await;
            }
            let vrf = op == "vrf_read";
            let route = self.destination(vrf);
            if op == "routes" {
                let mut reply = match route {
                    Some(r) => match tokio::time::timeout(
                        std::time::Duration::from_secs(7),
                        r.fetch(request),
                    )
                    .await
                    {
                        Ok(Ok(reply)) if reply.is_object() => reply,
                        _ => {
                            json!({"providerError":true,"connected":false,"devices":[],"subscriptions":0})
                        }
                    },
                    None => json!({"connected":false,"devices":[],"subscriptions":0}),
                };
                reply["hubTransport"] = json!(if self.central.is_some() {
                    "native_mips"
                } else if self.legacy.is_some() {
                    "ha_adapter"
                } else {
                    "disabled"
                });
                reply["vrfTransport"] = json!(if self.vrf.is_some() {
                    "native_miio"
                } else if self.legacy.is_some() {
                    "ha_adapter"
                } else {
                    "disabled"
                });
                reply["haAdapterConfigured"] = json!(self.legacy.is_some());
                return Ok(reply);
            }
            if op == "signals" && self.central.is_none() {
                return Err(Error::Unavailable("native event subscriptions disabled"));
            }
            if !matches!(op.as_str(), "read" | "events" | "signals" | "vrf_read") {
                return Err(Error::Invalid("reader op"));
            }
            let mut reply = route
                .ok_or(Error::Unavailable("local route disabled"))?
                .fetch(request)
                .await?;
            let via = if vrf && self.vrf.is_some() {
                "native_miio"
            } else if !vrf && self.central.is_some() {
                "native_mips"
            } else {
                "ha_adapter"
            };
            reply["transport"] = json!(via);
            if let Some(items) = reply.get_mut("items").and_then(Value::as_array_mut) {
                for row in items.iter_mut().filter(|v| v.is_object()) {
                    row["transport"] = json!(via);
                }
            }
            Ok(reply)
        })
    }
    fn control(&self, command: Command) -> Operation<'_, Value> {
        Box::pin(async move {
            let target = self
                .destination(child(command.address()))
                .filter(|r| r.allows(command.address()))
                .ok_or(Error::NotSent("local control disabled"))?;
            let is_child = child(command.address());
            let mut reply = target.control(command).await?;
            if !reply.is_object() {
                return Err(Error::Unknown("unconfirmed local response".into()));
            }
            reply["transport"] = json!(if is_child && self.vrf.is_some() {
                "native_miio"
            } else if !is_child && self.central.is_some() {
                "native_mips"
            } else {
                "ha_adapter"
            });
            Ok(reply)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    struct Legacy(AtomicU32);
    impl Reader for Legacy {
        fn identity(&self) -> HubIdentity {
            crate::reader::identity("1234")
        }
        fn fetch(&self, _: Value) -> Operation<'_, Value> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Box::pin(async { Ok(json!({"devices":[],"connected":true})) })
        }
        fn allows(&self, _: &Address) -> bool {
            true
        }
    }
    #[tokio::test]
    async fn native_vrf_never_delegates_unknown_children_or_missing_grants() {
        let legacy = Arc::new(Legacy(AtomicU32::new(0)));
        let cfg = json!({"hub_did":"1234","parent":"123","host":"192.168.1.42","units":[{"did":"proxy.123.1","name":"AC","roomName":"Desk"}],"token":"11".repeat(16)});
        let bus = Arc::new(Vrf::new(cfg.to_string().as_bytes(), "1234").unwrap());
        let local = Local::new(None, Some(bus), Some(legacy.clone())).unwrap();
        let child = Address::Property {
            did: "proxy.123.1".into(),
            siid: 2,
            piid: 4,
        };
        assert!(!local.allows(&child));
        assert!(
            local
                .fetch(json!({"op":"vrf_read","did":"proxy.123.2"}))
                .await
                .is_err()
        );
        assert_eq!(legacy.0.load(Ordering::Relaxed), 0);
        assert!(local.fetch(json!({"op":"signals"})).await.is_err());
        assert_eq!(legacy.0.load(Ordering::Relaxed), 0);
        let audit = local.fetch(json!({"op":"network_audit"})).await.unwrap();
        assert_eq!(audit["vrf"]["readBatches"], 0);
        assert!(audit["requests"]["pairedIssuance"]["blocked"].is_number());
        assert!(local.fetch(json!({"op":"cert_doctor"})).await.is_err());
        assert_eq!(legacy.0.load(Ordering::Relaxed), 0);
        let route = local.fetch(json!({"op":"routes"})).await.unwrap();
        assert_eq!(route["hubTransport"], "ha_adapter");
        assert_eq!(route["vrfTransport"], "native_miio");
        assert_eq!(legacy.0.load(Ordering::Relaxed), 1);
    }
}
