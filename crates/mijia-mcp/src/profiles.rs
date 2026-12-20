//! Profiles have separate MCP session managers and share the same gateway.
use crate::Handler;

#[derive(Clone, Copy)]
pub(crate) enum Profile {
    Lite,
    Control,
    Camera,
    Automation,
}
impl Profile {
    pub(crate) const PATHS: [(&'static str, Self); 4] = [
        ("/mcp/lite", Self::Lite),
        ("/mcp/control", Self::Control),
        ("/mcp/automation", Self::Automation),
        ("/mcp/camera", Self::Camera),
    ];
    fn permits(self, name: &str) -> bool {
        let Some(tool) = name.strip_prefix("mijia_") else {
            return false;
        };
        if matches!(
            tool,
            "status"
                | "get_devices"
                | "get_properties"
                | "snapshot"
                | "health_check"
                | "get_graphs"
                | "get_graph"
                | "query_rules"
        ) {
            return true;
        }
        match self {
            Self::Lite => false,
            Self::Control => matches!(tool, "control_capabilities" | "control" | "climate"),
            Self::Camera => matches!(tool, "camera_ptz" | "camera_presets" | "calibrate_camera"),
            Self::Automation => matches!(
                tool,
                "get_device"
                    | "find_device_usage"
                    | "validate_graph_capabilities"
                    | "patch_graph"
                    | "put_graph_text"
                    | "get_log"
                    | "create_graph"
                    | "graph_draft_begin"
                    | "graph_draft_append"
                    | "graph_draft_edit"
                    | "graph_draft_status"
                    | "graph_draft_commit"
                    | "graph_draft_discard"
                    | "update_graph"
                    | "delete_graph"
                    | "toggle_graph"
                    | "validate_graph"
                    | "check_layout"
                    | "get_variables"
                    | "set_variable"
                    | "create_variable"
                    | "delete_variable"
                    | "get_variable_value"
                    | "get_variable_config"
                    | "get_rooms"
                    | "trace"
                    | "compare_snapshot"
                    | "get_history"
            ),
        }
    }
}
impl Handler {
    pub(crate) fn scoped(&self, profile: Profile) -> Self {
        Self {
            operations: self.operations.clone(),
            principal: self.principal.clone(),
            tools: self
                .tools
                .iter()
                .filter(|tool| profile.permits(&tool.name))
                .cloned()
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog;
    #[test]
    fn profiles_are_closed_and_lite_remains_read_only() {
        for (path, profile) in Profile::PATHS {
            let tools = catalog::tools().unwrap();
            let enabled = tools
                .iter()
                .filter(|t| profile.permits(&t.name))
                .collect::<Vec<_>>();
            for forbidden in [
                "mijia_disconnect",
                "mijia_auth",
                "mijia_call_api",
                "mijia_unknown",
            ] {
                assert!(!profile.permits(forbidden));
            }
            assert_eq!(profile.permits("mijia_control"), path == "/mcp/control");
            assert_eq!(
                profile.permits("mijia_patch_graph"),
                path == "/mcp/automation"
            );
            assert_eq!(profile.permits("mijia_camera_ptz"), path == "/mcp/camera");
            if path == "/mcp/lite" {
                assert_eq!(enabled.len(), 8);
                for t in enabled {
                    assert!(!catalog::contract(&t.name).unwrap().write);
                }
            }
        }
    }
}
