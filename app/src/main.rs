//! The server. A request goes through `listen`, `http` and `api` to `library`, which has the torrents
//! and the engine. Settings come from `options` and the file to `config`, are checked in `settings`
//! and put to work by `apply`.

mod access;
mod api;
mod apply;
mod config;
#[cfg(test)]
mod contract;
mod file;
mod files;
mod history;
mod host;
mod http;
mod library;
mod listen;
mod mdns;
mod memory;
mod options;
mod outside;
mod page;
mod playlist;
mod preload;
mod server;
mod settings;
mod socket;
mod sound;
#[cfg(test)]
mod stand;
mod status;
mod trackers;
mod viewed;

use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use tokio::runtime::{Builder, LocalOptions};

use tsr_engine::log;

use config::Config;
use options::{Command, USAGE};

fn main() -> ExitCode {
    let command = options::parse(std::env::args_os().skip(1), |name| std::env::var_os(name));
    let started = match command {
        Ok(Command::Run(options)) => {
            for name in options::unknown(std::env::vars_os().map(|(name, _)| name)) {
                tsr_engine::warning!("{name} is not a setting");
            }
            let directory = options.directory.clone();
            Config::open(options).map(|config| (directory, config))
        }
        Ok(Command::Help) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(Command::Version) => {
            println!("tsr {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Err(error) => Err(error),
    };
    let (directory, config) = match started {
        Ok(started) => started,
        Err(error) => {
            say(&format!("{error}\nTry 'tsr --help'."));
            return ExitCode::from(2);
        }
    };
    let code = match run(&directory, config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tsr_engine::error!("{error}");
            ExitCode::FAILURE
        }
    };
    log::finish();
    code
}

/// Unlike `eprintln!` it does not panic when nobody can be told.
fn say(error: &str) {
    log::finish();
    let _ = writeln!(io::stderr(), "tsr: {}", log::mask(error));
}

fn run(directory: &Path, config: Config) -> Result<(), String> {
    let runtime = Builder::new_current_thread()
        .enable_all()
        .build_local(LocalOptions::default())
        .map_err(|error| format!("cannot start: {error}"))?;
    let served = runtime.block_on(server::serve(directory, config));
    // A name being looked up would hold up the end.
    runtime.shutdown_background();
    served
}
