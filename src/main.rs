use clap::Parser;
use roomwatch::shot::{self, Rotation};
use roomwatch::source::{self, Item};
use roomwatch::watch::{self, Options};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::Receiver;
use std::time::Duration;

/// Wait until something moves in front of a webcam, save one frame to a private temp file,
/// and print one line of JSON that says where it is. Never uses the network.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Camera number (see --list)
    #[arg(long, default_value_t = 0)]
    camera: u32,
    /// Read an MJPEG video instead of a camera: a file, or - for standard input
    #[arg(long, value_name = "FILE", conflicts_with = "camera")]
    input: Option<PathBuf>,
    /// Turn the picture clockwise by this many degrees
    #[arg(long, default_value = "0")]
    rotate: Rotation,
    /// Share of the picture that must change to count as motion (0-1)
    #[arg(long, default_value_t = 0.005, value_parser = share)]
    threshold: f64,
    /// Brightness change (0-255) for one pixel to count as changed
    #[arg(long, default_value_t = 25)]
    pixel_delta: u8,
    /// Motion must show in this many frames in a row
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u32).range(1..))]
    confirm: u32,
    /// Seconds to wait before giving up (1-3600)
    #[arg(long, default_value_t = 540.0, value_parser = seconds)]
    timeout: f64,
    /// Ignore motion for this many seconds at the start
    #[arg(long, default_value_t = 0.0, value_parser = seconds)]
    cooldown: f64,
    /// Seconds to let the camera adjust its exposure first [default: 2, or 0 with --input]
    #[arg(long, value_parser = seconds)]
    warmup: Option<f64>,
    /// Seconds between motion and the saved frame [default: 0.4, or 0 with --input]
    #[arg(long, value_parser = seconds)]
    settle: Option<f64>,
    /// Shortest time between two compared frames, in seconds [default: 0.15, or 0 with --input]
    #[arg(long, value_parser = seconds)]
    interval: Option<f64>,
    /// Width of the saved frame in pixels, at most
    #[arg(long, default_value_t = 640, value_parser = clap::value_parser!(u32).range(1..))]
    width: u32,
    /// Save one frame now and exit
    #[arg(long, group = "mode")]
    snapshot: bool,
    /// List the connected cameras and exit
    #[arg(long, group = "mode")]
    list: bool,
    /// Delete a frame saved earlier and exit
    #[arg(long, value_name = "PATH", group = "mode")]
    delete: Option<PathBuf>,
}

/// One call never waits longer than an hour.
const MAX_SECONDS: f64 = 3600.0;

fn seconds(s: &str) -> Result<f64, String> {
    number(s, MAX_SECONDS)
}

fn share(s: &str) -> Result<f64, String> {
    number(s, 1.0)
}

fn number(s: &str, max: f64) -> Result<f64, String> {
    match s.parse::<f64>() {
        Ok(v) if (0.0..=max).contains(&v) => Ok(v),
        _ => Err(format!("must be a number from 0 to {max}")),
    }
}

fn open(cli: &Cli) -> Result<Receiver<Item>, String> {
    match &cli.input {
        Some(path) if path.as_os_str() == "-" => Ok(source::mjpeg(std::io::stdin())),
        Some(path) => std::fs::File::open(path)
            .map(source::mjpeg)
            .map_err(|e| format!("{} could not be opened: {e}", path.display())),
        None => open_camera(cli.camera),
    }
}

#[cfg(feature = "camera")]
fn open_camera(index: u32) -> Result<Receiver<Item>, String> {
    Ok(source::camera(index))
}

#[cfg(not(feature = "camera"))]
fn open_camera(_: u32) -> Result<Receiver<Item>, String> {
    Err("This build has no camera support. Use --input.".into())
}

#[cfg(feature = "camera")]
fn list() -> Result<Value, String> {
    let cameras: Vec<_> = source::list_cameras()?
        .into_iter()
        .map(|(index, name)| {
            // A number, ready for --camera, wherever the system uses numbers.
            let index = index
                .parse::<u32>()
                .map_or_else(|_| json!(index), |n| json!(n));
            json!({"index": index, "name": name})
        })
        .collect();
    Ok(json!({"event": "cameras", "cameras": cameras}))
}

#[cfg(not(feature = "camera"))]
fn list() -> Result<Value, String> {
    Err("This build has no camera support. Use --input.".into())
}

fn run(cli: &Cli) -> Result<Value, String> {
    if let Some(path) = &cli.delete {
        let gone = shot::delete(path).map_err(|e| e.to_string())?;
        return Ok(json!({"event": "deleted", "frame": gone}));
    }
    if cli.list {
        return list();
    }
    // A camera is live. A video already has its own pace.
    let live = |given: Option<f64>, default: f64| {
        let value = given.unwrap_or(if cli.input.is_some() { 0.0 } else { default });
        Duration::from_secs_f64(value)
    };
    let options = Options {
        rotate: cli.rotate,
        threshold: cli.threshold,
        pixel_delta: cli.pixel_delta,
        confirm: cli.confirm,
        timeout: Duration::from_secs_f64(cli.timeout.max(1.0)),
        cooldown: Duration::from_secs_f64(cli.cooldown),
        warmup: live(cli.warmup, 2.0),
        settle: live(cli.settle, 0.4),
        interval: live(cli.interval, 0.15),
        width: cli.width,
    };
    let source = open(cli)?;
    let event = if cli.snapshot {
        watch::snapshot(source, &options)
    } else {
        watch::motion(source, &options)
    }?;
    serde_json::to_value(event).map_err(|e| e.to_string())
}

fn main() -> ExitCode {
    let (line, code) = match run(&Cli::parse()) {
        Ok(value) => (value, ExitCode::SUCCESS),
        Err(message) => (
            json!({"event": "error", "error": message}),
            ExitCode::FAILURE,
        ),
    };
    println!("{line}");
    code
}
