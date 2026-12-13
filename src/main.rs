mod archive;
mod commands;
mod config;
mod detect;
mod diagnostics;
mod error;
mod fsutil;
mod hash;
mod instances;
mod mo2;
mod mods;
mod process;
mod report;
mod runner;
mod staging;
mod steam_identity;
mod tray;
mod userltx;

use commands::{
    AnomalyInstall, CheckAnomaly, CheckMd5, CommandArgs, FullInstall, PurgeShaderCache,
    RemoveReshade,
};
use config::AppConfig;
use error::{LauncherError, Result};
use report::{LogLevel, Reporter, TaskEvent};
use std::process::ExitCode;
use std::sync::mpsc;
use std::thread;

const USAGE: &str = "\
stalker-launcher-rs - S.T.A.L.K.E.R. Anomaly / GAMMA command line tool

USAGE:
    stalker-launcher-rs <COMMAND>

COMMANDS:
    install           Full GAMMA installation
    install-anomaly   Install the base Anomaly build
    check-anomaly     Verify the Anomaly installation
    check-md5         Verify archives against their checksums
    purge-shaders     Remove the shader cache
    remove-reshade    Remove ReShade from the Anomaly directory
    help              Show this message

Settings are read from the active config.toml.";

fn main() -> ExitCode {
    let command = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "help".to_string());

    if matches!(command.as_str(), "help" | "-h" | "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }

    match run(&command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: &str) -> Result<()> {
    let config = AppConfig::load();
    let args = CommandArgs::from_config(&config);

    let (tx, rx) = mpsc::channel::<TaskEvent>();
    let printer = thread::spawn(move || {
        for event in rx {
            if let TaskEvent::Log(entry) = event {
                match entry.level {
                    LogLevel::Info => println!("{}", entry.message),
                    LogLevel::Warn | LogLevel::Error => eprintln!("{}", entry.message),
                }
            }
        }
    });

    let reporter = Reporter::detached(tx);
    let runtime = tokio::runtime::Runtime::new()?;

    let outcome = match command {
        "install" => runtime.block_on(FullInstall::run(&args, &reporter)),
        "install-anomaly" => runtime.block_on(AnomalyInstall::run(&args, &reporter)),
        "check-anomaly" => args
            .anomaly_dir()
            .and_then(|dir| CheckAnomaly::run(&dir, &reporter)),
        "check-md5" => runtime.block_on(CheckMd5::run(&args, &reporter)),
        "purge-shaders" => args
            .anomaly_dir()
            .and_then(|dir| PurgeShaderCache::run(&dir, &reporter)),
        "remove-reshade" => args
            .anomaly_dir()
            .and_then(|dir| RemoveReshade::run(&dir, &reporter)),
        other => Err(LauncherError::Other(format!(
            "unknown command '{other}'. Run 'stalker-launcher-rs help' for the list."
        ))),
    };

    drop(runtime);
    drop(reporter);
    let _ = printer.join();
    outcome
}
