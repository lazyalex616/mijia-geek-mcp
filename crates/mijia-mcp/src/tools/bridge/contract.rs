//! Compare the entire active card set to a template, independently of the
//! supplied revision. Notes and coordinates do not expand the grant.
use super::{Binding, Connected, Error, Kind, Operations, Result, Value, json};
use mijia_rules::{
    model::Graph,
    same_value,
    text::{self, Context},
    validation,
};
use mijia_service::{inventory::normalize, query};
use std::sync::Arc;

const CHANGED: Error = Error::Conflict("Geek bridge graph changed");
const PORT: Error = Error::Conflict("Geek bridge device or property changed");
pub(super) const FIELDS: &[&str] = &[
    "readVal1", "readVal2", "readVal3", "readVal4", "readVal5", "readVal6", "readVal7",
];
const READ: &[&str] = &["readReq", "readVal", "readAck"];
const SWITCH: &[&str] = &["onReq", "onAck", "offReq", "offAck"];
const EVENT: &[&str] = &["eventAt"];

impl Binding {
    pub(super) fn variables(&self) -> impl Iterator<Item = &'static str> {
        let primary = if self.kind == Kind::Event {
            EVENT
        } else {
            READ
        };
        let extra = if self.writable { SWITCH } else { &[] };
        primary
            .iter()
            .chain(extra)
            .chain(FIELDS.iter().take(self.extra.len()))
            .copied()
    }

    /// Only device addresses from the private binding, never any tool inputs,
    /// enter this fixed grammar.
    fn grammar(&self) -> Result<String> {
        let did = &self.did;
        let s = self.siid;
        let mut body = match self.kind {
            Kind::Event => format!(
                r#"eventTrigger in {did} {s}.e{} -> eventDone
eventDone vset $R.eventAt = "now()""#,
                self.eiid.ok_or(PORT)?
            ),
            _ => format!(
                r#"readTrigger vchange $R.readReq > 0 -> readValue
readValue getvar {did} {s}/{} $R.readVal -> readDone
readDone vset $R.readAck = "{{{{$R.readReq}}}}""#,
                self.piid.ok_or(PORT)?
            ),
        };
        if !self.extra.is_empty() {
            body = format!(
                "readTrigger vchange $R.readReq > 0 -> readValue\nreadValue getvar {did} {s}/{} $R.readVal -> next1",
                self.piid.ok_or(PORT)?
            );
            for (idx, field) in self.extra.iter().enumerate() {
                let dest = if idx + 1 == self.extra.len() {
                    "readDone".to_owned()
                } else {
                    format!("next{}", idx + 2)
                };
                body.push_str(&format!(
                    "\nnext{} getvar {did} {}/{} $R.{} -> {dest}",
                    idx + 1,
                    field.siid,
                    field.piid,
                    FIELDS[idx]
                ));
            }
            body.push_str(
                r#"
readDone vset $R.readAck = "{{$R.readReq}}""#,
            );
        }
        if self.writable {
            let p = self.piid.ok_or(PORT)?;
            let [high, low] = self
                .levels
                .map(|v| v.map(|n| n.to_string()))
                .unwrap_or(["true".into(), "false".into()]);
            body.push_str(&format!(
                r#"
onTrigger vchange $R.onReq > 0 -> onSet
onSet set {did} {s}/{p} = {high} -> onDone
onDone vset $R.onAck = "{{{{$R.onReq}}}}"
offTrigger vchange $R.offReq > 0 -> offSet
offSet set {did} {s}/{p} = {low} -> offDone
offDone vset $R.offAck = "{{{{$R.offReq}}}}""#
            ));
        }
        Ok(body)
    }
    pub(super) fn template(&self, ctx: &Context) -> Result<Vec<Value>> {
        Ok(text::parse(&self.grammar()?, ctx, &[])?.nodes)
    }

    fn contract(&self, ctx: &Context, g: &Graph, vars: &[Value]) -> Result<()> {
        if !g.enabled() || g.id() != self.graph.as_str() || g.revisions()?.hash != self.hash {
            return Err(CHANGED);
        }
        if self.variables().count() != vars.len()
            || !self.variables().all(|id| {
                vars.iter().any(|v| {
                    v["id"] == id && v["type"] == "number" && v["scope"] == ctx.scope.as_str()
                })
            })
        {
            return Err(Error::Conflict(
                "Geek bridge variable type or scope changed",
            ));
        }
        let cards = self.template(ctx)?;
        let active = g
            .nodes()
            .iter()
            .filter(|n| n["type"] != "nop")
            .collect::<Vec<_>>();
        if cards.len() != active.len()
            || !cards.iter().all(|expected| {
                active.iter().any(|n| {
                    ["id", "type", "inputs", "outputs", "props"]
                        .iter()
                        .all(|k| same_value(&n[*k], &expected[*k]))
                        && n["cfg"]["urn"] == expected["cfg"]["urn"]
                })
            })
        {
            return Err(Error::Conflict("Geek bridge wiring or port mismatch"));
        }
        if validation::structure(g.nodes())
            .iter()
            .any(|issue| !issue.warning)
            || validation::capabilities(g.nodes(), &ctx.devices)
                .iter()
                .any(|issue| !issue.warning)
        {
            return Err(PORT);
        }
        Ok(())
    }
    fn check_model(&self, d: &Value) -> Result<()> {
        for p in &self.extra {
            let mut other = self.clone();
            other.extra.clear();
            other.kind = p.kind;
            other.siid = p.siid;
            other.piid = Some(p.piid);
            other.check_model(d)?;
        }
        if self.kind == Kind::Event {
            return Ok(());
        }
        let p = d["properties"]
            .as_array()
            .and_then(|a| {
                a.iter().find(|p| {
                    p["siid"] == self.siid && p["piid"].as_u64() == self.piid.map(u64::from)
                })
            })
            .ok_or(PORT)?;
        let service = p["serviceName"].as_str().unwrap_or("");
        let prop = p["name"].as_str().unwrap_or("");
        let permitted = match self.kind {
            Kind::Light => service == "light" && prop == "on",
            // Outlets can also advertise a switch/on service. Never infer a wall
            // channel from that service name alone.
            Kind::Switch => {
                matches!(service, "switch" | "wall-switch")
                    && prop == "on"
                    && d["urn"].as_str().is_some_and(|urn| {
                        matches!(urn.split(':').nth(3), Some("switch" | "wall-switch"))
                    })
            }
            Kind::Mute | Kind::Volume => {
                service == "speaker"
                    && prop
                        == if self.kind == Kind::Mute {
                            "mute"
                        } else {
                            "volume"
                        }
            }
            Kind::Contact => matches!(
                prop,
                "contact-state" | "contact" | "open-state" | "door-state"
            ),
            Kind::Occupancy => matches!(prop, "occupancy-status" | "occupancy" | "someone-moving"),
            Kind::Motion => matches!(prop, "motion-state" | "motion-detected" | "motion"),
            Kind::Humidity => prop == "relative-humidity",
            Kind::Battery => prop == "battery-level",
            Kind::Brightness => service == "light" && prop == "brightness",
            Kind::ColorTemperature => service == "light" && prop == "color-temperature",
            Kind::Temperature => prop == "temperature",
            Kind::Event => false,
        };
        let access = |v: &str| {
            p["access"]
                .as_array()
                .is_some_and(|a| a.iter().any(|a| a == v))
        };
        let typed = match self.kind {
            Kind::Light | Kind::Switch | Kind::Mute => p["dtype"] == "bool",
            Kind::Contact | Kind::Motion | Kind::Occupancy => {
                matches!(p["dtype"].as_str(), Some("bool" | "uint8" | "int8"))
            }
            _ => matches!(
                p["dtype"].as_str(),
                Some("float" | "int8" | "int16" | "int32" | "uint8" | "uint16" | "uint32")
            ),
        };
        if !permitted || !typed || !access("read") || (self.writable && !access("write")) {
            return Err(PORT);
        }
        if let Some(values) = self.levels {
            let r = &p["range"];
            let (lo, hi, step) = (
                r["min"].as_u64().ok_or(PORT)?,
                r["max"].as_u64().ok_or(PORT)?,
                r["step"].as_u64().filter(|s| *s > 0).ok_or(PORT)?,
            );
            if !values
                .into_iter()
                .map(u64::from)
                .all(|v| (lo..=hi).contains(&v) && (v - lo).is_multiple_of(step))
            {
                return Err(PORT);
            }
        }
        Ok(())
    }
}

