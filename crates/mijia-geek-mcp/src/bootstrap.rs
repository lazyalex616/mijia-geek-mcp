use mijia_gateway::{miot::Miot, session::Sessions};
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
        Box::pin(async { Err(Error::Unavailable("gateway verification pending")) })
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
    let (address, options) = match command {
        Command::Files(files) => return files.run().await.map_err(std::io::Error::other),
        Command::Stdio(address) => (address, None),
        Command::Http(options, address) => (address, Some(options)),
        Command::Help | Command::Version => unreachable!("handled before server initialization"),
    };
    // Discovery does not grant hardware access. Keep the physical connector
    // disabled until protocol review and hub identity verification.
    let sessions = Arc::new(Sessions::new(Arc::new(Offline)));
    let state = FileState::new(state_directory().map_err(std::io::Error::other)?);
    let models = Miot::new().map_err(std::io::Error::other)?;
    let operations = Operations::new(
        sessions,
        Arc::new(models),
        Arc::new(state),
        Arc::new(WallClock),
        Arc::new(RandomIds),
        address,
    );
    let handler = Handler::with_operations(Arc::new(operations))
        .map_err(|_| std::io::Error::other("cannot load MCP catalog"))?;
    match options {
        None => stdio::serve(handler, tokio::io::stdin(), tokio::io::stdout()).await,
        Some(options) => http::serve(handler, options, shutdown()).await,
    }
}
