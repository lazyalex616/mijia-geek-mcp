use serde_json::Value;

fn value(v: &Value) -> String {
    v.as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| v.to_string())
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
    for row in output[key].as_array()? {
        let label = row["name"]
            .as_str()
            .or_else(|| row["userData"]["name"].as_str())
            .unwrap_or("未命名");
        match name {
            "mijia_get_graphs" => lines.push(format!(
                "- {label} ({}) {}",
                value(&row["id"]),
                if row["enable"] == true {
                    "[启用]"
                } else {
                    "[禁用]"
                }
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
                        "- {} ({}) {}",
                        value(&graph["name"]),
                        value(&graph["graphId"]),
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
                    row["roomName"].as_str().unwrap_or("未分组"),
                    row["modelName"].as_str().unwrap_or("未知"),
                    if row["online"] == true {
                        "[在线]"
                    } else {
                        "[离线]"
                    }
                ));
                for field in [
                    "urn",
                    "specError",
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
    for field in ["unreadableGraphs", "orphans"] {
        if output[field]
            .as_array()
            .is_some_and(|items| !items.is_empty())
        {
            lines.push(format!("[注意] {field}: {}", output[field]));
        }
    }
    Some(lines.join("\n"))
}
