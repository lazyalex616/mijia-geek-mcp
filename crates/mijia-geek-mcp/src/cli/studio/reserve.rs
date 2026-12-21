//! Restrict automatic enrolment to read-only, same-device cards.
//! Persist the intended operation before sending it. Never replay a lost reply.
use super::*;
use crate::cli::analyze;
use mijia_rules::{
    GraphId,
    model::Graph,
    text::{self, Context},
    validation::Variables,
};
use mijia_service::plan::{self, Intent};
use ring::digest::{SHA256, digest};
fn request(name: &str, item: &Value) -> Result<Value> {
    if name.is_empty()
        || name.chars().count() > 36
        || !name
            .chars()
            .all(|s| s.is_alphanumeric() || "_-".contains(s))
        || item["binding"]["writable"] != false
        || item["execute"] != false
    {
        return Err(BAD);
    }
    let body = item["template"]
        .as_str()
        .filter(|v| {
            v.lines().all(|l| {
                l.split_whitespace()
                    .nth(1)
                    .is_some_and(|k| matches!(k, "getvar" | "vset" | "vchange"))
            })
        })
        .ok_or(BAD)?;
    let text = format!(
        "<<< description\n本地备用采集 {name}\n仅按专用请求读取同一设备的属性，回执只写本规则变量。无设备控制动作。\n>>>\n{body}"
    );
    Ok(
        json!({"name":format!("备用采集_{name}"),"text":text,"variables":item["variables"],"enable":true,"dryRun":true}),
    )
}
// A create preview and its commit reserve different IDs. Re-parse the same
// immutable grammar against each real scope, then run the production planner.
fn expected(device: &Value, args: &Value, id: &str) -> Result<plan::Plan> {
    let id: GraphId = id.parse()?;
    if !id.is_reservation() {
        return Err(BAD);
    }
    let mut ctx = Context::empty(id.scope());
    let did = device["did"].as_str().ok_or(BAD)?;
    ctx.devices.insert(did.to_owned(), device.clone());
    let parsed = text::parse(args["text"].as_str().ok_or(BAD)?, &ctx, &[])?;
    if !parsed.variables.is_empty()
        || parsed.nodes.iter().any(|n| match n["type"].as_str() {
            Some("nop" | "varChange" | "varSetNumber") => false,
            Some("deviceGetSetVar") => n["props"]["did"] != did,
            _ => true,
        })
    {
        return Err(BAD);
    }
    let mut vars = Variables::new();
    vars.insert(ctx.scope.to_string(), Default::default());
    let intent = Intent::Create {
        id,
        name: args["name"].as_str().ok_or(BAD)?.to_owned(),
        enable: true,
        nodes: parsed.nodes,
        variables: serde_json::from_value(args["variables"].clone()).map_err(|_| BAD)?,
    };
    plan::validate(plan::candidate(&intent, None, &ctx, 0)?, &ctx, vars)
}
fn validate_readback(plan: &plan::Plan, saved: &Value, vars: &Value, hub: &str) -> Result<()> {
    let predicted = plan.graph().ok_or(BAD)?;
    let graph = Graph::try_from(saved["graph"].clone())?;
    let rev = graph.revisions()?;
    let scope = predicted.id().parse::<GraphId>()?.scope();
    let rows = vars["variables"].as_array().ok_or(BAD)?;
    if saved["hubKey"] != hub
        || saved["truncated"] == true
        || saved["hash"] != rev.hash.as_str()
        || saved["layoutHash"] != rev.layout_hash.as_str()
        || rev.hash != predicted.revisions()?.hash
        || graph.name() != predicted.name()
        || graph.id() != predicted.id()
        || !graph.enabled()
        || vars["scope"] != scope.as_str()
        || vars["truncated"] == true
        || vars["count"] != rows.len()
        || rows.len() != plan.to_create().len()
        || !plan.to_create().iter().all(|v| {
            rows.iter().any(|r| {
                r["scope"] == scope.as_str() && r["id"] == v["id"] && r["type"] == "number"
            })
        })
    {
        return Err(BAD);
    }
    Ok(())
}
fn canonical_read(device: &Value, item: &Value) -> Result<()> {
    let b = &item["binding"];
    let mut fields = vec![json!({"binding":b})];
    for p in b["extra"].as_array().ok_or(BAD)? {
        fields.push(
            json!({"binding":{"did":b["did"],"siid":p["siid"],"piid":p["piid"],"kind":p["kind"]}}),
        );
    }
    if item != &mijia_mcp::tools::bridge_collection(device, &fields)? {
        return Err(BAD);
    }
    Ok(())
}
pub(super) async fn enroll(
    c: &dyn Tools,
    device: &str,
    name: &str,
    out: &str,
    opts: &[&str],
) -> Result<Value> {
    let hub = analyze::verified_hub(c).await?;
    let plan = plans::bridge(c, device).await?;
    let Some([item]) = plan["combinedRead"].as_array().map(Vec::as_slice) else {
        return Err(Error::Invalid("expected one bounded read-only set"));
    };
    let did = item["binding"]["did"].as_str().ok_or(BAD)?;
    let device = plans::device(c, did).await?;
    if device["did"] != did {
        return Err(BAD);
    }
    canonical_read(&device, item)?;
    let mut args = request(name, item)?;
    let mut binding = item["binding"].clone();
    binding["name"] = json!(name);
    let all = c
        .call("mijia_get_graphs", json!({"response_format":"json"}))
        .await?;
    let exists = all["graphs"].as_array().ok_or(BAD)?;
    if all["count"] != exists.len()
        || all["truncated"] == true
        || exists.iter().any(|g| g["name"] == args["name"])
    {
        return Err(Error::Conflict("incomplete list or duplicate graph"));
    }
    let bridge = home::status(c, json!({"section":"bridge"})).await?;
    let bindings = bridge["bindings"].as_array().ok_or(BAD)?;
    if bindings.len() >= 32 || bindings.iter().any(|b| b["name"] == name) {
        return Err(Error::Conflict("binding exists or policy full"));
    }
    let pre = c.call("mijia_create_graph", args.clone()).await?;
    let candidate = expected(&device, &args, pre["graphId"].as_str().ok_or(BAD)?)?;
    let proposed = candidate.preview();
    let count = candidate.graph().ok_or(BAD)?.nodes().len();
    if pre["dryRun"] != true
        || pre["truncated"] == true
        || pre["valid"] == false
        || [
            "nodeCount",
            "name",
            "enable",
            "hash",
            "layoutHash",
            "wouldCreateVariables",
        ]
        .iter()
        .any(|k| pre[*k] != proposed[*k])
    {
        return Err(Error::Conflict(
            "server preview differs from the local read-only template",
        ));
    }
    if analyze::verified_hub(c).await? != hub {
        return Err(Error::Replaced);
    }
    let key = hex::encode(digest(
        &SHA256,
        json!([
            hub,
            args,
            binding,
            device["model"],
            device["urn"],
            exists.len()
        ])
        .to_string()
        .as_bytes(),
    ));
    let mut result = json!({"hubKey":hub,"name":args["name"],"plan":key,"binding":binding,"nodeCount":count,"existingRules":exists.len(),"executed":false,"deviceActions":0,"policyChanged":false});
    match opts {
        [] | ["--dry-run"] => return Ok(result),
        ["--execute", "--plan", v] if *v == key => {}
        _ => return Err(BAD),
    }
    if analyze::verified_hub(c).await? != hub || Path::new(out).exists() {
        return Err(Error::Conflict("target changed or receipt occupied"));
    }
    save(&format!("{out}.intent"), &result)?;
    args["dryRun"] = json!(false);
    let unknown = || {
        Error::Unknown(
            "enrollment sent, inspect original hub and .intent before any further action".into(),
        )
    };
    let receipt = c
        .call("mijia_create_graph", args.clone())
        .await
        .map_err(|_| unknown())?;
    let id = receipt["graphId"]
        .as_str()
        .filter(|s| {
            s.parse::<mijia_rules::GraphId>()
                .is_ok_and(|v| v.is_reservation())
        })
        .ok_or_else(unknown)?;
    if receipt["dryRun"] == true
        || receipt["success"] == false
        || receipt["truncated"] == true
        || exists.iter().any(|g| g["id"] == id)
    {
        return Err(unknown());
    }
    let saved = c
        .call(
            "mijia_get_graph",
            json!({"id":id,"detail":"full","format":"json"}),
        )
        .await
        .map_err(|_| unknown())?;
    let expected = expected(&device, &args, id).map_err(|_| unknown())?;
    let scope = id.parse::<GraphId>().map_err(|_| unknown())?.scope();
    let vars = c
        .call(
            "mijia_get_variables",
            json!({"scope":scope,"response_format":"json"}),
        )
        .await
        .map_err(|_| unknown())?;
    validate_readback(&expected, &saved, &vars, &hub).map_err(|_| unknown())?;
    if analyze::verified_hub(c).await.map_err(|_| unknown())? != hub {
        return Err(unknown());
    }
    binding["graph"] = json!(id);
    binding["hash"] = saved["hash"].clone();
    result["binding"] = binding;
    result["hubKey"] = json!(hub);
    result["executed"] = json!(true);
    save(out, &result).map_err(|_| unknown())?;
    Ok(result)
}
#[test]
fn never_enroll_a_writer() {
    let mut sample = json!({"binding":{"writable":false},"execute":false,"template":"t vchange $R.x > 0 -> n\nn getvar lamp 2/1 $R.val"});
    assert!(request("Test", &sample).is_ok());
    assert!(request("Bad\nID", &sample).is_err());
    sample["template"] = json!("t set lamp 2/1 = true");
    assert!(request("Test", &sample).is_err())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mijia_service::ports::Operation;
    use std::sync::Mutex;
    const NEW: &str = "1000000000002";
    fn fixture() -> Value {
        json!({"found":true,"did":"thermometer","name":"Desk","model":"test.sensor","urn":"urn:miot-spec-v2:device:temperature-humidity-sensor:0000A001:test.sensor:1","properties":[
            {"name":"temperature","siid":2,"piid":1,"serviceName":"environment","dtype":"float","access":["read"]},
            {"name":"relative-humidity","siid":2,"piid":2,"serviceName":"environment","dtype":"float","access":["read"]}]})
    }
    #[test]
    fn read_grammar_must_match_the_bound_ports_and_local_variables() {
        let device = fixture();
        let ports = [
            mijia_mcp::tools::bridge_template(&device, "temperature", 2, 1, false, None).unwrap(),
            mijia_mcp::tools::bridge_template(&device, "humidity", 2, 2, false, None).unwrap(),
        ];
        let item = mijia_mcp::tools::bridge_collection(&device, &ports).unwrap();
        canonical_read(&device, &item).unwrap();
        let source = item["template"].as_str().unwrap();
        for (from, to) in [
            ("2/1", "2/2"),
            ("$R.readAck", "$global.readAck"),
            ("-> next1", "-> readDone"),
            ("getvar thermometer", "set thermometer"),
        ] {
            let mut tampered = item.clone();
            tampered["template"] = json!(source.replace(from, to));
            assert!(canonical_read(&device, &tampered).is_err());
        }
    }
    struct Peer {
        saved: Mutex<Option<Value>>,
        corrupt: bool,
    }
    impl Tools for Peer {
        fn call<'a>(&'a self, name: &'a str, args: Value) -> Operation<'a, Value> {
            Box::pin(async move {
                let hub = "e".repeat(64);
                Ok(match name {
                    "mijia_status" => {
                        json!({"connected":true,"responsive":true,"hubKey":hub,"local":{"bindings":[]}})
                    }
                    "mijia_get_device" => json!({"devices":[fixture()]}),
                    "mijia_get_graphs" => json!({"count":0,"graphs":[]}),
                    "mijia_create_graph" => {
                        let preview = args["dryRun"] == true;
                        let id = if preview { "1000000000001" } else { NEW };
                        let plan = expected(&fixture(), &args, id)?;
                        if preview {
                            let mut v = plan.preview();
                            v["dryRun"] = json!(true);
                            return Ok(v);
                        }
                        assert!(self.saved.lock().unwrap().replace(args).is_none());
                        json!({"graphId":id,"message":"created"})
                    }
                    "mijia_get_graph" => {
                        let plan = expected(
                            &fixture(),
                            self.saved.lock().unwrap().as_ref().unwrap(),
                            NEW,
                        )?;
                        let mut graph = plan.graph().unwrap().raw().clone();
                        if self.corrupt {
                            let n = graph["nodes"]
                                .as_array_mut()
                                .unwrap()
                                .iter_mut()
                                .find(|n| n["type"] == "deviceGetSetVar")
                                .unwrap();
                            n["props"]["did"] = json!("another");
                        }
                        let rev = Graph::try_from(graph.clone())?.revisions()?;
                        json!({"hubKey":hub,"graph":graph,"hash":rev.hash,"layoutHash":rev.layout_hash})
                    }
                    "mijia_get_variables" => {
                        let plan = expected(
                            &fixture(),
                            self.saved.lock().unwrap().as_ref().unwrap(),
                            NEW,
                        )?;
                        let scope = NEW.parse::<GraphId>()?.scope();
                        assert_eq!(args["scope"], scope.as_str());
                        json!({"scope":scope,"count":plan.to_create().len(),"variables":plan.to_create()})
                    }
                    _ => panic!("unexpected operation: {name}"),
                })
            })
        }
    }
    #[tokio::test]
    async fn enrollment_verifies_the_committed_scope_and_never_retries_a_changed_binding() {
        for corrupt in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let receipt = dir.path().join("binding.json");
            let out = receipt.to_str().unwrap();
            let c = Peer {
                saved: Mutex::new(None),
                corrupt,
            };
            let preview = enroll(&c, "Desk", "Study", out, &[]).await.unwrap();
            assert!(c.saved.lock().unwrap().is_none());
            let opts = ["--execute", "--plan", preview["plan"].as_str().unwrap()];
            let r = enroll(&c, "Desk", "Study", out, &opts).await;
            if corrupt {
                assert!(matches!(r, Err(Error::Unknown(_))));
                assert!(!receipt.exists());
            } else {
                assert_eq!(r.unwrap()["binding"]["graph"], NEW);
                assert!(receipt.exists());
            }
            assert!(Path::new(&format!("{out}.intent")).exists());
            assert!(enroll(&c, "Desk", "Study", out, &opts).await.is_err());
        }
    }
}
