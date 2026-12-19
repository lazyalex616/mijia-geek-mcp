//! Property planning must never perform an action or turn missing data into a value.
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use mijia_service::{Error, inventory::Inventory, ports::*, selection::select};
use serde_json::{Value, json};

const LIGHT: &str = "urn:miot-spec-v2:device:light:01:fixture";
const OTHER: &str = "urn:miot-spec-v2:device:light:02:fixture";
#[derive(Default)]
struct Peer {
    calls: Mutex<Vec<ReadMethod>>,
    models: Mutex<Vec<String>>,
}

impl Peer {
    fn inventory(self: &Arc<Self>) -> Inventory {
        Inventory::new(
            Lease {
                generation: 1,
                hub: self.clone(),
            },
            self.clone(),
            self.clone(),
        )
    }
}
impl Clock for Peer {
    fn millis(&self) -> u64 {
        100
    }
}

impl HubReader for Peer {
    fn read(&self, method: ReadMethod, params: Value, _: Duration) -> Operation<'_, Value> {
        self.calls.lock().unwrap().push(method);
        Box::pin(async move {
            match method {
                ReadMethod::GetDevList => Ok(json!({"devList":{
                    "a":{"name":"主灯","roomName":"客厅","urn":LIGHT,"online":true},
                    "b":{"name":"主灯","roomName":"餐厅","urn":LIGHT,"online":false},
                    "c":{"name":"未识别","urn":OTHER},
                    "d":{"name":"expired","model":"without-model"}
                }})),
                ReadMethod::GetGraphList => Ok(json!([
                    {"id":"demo","enable":true,"userData":{"name":"示例"}},
                    {"id":"stale","enable":false,"userData":{"name":"过期"}},
                    {"id":"empty","enable":true,"userData":{"name":"无设备"}},
                    {"id":"backup","enable":false,"userData":{"name":"旧版_BAK"}}
                ])),
                ReadMethod::GetGraph => {
                    let nodes = match params["id"].as_str().unwrap() {
                        "demo" => json!([
                            {"id":"first","type":"deviceGet","props":{"did":"a","siid":2,"piid":1}},
                            {"id":"again","type":"deviceOutput","props":{"did":"a","siid":2,"piid":1}},
                            {"id":"event","type":"deviceInput","props":{"did":"b","siid":3,"eiid":1,"piid":1}},
                            {"id":"action","type":"deviceOutput","props":{"did":"b","siid":2,"aiid":1,"piid":1}},
                            {"id":"extension","type":"vendor","props":{"did":"c","siid":2,"piid":1}}
                        ]),
                        "stale" => json!([
                            {"id":"missing","type":"deviceGet","props":{"did":"expired","siid":2,"piid":1}},
                            {"id":"newer","type":"deviceGet","cfg":{"urn":OTHER},"props":{"did":"a","siid":2,"piid":1}}
                        ]),
                        "empty" => json!([{"id":"load","type":"onLoad","props":{}}]),
                        _ => panic!("unexpected graph read"),
                    };
                    Ok(json!({"id":params["id"],"nodes":nodes}))
                }
                _ => panic!("unexpected read"),
            }
        })
    }
}
impl Hub for Peer {
    fn is_connected(&self) -> bool {
        true
    }
    fn close(&self) -> Operation<'_, ()> {
        Box::pin(async { Ok(()) })
    }
    fn write(&self, _: WriteMethod, _: Value, _: Duration) -> Operation<'_, Value> {
        panic!("attempted write")
    }
}
impl Models for Peer {
    fn definition(&self, urn: String) -> Operation<'_, Arc<Value>> {
        self.models.lock().unwrap().push(urn.clone());
        Box::pin(async move {
            if urn == OTHER {
                return Err(Error::Timeout("model"));
            }
            assert_eq!(urn, LIGHT);
            Ok(Arc::new(json!({"services":[
                {"iid":2,"type":"urn:miot-spec-v2:service:light:1","properties":[
                    {"iid":1,"type":"urn:miot-spec-v2:property:on:1","access":["read","write"],"format":"bool"},
                    {"iid":2,"type":"urn:miot-spec-v2:property:brightness:2","access":["read"],"format":"uint8","unit":"percentage","value-range":[1,100,1]},
                    {"iid":3,"description":"Write-only","access":["write"],"format":"bool"},
                    {"iid":4,"description":"Notify-only","access":["notify"],"format":"float"},
                    {"iid":5,"description":"Vendor","access":["read"],"format":"opaque"},
                    {"iid":6,"type":"urn:miot-spec-v2:property:mode:6","access":["read"],"format":"uint8","value-list":[{"value":42,"description":"Auto"}]}
                ]},
                {"iid":3,"type":"urn:miot-spec-v2:service:indicator-light:1","properties":[
                    {"iid":1,"type":"urn:miot-spec-v2:property:on:1","access":["read"],"format":"bool"}
                ]}
            ]})))
        })
    }
}
fn prefs() -> Value {
    json!({"devices":{"a":{"aliases":["床头灯"],"favorite":true},"expired":{"aliases":["不重绑"]}},
    "groups":{"坏灯组":{"dids":["b","expired"]},"卧室":{"filter":{"category":"照明","online":true,"capability":"read:亮度"}}}})
}

