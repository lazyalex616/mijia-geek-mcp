use mijia_rules::{
    GraphId,
    validation::{self, Variables},
};
use mijia_service::{Error, Result, inventory::READ_TIMEOUT, ports::ReadMethod, query};
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};

use super::{Connected, Operations, array, decode, string};

impl Operations {
    pub(super) async fn read(&self, name: &str, args: &Value) -> Result<Value> {
        if matches!(
            name,
            "mijia_validate_graph" | "mijia_validate_graph_capabilities"
        ) {
            if args.get("graph").is_some() == args.get("id").is_some() || args["id"] == "" {
                return Err(Error::Invalid("必须提供 id 或 graph 之一"));
            }
            if let Some(graph) = args.get("graph") {
                let nodes = graph["nodes"]
                    .as_array()
                    .ok_or(Error::Invalid("graph.nodes 必须是数组"))?;
                if name == "mijia_validate_graph" {
                    return Ok(validation::report(&validation::structure(nodes)));
                }
            }
        }
        let active = self.connected()?;
        let inventory = &active.inventory;
        let hub = inventory.lease().hub.as_ref();
        let scope = args["scope"].as_str().unwrap_or("global");
        match name {
            "mijia_get_graphs" => query::list(hub).await,
            "mijia_get_graph" | "mijia_check_layout" => {
                let id = string(args, "id")?.parse::<GraphId>()?;
                let graph = query::graph(hub, &id).await?;
                if name == "mijia_check_layout" {
                    return query::layout(graph, args.clone()).await;
                }
                let text = (args["format"] == "text"
                    || args["focus"].as_array().is_some_and(|ids| !ids.is_empty()))
                    && (args.get("ifNoneMatch").is_none()
                        || args["ifNoneMatch"] != graph.revisions()?.hash.as_str());
                let ctx = active
                    .context(&id, "", if text { graph.nodes() } else { &[] })
                    .await?;
                query::inspect(graph, args.clone(), ctx).await
            }
            "mijia_query_rules" => query::search(inventory, args).await,
            "mijia_get_devices" => query::devices(inventory).await,
            "mijia_get_device" => {
                let ids = query::strings(&args["dids"])?;
                let services: Vec<u64> = decode(Value::Array(array(args, "siids")), "siids")?;
                Ok(query::device_detail(
                    inventory.detail(&ids).await?,
                    &services,
                    args["detail"] == "full",
                ))
            }
            "mijia_find_device_usage" => {
                query::usage(
                    inventory,
                    &query::strings(&args["dids"])?,
                    args["query"].as_str().unwrap_or_default(),
                )
                .await
            }
            "mijia_get_log" => {
                let log = hub
                    .read(
                        ReadMethod::GetLog,
                        json!({"num":0}),
                        Duration::from_secs(15),
                    )
                    .await?;
                query::logs(
                    log.as_str().ok_or(Error::Protocol("gateway log"))?,
                    args,
                    self.clock.millis(),
                )
            }
            "mijia_get_variables" => {
                let values = query::variable_list(hub, scope).await?;
                Ok(json!({"count":values.len(),"variables":values,"scope":scope}))
            }
            "mijia_get_variable_config" | "mijia_get_variable_value" => {
                let id = string(args, "id")?;
                let config = name == "mijia_get_variable_config";
                let data = hub
                    .read(
                        if config {
                            ReadMethod::GetVarConfig
                        } else {
                            ReadMethod::GetVarValue
                        },
                        json!({"scope":scope,"id":id}),
                        READ_TIMEOUT,
                    )
                    .await?;
                Ok(if config {
                    json!({"id":id,"scope":scope,"config":data})
                } else {
                    json!({"id":id,"scope":scope,"value":data["value"]})
                })
            }
            "mijia_call_api" => {
                query::diagnostic(
                    hub,
                    string(args, "method")?,
                    args["params"].clone(),
                    args["timeout"].as_u64().ok_or(Error::Invalid("timeout"))?,
                )
                .await
            }
            "mijia_validate_graph" | "mijia_validate_graph_capabilities" => {
                let nodes = if let Some(nodes) = args["graph"]["nodes"].as_array() {
                    nodes.clone()
                } else {
                    query::graph(hub, &string(args, "id")?.parse()?)
                        .await?
                        .nodes()
                        .to_vec()
                };
                if name == "mijia_validate_graph" {
                    Ok(validation::report(&validation::structure(&nodes)))
                } else {
                    active.capabilities(&nodes, args).await
                }
            }
            _ => Err(Error::Invalid("unsupported read")),
        }
    }
}

impl Connected {
    async fn capabilities(&self, nodes: &[Value], args: &Value) -> Result<Value> {
        let mut seen = HashSet::new();
        let ids = nodes
            .iter()
            .filter_map(|n| n["props"]["did"].as_str())
            .filter(|id| seen.insert(*id))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let mut devices = serde_json::Map::new();
        let mut urns = HashSet::new();
        let mut inspected = 0;
        if !ids.is_empty() {
            for (id, record) in ids.iter().zip(self.inventory.detail(&ids).await?) {
                if record["found"] == true && record.get("specError").is_none() {
                    inspected += 1;
                    urns.insert(record["urn"].to_string());
                }
                devices.insert(id.clone(), record);
            }
        }
        let mut variables = Variables::new();
        for declaration in array(args, "variables") {
            variables.entry("rule".to_owned()).or_default().insert(
                string(&declaration, "id")?.into(),
                string(&declaration, "type")?.into(),
            );
        }
        variables.entry("rule".into()).or_default();
        for scope in validation::references(nodes)
            .into_iter()
            .map(|r| r.scope)
            .collect::<HashSet<_>>()
        {
            if scope == "rule" {
                continue;
            }
            if let Ok(rows) = query::variable_list(self.inventory.lease().hub.as_ref(), scope).await
            {
                let table = variables.entry(scope.to_string()).or_default();
                for row in rows {
                    table.insert(string(&row, "id")?.into(), string(&row, "type")?.into());
                }
            }
        }
        let mut issues = validation::capabilities(nodes, &devices);
        issues.extend(validation::variable_issues(nodes, &variables));
        let mut result = validation::report(&issues);
        result["inspectedDeviceCount"] = json!(inspected);
        result["inspectedUrnCount"] = json!(urns.len());
        Ok(result)
    }
}
