use super::*;
use mijia_service::ports::Operation;
use std::fs;

const START: u64 = 1_704_124_800_000;
struct Peer {
    now: u64,
    drift: bool,
    moved: bool,
    failure: bool,
}
fn peer(now: u64) -> Peer {
    Peer {
        now,
        drift: false,
        moved: false,
        failure: false,
    }
}
fn rule(id: &str, value: bool) -> Value {
    json!({"id":id,"cfg":{"enable":true,"userData":{"name":"never_echo"}}, "nodes":[
        {"id":"button","type":"deviceInput","props":{"did":"switch","siid":2,"eiid":1},"outputs":{"output":["wait.input"]}},
        {"id":"wait","type":"delay","props":{"timeout":120_000},"outputs":{"output":["target.trigger"]}},
        {"id":"target","type":"deviceOutput","props":{"did":"lamp","siid":2,"piid":1,"value":value}}
    ]})
}
impl Tools for Peer {
    fn call<'a>(&'a self, name: &'a str, args: Value) -> Operation<'a, Value> {
        Box::pin(async move {
            let hub = if self.moved { "b" } else { "a" }.repeat(64);
            match name {
                "mijia_status" if args["verify"] == true => {
                    Ok(json!({"hubKey":hub,"connected":true,"responsive":true}))
                }
                "mijia_get_graph" => {
                    let g = rule(args["id"].as_str().unwrap(), self.drift);
                    let rev = revision(&g)?;
                    Ok(
                        json!({"graph":g,"hubKey":hub,"hash":rev["hash"],"layoutHash":rev["layoutHash"]}),
                    )
                }
                "mijia_status" if args["section"] == "journal" => {
                    if self.failure {
                        return Err(Error::Disconnected);
                    }
                    let to = args["cursor"].as_str().map_or(self.now, |s| {
                        s.split('.').next().unwrap().parse::<u64>().unwrap()
                    });
                    let from = to - args["minutes"].as_u64().unwrap() * 60_000;
                    let mut rows = vec![];
                    if args["property"] == "events" {
                        for t in [START + 320_000, START + 250_000] {
                            if (from..=to).contains(&t) {
                                rows.push(json!({"kind":"signal","at":t,"did":"switch","siid":2,"eiid":1,"secret":"ignored"}));
                            }
                        }
                    }
                    Ok(
                        json!({"local":{"hubKey":hub,"from":from,"to":to,"retentionLimited":false,"items":rows,"cursor":null}}),
                    )
                }
                _ => panic!("unexpected request {name}"),
            }
        })
    }
}
fn dir() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap()
    }
    root
}
async fn start(store: &Store<'_>) -> String {
    let opts = Options::parse(&["--duration", "1h"], &["--duration"]).unwrap();
    let pairs = vec![
        ("demo".into(), rule("demo", true)),
        ("second".into(), rule("second", true)),
    ];
    let brief = create(&peer(START), store, pairs, &opts).await.unwrap();
    assert_eq!(brief["pairs"], 2);
    brief["job"].as_str().unwrap().to_string()
}
#[tokio::test]
async fn resume_preserves_pending_timer_and_replaces_overlap_instead_of_counting_twice() {
    let root = dir();
    let s = Store::open(root.path()).unwrap();
    let id = start(&s).await;
    assert!(Store::open(root.path()).is_err());
    let mut v = s.load(&id).unwrap();
    assert!(!tick(&peer(START + 30_000), &mut v).await.unwrap());
    assert!(tick(&peer(START + 360_000), &mut v).await.unwrap());
    assert_eq!(v["comparisons"][0]["windowSufficient"], false);
    assert_eq!(v["through"], START + 300_000);
    assert!(!v.to_string().contains("ignored\""));
    s.save(&mut v, false).unwrap();
    drop(s);
    let s = Store::open(root.path()).unwrap();
    let mut v = s.load(&id).unwrap();
    let mut broken = peer(START + HOUR + 60_000);
    broken.failure = true;
    assert!(tick(&broken, &mut v).await.is_err());
    assert_eq!(s.load(&id).unwrap()["through"], START + 300_000);
    let mut moved = peer(START + HOUR + 60_000);
    moved.moved = true;
    assert!(matches!(tick(&moved, &mut v).await, Err(Error::Replaced)));
    assert!(tick(&peer(START + HOUR + 60_000), &mut v).await.unwrap());
    assert!(v.get("private").is_none());
    assert_eq!(v["status"], "completed");
    assert_eq!(v["complete"], true);
    assert_eq!(v["changed"], true);
    assert_eq!(v["ticks"], 2);
    for c in v["comparisons"].as_array().unwrap() {
        assert_eq!(c["recording"]["events"], 2);
        assert_eq!(c["intentSummary"]["totals"]["after"]["on"], 1);
        assert_eq!(c["firstDifferenceAt"], START + 440_000);
    }
    s.save(&mut v, false).unwrap();
    drop(s);
    let mut src = Source::default();
    let path = root.path().to_str().unwrap();
    let report = run(&mut src, &["result", path, &id]).await.unwrap();
    assert_eq!(report["execute"], false);
    assert!(!report.to_string().contains("never_echo"));
    let again = run(&mut src, &["tick", path]).await.unwrap();
    assert_eq!(again["notices"], json!([]));
    assert!(src.0.is_none());
}
#[tokio::test]
async fn detects_drift_and_stop_is_local_only() {
    let root = dir();
    let path = root.path().to_str().unwrap();
    let s = Store::open(root.path()).unwrap();
    let id = start(&s).await;
    let mut v = s.load(&id).unwrap();
    let mut other = peer(START + HOUR);
    other.drift = true;
    assert!(tick(&other, &mut v).await.unwrap());
    assert_eq!(v["status"], "drifted");
    assert!(v.get("private").is_none());
    assert_eq!(notice(&v)["changed"], Value::Null);
    drop(s);
    let mut src = Source::default();
    let rows = src.call(&["rules", "observe", "list", path]).await.unwrap();
    assert_eq!(rows["jobs"][0]["job"], id);
    let stopped = run(&mut src, &["stop", path, &id]).await.unwrap();
    assert_eq!(stopped["status"], "stopped");
    assert!(run(&mut src, &["result", path, "../foo"]).await.is_err());
    assert!(
        run(&mut src, &["tick", path, &id, "--execute"])
            .await
            .is_err()
    );
    assert!(src.0.is_none());
    let file = root.path().join(format!("observation-{id}.json"));
    let contents = fs::read_to_string(&file).unwrap();
    assert!(!contents.contains("never_echo"));
    fs::write(&file, contents.replace("stopped", "running")).unwrap();
    assert!(Store::open(root.path()).unwrap().load(&id).is_err());
}
#[test]
fn rejects_unsafe_batches_and_unknown_durations() {
    let dir = dir();
    let spec = dir.path().join("pairs.json");
    fs::write(&spec, r#"{"pairs":[{"id":"a","candidate":"../x.json"}]}"#).unwrap();
    assert!(candidates("--batch", spec.to_str().unwrap()).is_err());
    fs::write(dir.path().join("x.json"), rule("a", true).to_string()).unwrap();
    fs::write(&spec, r#"{"pairs":[{"id":"a","candidate":"x.json"}]}"#).unwrap();
    assert_eq!(
        candidates("--batch", spec.to_str().unwrap()).unwrap().len(),
        1
    );
    for (s, h) in [("1h", 1), ("1d", 24), ("7d", 168), ("30d", 720)] {
        assert_eq!(duration(s).unwrap(), h * HOUR)
    }
    assert!(duration("forever").is_err());
}

struct Paged;
impl Tools for Paged {
    fn call<'a>(&'a self, name: &'a str, args: Value) -> Operation<'a, Value> {
        Box::pin(async move {
            assert_eq!(name, "mijia_status");
            assert_eq!(args["section"], "journal");
            let mut rows = vec![];
            let mut cursor = Value::Null;
            let mut to = START + HOUR;
            let sample =
                |t, level| json!({"observedAt":t,"did":"sensor","siid":2,"piid":1,"value":level});
            if let Some(token) = args["cursor"].as_str() {
                if args["property"] == "samples" {
                    if token.ends_with(".55") {
                        rows.push(sample(START + 1, false));
                    } else {
                        rows = vec![sample(START + 1000, true); 500];
                        cursor = json!(format!("{to}.{}.55", START + 1000));
                    }
                } else {
                    rows.push(json!({"kind":"gap","at":START+2000,"source":"logs"}));
                }
            } else {
                to += 60_000
            }
            let from = to - args["minutes"].as_u64().unwrap() * 60_000;
            Ok(
                json!({"local":{"hubKey":"a".repeat(64),"from":from,"to":to,"items":rows,"retentionLimited":false,"cursor":cursor}}),
            )
        })
    }
}
#[tokio::test]
async fn journal_pagination_preserves_identical_rows_and_filters_log_gaps() {
    let mut rule = rule("demo", true);
    rule["nodes"][0]["props"] = json!({"did":"sensor","siid":2,"piid":1,"operator":"=","v1":true});
    let mut record = json!({"from":START,"readings":[],"events":[],"gapDetails":[]});
    let inputs = Interests::collect(&rule, &rule).unwrap();
    window::extend(&Paged, &"a".repeat(64), &inputs, START + HOUR, &mut record)
        .await
        .unwrap();
    let r = trials::replay(&rule, Some(&rule), &record, &json!({})).unwrap();
    assert_eq!(r["recording"]["events"], 501);
    assert_eq!(r["recording"]["ignoredGaps"], 1);
    assert_eq!(r["before"]["actionCount"], 1);
    assert_eq!(r["equivalent"], true);
}
