use mijia_gateway::{miot::Miot, session::Sessions, transport::WebSocketConnector};
use mijia_mcp::{Handler, http, stdio, tools::Operations};
use mijia_service::{
    Error,
    ports::{Connector, Hub, LoginCode, Operation, RandomIds, WallClock},
};
use mijia_state::{FileState, paths::state_directory};
use std::sync::Arc;

use crate::config::Command;

struct Offline;
impl Connector for Offline {
    fn connect(&self, _: String, _: LoginCode) -> Operation<'_, Arc<dyn Hub>> {
        Box::pin(async {
            Err(Error::Unavailable(
                "live gateway disabled; set MIJIA_LIVE_GATEWAY=1 before startup",
            ))
        })
    }
}

fn connector(live: Option<WebSocketConnector>) -> Arc<dyn Connector> {
    if let Some(transport) = live {
        Arc::new(transport)
    } else {
        Arc::new(Offline)
    }
}

async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminated) = signal(SignalKind::terminate()) {
            tokio::select! { _ = terminated.recv() => (), _ = tokio::signal::ctrl_c() => () }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

pub async fn run(command: Command) -> std::io::Result<()> {
    let (gateway, options) = match command {
        Command::Files(files) => return files.run().await.map_err(std::io::Error::other),
        Command::Client(cli) => return cli.run().await.map_err(std::io::Error::other),
        Command::Stdio(gateway) => (gateway, None),
        Command::Http(options, gateway) => (gateway, Some(options)),
        Command::Help | Command::Version => unreachable!("handled before server initialization"),
    };
    // 先完成监听或 stdio 初始化，避免启动失败时消耗一次性登录码。
    gateway.network.install().map_err(std::io::Error::other)?;
    let sessions = Arc::new(Sessions::new(connector(gateway.connector)));
    let private = state_directory().map_err(std::io::Error::other)?;
    let state = FileState::with_retention(private.clone(), gateway.history);
    let models = Miot::new()
        .map_err(std::io::Error::other)?
        .with_cache(private);
    let maintain = sessions.clone();
    let auto = gateway.automatic.zip(gateway.address.clone());
    let mut camera = gateway.camera;
    let prewarm = camera.as_ref().and_then(|cfg| cfg.prewarm.clone());
    let monitor = camera.as_ref().and_then(|cfg| cfg.watch.clone());
    let options = match (options, monitor.as_ref().filter(|w| w.viewers.enabled())) {
        (Some(options), Some(w)) => Some(
            options
                .with_traffic(Arc::new(w.viewers.clone()))
                .with_camera_relay(w.viewers.relay())
                .with_camera_wifi(w.viewers.wifi()),
        ),
        (None, Some(_)) => return Err(std::io::Error::other("camera traffic requires HTTP")),
        (options, None) => options,
    };
    let vision = camera.as_ref().and_then(|cfg| cfg.vision.clone());
    if let Some(watch) = &vision {
        camera = camera.map(|cfg| cfg.with_visual_target(watch.angle, watch.elevation));
    }
    let schedule = camera
        .as_mut()
        .and_then(|settings| settings.schedule.take());
    let watch_properties = gateway.reader.is_some();
    let operations = Operations::new(
        sessions,
        Arc::new(models),
        Arc::new(state.clone()),
        Arc::new(WallClock),
        Arc::new(RandomIds),
        gateway.address,
    )
    .with_monitoring(gateway.monitoring)
    .with_activity(gateway.activity)
    .with_reader(gateway.reader)
    .with_bridge(gateway.bridge, gateway.automation.1.clone())
    .with_automation(gateway.automation.0, gateway.automation.1)
    .with_camera(
        camera
            .map(|settings| settings.bind(state))
            .transpose()
            .map_err(|_| std::io::Error::other("invalid camera binding"))?,
    );
    let operations = Arc::new(operations);
    let worker = operations.clone();
    let startup = move || {
        if watch_properties {
            tokio::spawn(worker.clone().watch_properties());
            tokio::spawn(worker.clone().watch_automation());
        }
        if let Some((source, address)) = auto {
            tokio::spawn(maintain.maintain(address, Arc::new(source)));
        }
        if let Some(name) = prewarm {
            tokio::spawn(crate::prewarm::run(name));
        }
        if let Some(monitor) = monitor {
            tokio::spawn(monitor.run(worker.clone()));
        }
        if let Some(watch) = vision {
            let automatic = watch.automatic;
            tokio::spawn(
                worker
                    .clone()
                    .run_alignment(watch.graph.clone(), watch, automatic),
            );
        }
        if let Some(entry) = schedule {
            if let Some((h, m)) = entry.extra {
                tokio::spawn(
                    worker
                        .clone()
                        .run_camera_schedule(entry.graph.clone(), h, m),
                );
            }
            tokio::spawn(worker.run_camera_schedule(entry.graph, entry.hour, entry.minute));
        }
    };
    let handler = Handler::with_operations(operations)
        .map_err(|_| std::io::Error::other("cannot load MCP catalog"))?;
    match options {
        None => {
            stdio::serve_with_startup(handler, tokio::io::stdin(), tokio::io::stdout(), startup)
                .await
        }
        Some(options) => http::serve_with_startup(handler, options, shutdown(), startup).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mijia_service::ports::Connections;

    #[tokio::test]
    async fn only_the_opted_in_connector_reaches_address_validation() {
        for live in [false, true] {
            let sessions = Sessions::new(connector(
                live.then(|| WebSocketConnector::new(None, None).unwrap()),
            ));
            assert!(sessions.active().is_none());
            let result = sessions
                .login(
                    String::new(),
                    LoginCode::parse("0".repeat(6)).unwrap(),
                    false,
                )
                .await;
            if live {
                assert!(matches!(result, Err(Error::Invalid("GATEWAY_URL"))));
            } else {
                assert!(matches!(result, Err(Error::Unavailable(_))));
            }
            assert!(sessions.active().is_none());
        }
    }
}
