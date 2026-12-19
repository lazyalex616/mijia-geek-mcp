mod account;
mod bootstrap;
mod camera;
mod cli;
mod config;
mod files;
mod profile;
mod quiet;
mod returns;
mod vision;

use config::Command;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() && profile::is_alias() {
        args.push("--help".into());
    }
    match config::parse(&args, |key| std::env::var(key).ok()) {
        Err(reason) => {
            eprintln!("{reason}");
            return ExitCode::FAILURE;
        }
        Ok(Command::Version) => println!("{}", env!("CARGO_PKG_VERSION")),
        Ok(Command::Help) => println!(concat!(
            "mijia-geek-mcp [--http | --env-file PATH --http | --version | --help]\n",
            "mijia-geek-mcp status | version | doctor [--with-readings] | sources\n",
            "mijia-geek-mcp devices [--room NAME] [--category KIND] [--query TEXT] [--online|--offline]\n",
            "mijia-geek-mcp lights [--on|--off] [--room NAME] [--fresh]\n",
            "mijia-geek-mcp get DEVICE [PROPERTY...] [--fresh] [--allow-ha]\n",
            "mijia-geek-mcp snapshot [--room NAME] [--issues] [--fresh] | compare BEFORE AFTER\n",
            "mijia-geek-mcp history DEVICE [PROPERTY] [--days N|--minutes N] [--limit N]\n",
            "mijia-geek-mcp rules trace NAME_OR_ID [--minutes N] [--limit N]\n",
            "mijia-geek-mcp capabilities [DEVICE] [--refresh]\n",
            "mijia-geek-mcp set DEVICE PROPERTY VALUE | action DEVICE ACTION [ARG...]\n",
            "mijia-geek-mcp batch JSON_ARRAY_OR_FILE | scene NAME [JSON_ARRAY_OR_FILE]\n",
            "mijia-geek-mcp scene save NAME JSON_ARRAY_OR_FILE | scene list\n",
            "Device control defaults to --dry-run. Only --execute can send commands. Scene save only previews.\n",
            "The commands above accept --json (structured) or --verbose (full). Use --version for local version.\n",
            "mijia-geek-mcp rules pull [ID...] [--dir PATH]\n",
            "mijia-geek-mcp rules status [--dir PATH]\n",
            "mijia-geek-mcp rules push FILE... [--dry-run]\n",
            "mijia-geek-mcp rules call TOOL [JSON]\n",
            "mijia-geek-mcp rules check [ID...]\n",
            "Pull keeps files whose rule bodies differ from the hub. Review those edits before syncing.\n",
            "Use mijia_auth and mijia_disconnect in your MCP client. Neither is available via rules call.\n",
            "Default: stdio, offline. MIJIA_LIVE_GATEWAY=1 allows explicit gateway login.\n",
            "Optional automatic login requires MIJIA_AUTO_LOGIN=1 and a private MIJIA_ACCOUNT_FILE.\n",
            "Hub writes require GATEWAY_URL and a verified MIJIA_TRUSTED_HUB_DID.\n",
            "With --env-file, set these options in the file. Supply a fresh login code only to mijia_auth.\n",
            "Client and file commands use OH_MY_SAGE_URL and OH_MY_SAGE_TOKEN."
        )),
        Ok(command) => {
            let result = tokio::runtime::Runtime::new()
                .and_then(|runtime| runtime.block_on(bootstrap::run(command)));
            if let Err(error) = result {
                eprintln!("MCP: {error}");
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}
