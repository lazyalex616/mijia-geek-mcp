use super::{Value, diagram::plain};
use mijia_rules::simulation;
use std::collections::BTreeSet;

pub(super) struct Marks<'a> {
    pub cards: BTreeSet<&'a str>,
    pub wires: BTreeSet<(&'a str, &'a str, &'a str)>,
    pub dropped: usize,
}
/// Accept a trace only for the exact rule and logic version, even when
/// several rules share a content hash or reuse the same card IDs.
pub(super) fn trace<'a>(g: &Value, trace: &'a Value) -> Marks<'a> {
    let mut marks = Marks {
        cards: BTreeSet::new(),
        wires: BTreeSet::new(),
        dropped: 0,
    };
    let hash = simulation::revision(g);
    let id = g["id"].as_str();
    let data = trace.get("after").unwrap_or(trace);
    let parent = data["rule"].as_str().or_else(|| data["id"].as_str());
    for row in [
        &data["timeline"],
        &data["history"]["events"],
        &data["events"],
    ]
    .into_iter()
    .flat_map(|v| v.as_array().into_iter().flatten())
    {
        let rule = row["rule"].as_str().or(parent);
        let revision = row.get("hash").unwrap_or(&data["hash"]);
        if id != rule || hash.is_null() || *revision != hash {
            marks.dropped += 1;
            continue;
        }
        for k in ["node", "nodeId", "fromNode", "toNode"] {
            if let Some(n) = row[k].as_str() {
                marks.cards.insert(n);
            }
        }
        if let (Some(a), Some(p), Some(b)) = (
            row["fromNode"].as_str(),
            row["fromPort"].as_str(),
            row["toNode"].as_str(),
        ) {
            marks.wires.insert((a, p, b));
        }
    }
    marks
}

pub(super) fn name(kind: &str) -> &str {
    match kind {
        "deviceInput" => "设备触发",
        "deviceOutput" => "设备控制",
        "deviceGet" => "设备条件",
        "deviceInputSetVar" => "事件赋值",
        "deviceGetSetVar" => "读取设备并赋值",
        "nop" => "备注",
        "onLoad" => "加载时",
        "varChange" => "变量变化",
        "varGet" => "变量判断",
        "varSetNumber" => "数值赋值",
        "varSetString" => "文本赋值",
        "loop" => "重复",
        "eventSequence" => "事件顺序",
        "signalOr" => "信号合并",
        "register" => "状态记忆",
        "counter" => "计数器",
        "modeSwitch" => "模式轮换",
        "statusLast" => "状态持续",
        "delay" => "等待",
        "onlyNTimes" => "次数限制",
        "condition" => "条件分支",
        "logicAnd" => "全部满足",
        "logicOr" => "任一满足",
        "logicNot" => "取反",
        "alarmClock" => "定时",
        "timeRange" => "时间段",
        "trigger" => "触发",
        "read" => "读取",
        "write" => "操作",
        "device" => "设备",
        "global" => "全局变量",
        "met" => "满足",
        "unmet" => "未满足",
        "output" => "输出",
        "output2" => "分支二",
        _ => kind,
    }
}
fn time(p: &Value) -> String {
    let (m, s) = (
        p["minute"].as_u64().unwrap_or(0),
        p["second"].as_u64().unwrap_or(0),
    );
    p["hour"]
        .as_u64()
        .map(|h| {
            if s == 0 {
                format!("{h:02}:{m:02}")
            } else {
                format!("{h:02}:{m:02}:{s:02}")
            }
        })
        .unwrap_or_else(|| "?".into())
}
fn ms(n: u64) -> String {
    if n.is_multiple_of(60_000) {
        format!("{} 分钟", n / 60_000)
    } else if n.is_multiple_of(1000) {
        format!("{} 秒", n / 1000)
    } else {
        format!("{n} 毫秒")
    }
}
pub(super) fn details(kind: &str, p: &Value) -> String {
    match kind {
        "timeRange" => return format!("{} 至 {}", time(&p["start"]), time(&p["end"])),
        "alarmClock" => {
            return match p["type"].as_str() {
                Some("sunrise" | "sunset") => format!(
                    "{} {:+} 分钟",
                    if p["isSunset"] == false || p["type"] == "sunrise" {
                        "日出"
                    } else {
                        "日落"
                    },
                    p["offset"].as_i64().unwrap_or_default()
                ),
                _ => time(p),
            };
        }
        _ => {}
    }
    let mut parts = vec![];
    for key in ["timeout", "interval"] {
        if let Some(v) = p[key].as_u64() {
            parts.push(ms(v));
        }
    }
    if let Some(n) = p["n"].as_u64() {
        parts.push(format!("上限 {n} 次"));
    }
    if p["siid"].is_number() {
        for (k, kind) in [("piid", "属性"), ("eiid", "事件"), ("aiid", "动作")] {
            if p[k].is_number() {
                parts.push(format!("{kind} {}/{}", plain(&p["siid"]), plain(&p[k])))
            }
        }
    }
    if p["id"].is_string() {
        parts.push(format!("{}/{}", plain(&p["scope"]), plain(&p["id"])))
    }
    let comparison = ["operator", "v1", "v2"]
        .iter()
        .map(|k| plain(&p[*k]))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if !comparison.is_empty() {
        parts.push(comparison)
    }
    if !p["value"].is_null() {
        parts.push(format!("值 {}", plain(&p["value"])))
    }
    if p["did"].is_string() {
        parts.push(plain(&p["did"]))
    }
    parts.join(" · ")
}

#[test]
fn rule_and_revision_must_both_match() {
    use serde_json::json;
    let g = json!({"id":"desk","nodes":[{"type":"onLoad","id":"a"}]});
    let version = simulation::revision(&g);
    let t = json!({"events":[
        {"rule":"kitchen","hash":version,"fromNode":"a","fromPort":"output","toNode":"b"},
        {"rule":"desk","hash":"old","nodeId":"a"},
        {"rule":"desk","hash":version,"nodeId":"c"}
    ]});
    let found = trace(&g, &t);
    assert_eq!(found.dropped, 2);
    assert!(found.cards.contains("c") && !found.cards.contains("a"));
    assert!(found.wires.is_empty());
    let history = json!({"id":"desk","hash":version,"history":{"events":[{"fromNode":"a","fromPort":"output","toNode":"b"}]}});
    let found = trace(&g, &history);
    assert_eq!(found.wires.len(), 1);
    assert_eq!(details("delay", &json!({"timeout":300000})), "5 分钟");
    assert_eq!(
        details(
            "timeRange",
            &json!({"start":{"hour":22,"minute":0},"end":{"hour":7,"minute":30}})
        ),
        "22:00 至 07:30"
    );
}