impl Operations {
    pub(super) fn check_bridge_session(&self, active: &Arc<Connected>) -> Result<()> {
        let hub = active.inventory.lease().hub.as_ref();
        if !hub.is_connected()
            || hub.identity().is_none()
            || self.connections.automatic_login() == Some("paused")
            || self
                .reader
                .as_ref()
                .is_some_and(|r| Some(r.identity()) != hub.identity())
            || !Arc::ptr_eq(active, &self.connected()?)
        {
            return Err(Error::Replaced);
        }
        Ok(())
    }
    pub(super) async fn check_bridge_binding(
        &self,
        active: &Arc<Connected>,
        b: &Binding,
    ) -> Result<()> {
        self.check_bridge_session(active)?;
        let trusted = self.bridge.trusted.as_deref().ok_or(PORT)?;
        let roster = active.inventory.refresh_devices().await?;
        let mut hubs = roster
            .iter()
            .filter(|(_, d)| d["model"] == "xiaomi.gateway.hub1");
        if !hubs
            .next()
            .is_some_and(|(id, d)| id == trusted && d["online"] == true)
            || hubs.next().is_some()
        {
            return Err(Error::Conflict("Geek bridge hub changed"));
        }
        let item = roster.get(&b.did).ok_or(PORT)?;
        if item
            .get("did")
            .is_some_and(|id| id != &b.did && id.as_u64().is_none_or(|v| v.to_string() != b.did))
        {
            return Err(PORT);
        }
        if item["online"] != true {
            return Err(Error::Unavailable("Geek bridge device offline or unknown"));
        }
        let urn = item["urn"].as_str().ok_or(PORT)?;
        // Avoid the ordinary online model resolver on cache misses.
        let raw = self
            .models
            .cached(urn.to_owned())
            .await
            .map_err(|_| Error::Unavailable("Geek bridge model not cached"))?;
        if raw.get("type").is_some_and(|v| v != urn) {
            return Err(PORT);
        }
        let mut d = Value::Object(normalize(&raw)?);
        d["urn"] = json!(urn);
        b.check_model(&d)?;
        let mut ctx = Context::empty(b.graph.scope());
        ctx.devices.insert(b.did.clone(), d);
        let hub = active.inventory.lease().hub.as_ref();
        let (graph, vars) = tokio::try_join!(
            query::graph(hub, &b.graph),
            query::variable_list(hub, ctx.scope.as_str())
        )?;
        b.contract(&ctx, &graph, &vars)?;
        self.check_bridge_session(active)
    }
}
impl Binding {
    pub(super) fn draft(&self, d: &Value, ctx: &Context) -> Result<String> {
        self.check_model(d)?;
        let cards = self.template(ctx)?;
        if validation::capabilities(&cards, &ctx.devices)
            .iter()
            .any(|i| !i.warning)
        {
            return Err(PORT);
        }
        self.grammar()
    }
}
