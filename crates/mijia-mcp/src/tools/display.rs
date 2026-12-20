use crate::result;
use serde_json::Value;

fn value(v: &Value) -> String {
    v.as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| v.to_string())
}

fn enabled(graph: &Value) -> &'static str {
    if graph["enable"] == true {
        "[启用]"
    } else {
        "[禁用]"
    }
}

// Keep room for the device list and capability descriptions. Never echo
// provider errors, arbitrary string values or the entire telemetry envelope.
const READINGS_LIMIT: usize = result::DISPLAY_LIMIT / 4;

fn readings(report: &Value) -> String {
    let summary = &report["summary"];
    let mut lines = vec![format!(
        "### 属性读数{} | 有效 {} | 过期 {} | 失败 {} | 低电量 {}",
        if report["complete"] == true {
            ""
        } else {
            "（不完整）"
        },
        summary["fresh"],
        summary["stale"],
        summary["failed"],
        report["diagnostics"]["summary"]["lowBatteryCount"]
    )];
    for device in report["devices"].as_array().into_iter().flatten() {
        let did = device["did"].as_str().unwrap_or_default();
        if device.get("error").is_some() {
            lines.push(format!("- {did} [无法读取]"));
            continue;
        }
        for prop in device["properties"].as_array().into_iter().flatten() {
            if prop.get("error").is_some() {
                lines.push(format!("- {did} | 属性 [无法读取]"));
                continue;
            }
            let name = prop["name"].as_str().unwrap_or("未命名属性");
            let source = match prop["source"].as_str() {
                Some("hub") => "中枢",
                Some("hub_event") => "中枢推送",
                Some("ha_cache") => "HA 缓存",
                _ => "来源未知",
            };
            let reading = match &prop["value"] {
                Value::Bool(v) => v.to_string(),
                Value::Number(v) => match prop["unit"].as_str() {
                    Some("percentage" | "percent" | "%") => format!("{v}%"),
                    Some(unit) if !unit.is_empty() => format!("{v} {unit}"),
                    _ => v.to_string(),
                },
                Value::String(_) => "[文本已省略]".into(),
                _ => "[无读数]".into(),
            };
            lines.push(format!(
                "- {did} | {name} ({}/{}) = {reading} | {source}{}{}",
                prop["siid"],
                prop["piid"],
                if prop["cached"] == true {
                    " [缓存]"
                } else {
                    ""
                },
                if prop["stale"] == true {
                    " [已过期]"
                } else {
                    ""
                }
            ));
        }
    }
    result::cap(&lines.join("\n"), READINGS_LIMIT, "请缩小读数范围")
}

