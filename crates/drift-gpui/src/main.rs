//! Drift's window drawn with GPUI instead of a webview, on the engine linked in process: a prototype to judge a port.
//! `drift-gpui [--data-dir DIR] [--session ID] [--prompt TEXT] [--snapshot FILE.png [--wait SECONDS]]`

mod app;
mod bridge;
mod composer;
mod palette;
mod sidebar;
mod tools;
mod transcript;

use std::path::PathBuf;

pub struct Args {
    pub data_dir: PathBuf,
    pub session: Option<String>,
    /// Sent to the opened conversation at start, so a turn can be driven without typing.
    pub prompt: Option<String>,
    pub snapshot: Option<PathBuf>,
    /// How long after opening the snapshot is drawn.
    pub wait: u64,
}

fn parse() -> Result<Args, String> {
    let mut args = Args {
        data_dir: default_data_dir(),
        session: None,
        prompt: None,
        snapshot: None,
        wait: 4,
    };
    let mut given = std::env::args().skip(1);
    while let Some(flag) = given.next() {
        let mut value = || given.next().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--data-dir" => args.data_dir = value()?.into(),
            "--session" => args.session = Some(value()?),
            "--prompt" => args.prompt = Some(value()?),
            "--snapshot" => args.snapshot = Some(value()?.into()),
            "--wait" => args.wait = value()?.parse().map_err(|_| "--wait needs seconds".to_string())?,
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(args)
}

/// Its own folder, never the app's: two engines on one `drift.db` would both think they own it.
fn default_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("drift-gpui")
}

fn main() {
    // reqwest is built without a bundled TLS provider so the engine can share its host's.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let args = parse().unwrap_or_else(|message| {
        eprintln!("drift-gpui: {message}");
        std::process::exit(2);
    });
    let bridge = bridge::Bridge::open(&args.data_dir).unwrap_or_else(|error| {
        eprintln!("drift-gpui: {error}");
        std::process::exit(1);
    });
    app::run(bridge, args);
}