#[tokio::test]
async fn queries_keep_order_isolate_errors_and_reuse_models() {
    let peer = Arc::new(Peer::default());
    let result=select(&peer.inventory(),&prefs(),&json!({
        "refresh":true,"properties":["2/1"],"devices":[
            {"device":"餐厅/主灯"},
            {"device":"主灯"},
            {"device":"床头灯","properties":["亮度","开关","light/开关","2/3","2/5","2/4","unknown","2/6","亮度"]},
            {"device":"c"},{"device":"c"},{"device":"404"},{"device":"不重绑"},{"device":"d"},{"device":"a"}
        ]
    })).await.unwrap();
    let rows = &result["devices"];
    assert_eq!(result["complete"], false);
    assert_eq!(rows.as_array().unwrap().len(), 9);
    assert_eq!(rows[0]["did"], "b");
    assert_eq!(rows[0]["online"], false);
    assert_eq!(rows[0]["properties"][0]["name"], "on");
    assert!(rows[1]["error"].as_str().unwrap().contains("客厅/主灯"));
    assert_eq!(rows[2]["did"], "a");
    let ps = &rows[2]["properties"];
    assert_eq!(ps[0]["unit"], "percentage");
    assert_eq!(ps[0]["range"], json!({"min":1,"max":100,"step":1}));
    assert_eq!(ps[0]["did"], "a");
    assert_eq!(ps[0]["name"], "brightness");
    assert_eq!(ps[1]["error"], "ambiguous_property");
    assert_eq!(ps[1]["candidates"], json!(["2/1", "3/1"]));
    assert_eq!(ps[2]["siid"], 2);
    assert_eq!(ps[2]["serviceName"], "light");
    for (index, err) in [
        (3, "not_readable"),
        (4, "unsupported_format"),
        (5, "not_readable"),
        (6, "unknown_property"),
    ] {
        assert_eq!(ps[index]["error"], err);
    }
    assert_eq!(ps[7]["list"][0]["value"], 42);
    assert_eq!(ps[8], ps[0]);
    for i in [3, 4, 5, 6, 7] {
        assert!(rows[i]["error"].is_string());
        let failure = &rows[i]["properties"][0];
        assert_eq!(failure["name"], "2/1");
        assert!(failure["error"].is_string());
        assert!(failure.get("siid").is_none());
    }
    assert_eq!(rows[8]["did"], "a");
    assert_eq!(peer.models.lock().unwrap().len(), 2);
    assert_eq!(*peer.calls.lock().unwrap(), [ReadMethod::GetDevList]);
}

#[tokio::test]
async fn filters_intersect_and_do_not_report_unknown_as_offline() {
    let peer = Arc::new(Peer::default());
    let inv = peer.inventory();
    for filter in [
        json!({"group":"favorites","properties":["亮度"]}),
        json!({"room":"客厅","device":"主灯","properties":["2/2"]}),
        json!({"room":"客厅","category":"light","query":"床头","properties":["2/2"]}),
        json!({"group":"卧室","query":"主灯","properties":["亮度"]}),
    ] {
        let result = select(&inv, &prefs(), &filter).await.unwrap();
        assert_eq!(result["complete"], true);
        assert_eq!(result["devices"].as_array().unwrap().len(), 1);
        assert_eq!(result["devices"][0]["did"], "a");
    }
    let offline = select(&inv, &prefs(), &json!({"online":false}))
        .await
        .unwrap();
    assert_eq!(offline["devices"].as_array().unwrap().len(), 1);
    assert_eq!(offline["devices"][0]["did"], "b");
    assert_eq!(*peer.models.lock().unwrap(), [LIGHT]);
    let stale = select(
        &inv,
        &prefs(),
        &json!({"group":"坏灯组","properties":["2/1"]}),
    )
    .await
    .unwrap();
    assert_eq!(stale["complete"], false);
    assert_eq!(stale["warnings"].as_array().unwrap().len(), 1);
    assert_eq!(stale["devices"][0]["did"], "b");
    let outside = select(&inv, &prefs(), &json!({"device":"b","group":"收藏"}))
        .await
        .unwrap();
    assert_eq!(outside["devices"][0]["error"], "outside_selection");
}

