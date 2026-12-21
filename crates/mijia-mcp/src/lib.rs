//! MCP contract, request routing and transport adapters.

mod catalog;
pub mod client;
pub mod http;
mod profiles;
pub mod result;
pub mod stdio;
pub mod tools;

use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, Implementation, ListToolsResult,
        PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig, Tool,
    },
    service::RequestContext,
};
use serde_json::Value;
use std::{borrow::Cow, sync::Arc};

#[derive(Clone)]
pub struct Handler {
    operations: Arc<tools::Operations>,
    tools: Arc<[Tool]>,
    principal: Option<http::access::Principal>,
}

impl Handler {
    pub fn with_operations(operations: Arc<tools::Operations>) -> Result<Self, ErrorData> {
        Ok(Self {
            operations,
            tools: catalog::tools()?,
            principal: None,
        })
    }

    pub fn connected(&self) -> bool {
        self.operations
            .connections()
            .active()
            .is_some_and(|lease| lease.hub.is_connected())
    }
}

impl ServerHandler for Handler {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("mijia-geek", env!("CARGO_PKG_VERSION")))
            .with_protocol_version(ProtocolVersion::V_2025_06_18)
            .with_instructions("本机已装 mijia 时优先使用 mijia-automation 技能与 CLI。MCP 先用 mijia_status 检查连接，复用现有会话。")
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        const VERSIONS: &[ProtocolVersion] =
            &[ProtocolVersion::V_2025_03_26, ProtocolVersion::V_2025_06_18];
        Cow::Borrowed(VERSIONS)
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools.iter().find(|tool| tool.name == name).cloned()
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools.to_vec()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if !self.tools.iter().any(|tool| tool.name == request.name) {
            if let Some(actor) = &self.principal {
                actor.denied(&request.name);
            }
            return Err(ErrorData::invalid_params(
                "Tool unavailable in this profile",
                None,
            ));
        }
        let args = Value::Object(request.arguments.unwrap_or_default());
        if let Some(actor) = &self.principal {
            return Ok(actor
                .call(
                    &self.operations,
                    &request.name,
                    args,
                    context
                        .meta
                        .get(http::access::REASON)
                        .or_else(|| request.meta.as_ref()?.get(http::access::REASON)),
                )
                .await
                .into());
        }
        Ok(self.operations.invoke(&request.name, args).await.into())
    }
}