pub(super) fn markdown(name: &str, output: &Value) -> Option<String> {
    let (key, title) = match name {
        "mijia_get_graphs" => (
            "graphs",
            format!("自动化规则列表（{} 条）", output["count"]),
        ),
        "mijia_get_devices" => ("devices", format!("设备列表（{} 台）", output["count"])),
        "mijia_get_device" => ("devices", "设备详情".into()),
        "mijia_find_device_usage" => (
            "devices",
            format!("设备引用扫描（扫描规则 {} 条）", output["scannedGraphs"]),
        ),
        "mijia_get_variables" => (
            "variables",
            format!(
                "变量列表（作用域 {}，{} 个）",
                value(&output["scope"]),
                output["count"]
            ),
        ),
        _ => return None,
    };
    let mut lines = vec![format!("## {title}")];
    if let Some(report) = output.get("readings") {
        lines.push(readings(report));
    }
    for row in output[key].as_array()? {
        let label = row["name"]
            .as_str()
            .or_else(|| row["userData"]["name"].as_str())
            .unwrap_or("未命名");
        match name {
            "mijia_get_graphs" => lines.push(format!(
                "- {label} ({}) {}",
                value(&row["id"]),
                enabled(row)
            )),
            "mijia_get_variables" => lines.push(format!(
                "- {label} ({}) | {} | 值: {}",
                value(&row["id"]),
                value(&row["type"]),
                value(&row["value"])
            )),
            "mijia_find_device_usage" => {
                lines.push(format!(
                    "### {label} ({}) | {} 个节点",
                    value(&row["did"]),
                    row["nodeCount"]
                ));
                for graph in row["graphs"].as_array()? {
                    lines.push(format!(
                        "- {} ({}) {} {}",
                        value(&graph["name"]),
                        value(&graph["graphId"]),
                        enabled(graph),
                        graph["nodes"]
                    ));
                }
            }
            _ => {
                if row["found"] == false {
                    lines.push(format!("- {} [未找到]", value(&row["did"])));
                    continue;
                }
                lines.push(format!(
                    "- {label} ({}) | {} | {} | {}",
                    value(&row["did"]),
                    row["roomName"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("未分组"),
                    row["modelName"]
                        .as_str()
                        .unwrap_or("网关未提供型号或设备类别"),
                    match row["online"].as_bool() {
                        Some(true) => "[在线]",
                        Some(false) => "[离线]",
                        None => "[未提供在线状态]",
                    },
                ));
                let mut labels = vec![];
                if let Some(category) = row["categoryName"].as_str() {
                    labels.push(format!("类别 {category}"));
                }
                if row["favorite"] == true {
                    labels.push("已收藏".to_string());
                }
                for (field, title) in [("aliases", "别名"), ("capabilities", "能力")] {
                    if let Some(list) = row[field].as_array().filter(|a| !a.is_empty()) {
                        labels.push(format!(
                            "{title} {}",
                            list.iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join("、")
                        ));
                    }
                }
                if !labels.is_empty() {
                    lines.push(format!("  - {}", labels.join(" | ")))
                }
                if let Some(reason) = row["specError"].as_str() {
                    lines.push(format!("  - 规格说明：{reason}"));
                }
                for field in [
                    "urn",
                    "properties",
                    "actions",
                    "events",
                    "triggers",
                    "readable",
                ] {
                    if let Some(value) = row.get(field) {
                        lines.push(format!("  - {field}: {value}"));
                    }
                }
            }
        }
    }
    for field in ["unreadableGraphs", "orphans", "missingDids", "unresolved"] {
        if output[field]
            .as_array()
            .is_some_and(|items| !items.is_empty())
        {
            lines.push(format!("[注意] {field}: {}", output[field]));
        }
    }
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::{READINGS_LIMIT, markdown, readings};
    use serde_json::json;

    #[test]
    fn usage_reports_the_enabled_state_of_each_rule() {
        let output = json!({"scannedGraphs":2,"devices":[
            {"did":"lamp","name":"主灯","nodeCount":2,"graphs":[
                {"graphId":"a","name":"回家","enable":true,"nodes":[{"nodeId":"x"}]},
                {"graphId":"b","name":"离家","enable":false,"nodes":[{"nodeId":"y"}]}
            ]}
        ]});
        let text = markdown("mijia_find_device_usage", &output).unwrap();
        assert!(text.contains("回家 (a) [启用]"));
        assert!(text.contains("离家 (b) [禁用]"));
    }

    #[test]
    fn device_markdown_only_displays_selected_readings_and_marks_stale_values() {
        let mut output = json!({"count":1,"devices":[{"did":"lamp","name":"主灯"}]});
        assert!(
            !markdown("mijia_get_devices", &output)
                .unwrap()
                .contains("属性读数")
        );
        output["readings"] = json!({
            "complete":false, "summary":{"fresh":2,"stale":1,"failed":1},
            "diagnostics":{"summary":{"lowBatteryCount":0},"details":"hidden"},
            "devices":[{"did":"lamp","properties":[
                {"name":"on","siid":2,"piid":1,"source":"hub","value":false},
                {"name":"brightness","siid":2,"piid":2,"source":"ha_cache","value":34,"stale":true,"cached":true,"unit":"percentage"},
                {"name":"text","siid":2,"piid":3,"source":"hub_event","value":"hidden"},
                {"error":"hidden","value":9876}
            ]}]
        });
        for name in ["mijia_get_devices", "mijia_get_device"] {
            let text = markdown(name, &output).unwrap();
            assert!(text.contains("属性读数（不完整） | 有效 2 | 过期 1 | 失败 1"));
            assert!(text.contains("on (2/1) = false | 中枢"));
            assert!(text.contains("brightness (2/2) = 34% | HA 缓存 [缓存] [已过期]"));
            assert!(text.contains("[文本已省略] | 中枢推送"));
            assert!(text.contains("[无法读取]"));
            assert!(!text.contains("hidden") && !text.contains("9876"));
        }
        let repeated = vec![output["readings"]["devices"][0].clone(); 100];
        output["readings"]["devices"] = json!(repeated);
        let section = readings(&output["readings"]);
        assert!(section.len() <= READINGS_LIMIT && section.contains("请缩小读数范围"));
        assert!(
            markdown("mijia_get_device", &output)
                .unwrap()
                .contains("主灯 (lamp)")
        );
    }

    #[test]
    fn missing_labels_or_specs_do_not_imply_offline_or_missing_devices() {
        let output = json!({"devices":[
            {"did":"a","found":true,"specError":"规格库中找不到该设备 URN"},
            {"did":"b","found":true,"modelName":"型号 example.test","online":false},
            {"did":"c","found":false}
        ]});
        let text = markdown("mijia_get_device", &output).unwrap();
        assert!(text.contains("网关未提供型号或设备类别 | [未提供在线状态]"));
        assert!(text.contains("规格说明：规格库中找不到该设备 URN"));
        assert!(text.contains("型号 example.test | [离线]"));
        assert!(text.contains("c [未找到]"));
    }
}
