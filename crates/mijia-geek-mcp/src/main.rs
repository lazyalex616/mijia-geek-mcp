mod access;
mod account;
mod bootstrap;
mod camera;
mod cli;
mod config;
mod enroll;
mod files;
mod lan;
mod local_check;
mod peripheral;
mod prewarm;
mod profile;
mod quiet;
mod relay_guard;
mod returns;
mod setup;
mod viewers;
mod vision;
mod wifi_guard;

use config::Command;
use std::process::ExitCode;

fn report_error(json: bool, reason: &'static str, runtime: Option<&std::io::Error>) -> ExitCode {
    if json {
        // Never echo argument values, account data or untrusted server error text.
        use mijia_service::Error;
        let inner = runtime
            .and_then(std::io::Error::get_ref)
            .and_then(|e| e.downcast_ref::<Error>());
        let help = "Inspect mijia help COMMAND --json or mijia schema TOOL";
        let verify = "Inspect the original device or rule before another write. Do not replay";
        let connection = "Check the CLI profile, mijia status and mijia version";
        let (code, message, hint) = match inner {
            Some(
                Error::Unknown(_) | Error::Partial(_) | Error::Reconciled(_) | Error::Blocked(_),
            ) => ("uncertain_write", "Write needs reconciliation", verify),
            Some(Error::Invalid(message)) => ("invalid_input", *message, help),
            Some(Error::Unavailable(message)) => ("unavailable", *message, connection),
            Some(Error::Storage(message)) => (
                "storage",
                *message,
                "Check permissions on the private state directory",
            ),
            Some(Error::Conflict(message)) => ("conflict", *message, verify),
            Some(Error::Protocol(message)) => ("invalid_response", *message, connection),
            Some(Error::Timeout(_) | Error::Busy(_)) => {
                ("timeout_or_busy", "Request could not be completed", verify)
            }
            Some(Error::Disconnected | Error::LoginRejected | Error::Replaced) => {
                ("session", "Gateway session unavailable", connection)
            }
            Some(Error::NotSent(_)) => ("not_sent", "Operation was not sent", connection),
            Some(_) => ("rejected", "Operation or parameters were rejected", help),
            None if runtime.is_some() => ("runtime", "Failed to run command", connection),
            None => ("invalid_arguments", reason, help),
        };
        eprintln!(
            "{}",
            serde_json::json!({"error":{"code":code,"message":message,"hint":hint}})
        );
    } else if let Some(error) = runtime {
        eprintln!("MCP: {error}");
    } else {
        eprintln!("{reason}");
    }
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() && profile::is_alias() {
        args.push("--help".into());
    }

    if !args.iter().any(|a| matches!(a.as_str(), "--help" | "-h"))
        && (args.first().is_some_and(|v| {
            matches!(
                v.as_str(),
                "setup"
                    | "discover"
                    | "login"
                    | "verify"
                    | "upgrade"
                    | "rollback"
                    | "agent"
                    | "skill"
                    | "demo"
            )
        }) || (args.first().is_some_and(|v| v == "doctor")
            && args.iter().any(|v| v == "--local")))
    {
        return match setup::run(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(s) => {
                eprintln!("{s}");
                ExitCode::FAILURE
            }
        };
    }
    if let [verb, rest @ ..] = args.as_slice()
        && verb == "enroll"
    {
        return enroll::run(rest);
    }
    if let [verb, rest @ ..] = args.as_slice()
        && verb == "lan"
        && !rest.iter().any(|v| matches!(v.as_str(), "-h" | "--help"))
    {
        return lan::run(rest);
    }
    if args == ["native-check"] {
        return local_check::run();
    }
    let json = args.iter().any(|a| a == "--json");
    if args.first().is_some_and(|s| s == "access")
        && !args.iter().any(|s| matches!(s.as_str(), "-h" | "--help"))
    {
        return match access::run(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        };
    }
    if matches!(args.as_slice(),[a,b,..] if a=="camera"&&matches!(b.as_str(),"streams"|"probe"))
        && !args.iter().any(|x| matches!(x.as_str(), "-h" | "--help"))
    {
        return match peripheral::run(&args) {
            Ok(v) => {
                println!("{v}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        };
    }
    if cli::studio::handles(&args) {
        return match tokio::runtime::Runtime::new().and_then(|r| {
            r.block_on(cli::studio::run(&args))
                .map_err(std::io::Error::other)
        }) {
            Ok(v) => {
                println!("{v}");
                ExitCode::SUCCESS
            }
            Err(e) => report_error(json, "", Some(&e)),
        };
    }
    if cli::workbench::handles(&args) {
        return match tokio::runtime::Runtime::new().and_then(|r| {
            r.block_on(cli::workbench::run(&args))
                .map_err(std::io::Error::other)
        }) {
            Ok(v) => {
                println!("{v}");
                ExitCode::SUCCESS
            }
            Err(e) => report_error(json, "", Some(&e)),
        };
    }
    match config::parse(&args, |key| std::env::var(key).ok()) {
        Err(reason) => return report_error(json, reason, None),
        Ok(Command::Version) if json => println!(
            "{}",
            serde_json::json!({"version":env!("CARGO_PKG_VERSION")})
        ),
        Ok(Command::Version) => println!("{}", env!("CARGO_PKG_VERSION")),
        Ok(Command::Help) => match cli::discover::render(&args) {
            Ok(doc) => println!("{doc}"),
            Err(message) => return report_error(json, message, None),
        },
        Ok(command) => {
            let result = tokio::runtime::Runtime::new()
                .and_then(|runtime| runtime.block_on(bootstrap::run(command)));
            if let Err(error) = result {
                return report_error(json, "", Some(&error));
            }
        }
    }
    ExitCode::SUCCESS
}