#[tokio::test]
async fn graph_snapshot_restricts_addresses_and_preserves_both_versions() {
    let peer = Arc::new(Peer::default());
    let inv = peer.inventory();
    let result = select(&inv, &prefs(), &json!({"id":"demo"})).await.unwrap();
    let devices = &result["devices"];
    assert_eq!(result["graph"]["id"], "demo");
    assert_eq!(result["graphHash"].as_str().unwrap().len(), 16);
    assert_eq!(result["layoutHash"].as_str().unwrap().len(), 16);
    assert_eq!(devices.as_array().unwrap().len(), 2);
    assert_eq!(devices[0]["properties"].as_array().unwrap().len(), 1);
    assert_eq!(devices[0]["properties"][0]["piid"], 1);
    assert_eq!(devices[1]["properties"], json!([]));
    assert_eq!(result["complete"], true);
    let extra = select(
        &inv,
        &prefs(),
        &json!({"id":"demo","device":"a","properties":["2/2"]}),
    )
    .await
    .unwrap();
    assert_eq!(
        extra["devices"][0]["properties"][0]["error"],
        "not_referenced_by_rule"
    );
    let stale = select(&inv, &prefs(), &json!({"id":"stale"}))
        .await
        .unwrap();
    assert_eq!(stale["devices"][0]["error"], "rule_urn_mismatch");
    assert_eq!(stale["devices"][1]["did"], "expired");
    assert_eq!(stale["devices"][1]["error"], "unknown_device");
    let empty = select(&inv, &prefs(), &json!({"id":"empty"}))
        .await
        .unwrap();
    assert_eq!(empty["devices"], json!([]));
    assert_eq!(*peer.models.lock().unwrap(), [LIGHT]);
}

#[tokio::test]
async fn whole_inventory_excludes_write_only_and_event_only_properties() {
    let peer = Arc::new(Peer::default());
    let inv = peer.inventory();
    let scope = select(&inv, &prefs(), &json!({})).await.unwrap();
    assert_eq!(scope["devices"].as_array().unwrap().len(), 4);
    let properties = scope["devices"][0]["properties"].as_array().unwrap();
    assert!(
        properties
            .iter()
            .all(|p| p.get("value").is_none() && ![json!(3), json!(4)].contains(&p["piid"]))
    );
    assert_eq!(properties.len(), 5);
    assert_eq!(*peer.calls.lock().unwrap(), [ReadMethod::GetDevList]);
}

#[tokio::test]
async fn rejects_invalid_queries_before_expanding_empty_lists() {
    let peer = Arc::new(Peer::default());
    let inv = peer.inventory();
    for args in [
        json!({"properties":[]}),
        json!({"devices":[]}),
        json!({"device":"a","devices":[{"device":"b"}]}),
        json!({"properties":[""]}),
        json!({"room":" "}),
        json!({"capability":"bad:开关"}),
        json!({"group":"missing"}),
    ] {
        assert!(select(&inv, &prefs(), &args).await.is_err());
    }
    assert!(peer.models.lock().unwrap().is_empty());
}

#[tokio::test]
async fn category_mismatch_does_not_fetch_unrelated_specs() {
    let peer = Arc::new(Peer::default());
    let inv = peer.inventory();
    let result = select(&inv, &prefs(), &json!({"category":"影音","online":true}))
        .await
        .unwrap();
    assert_eq!(result["devices"], json!([]));
    assert!(peer.models.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cap_expanded_requests_and_never_truncate_a_batch_silently() {
    let peer = Arc::new(Peer::default());
    let inv = peer.inventory();
    let requests = vec![json!({"device":"a"}); 17];
    let result = select(
        &inv,
        &prefs(),
        &json!({"devices":requests,"properties":vec!["2/1";128]}),
    )
    .await;
    assert!(matches!(result, Err(Error::Invalid(_))));
    assert_eq!(peer.models.lock().unwrap().len(), 1);
}
