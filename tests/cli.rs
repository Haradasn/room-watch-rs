//! Runs the real program on a made-up video and checks the JSON line it prints.

use image::codecs::jpeg::JpegEncoder;
use image::{Rgb, RgbImage};
use serde_json::Value;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn run(args: &[&str], stdin: &[u8]) -> (Value, bool) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_roomwatch"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // The program may stop reading as soon as it has seen motion.
    let _ = child.stdin.take().unwrap().write_all(stdin);
    let Output { stdout, status, .. } = child.wait_with_output().unwrap();
    let text = String::from_utf8(stdout).unwrap();
    assert_eq!(text.lines().count(), 1, "exactly one line: {text:?}");
    (serde_json::from_str(&text).unwrap(), status.success())
}

/// A grey room of 1280x720; `boxes` says where a bright box is in each frame, if anywhere.
fn video(boxes: &[Option<u32>]) -> Vec<u8> {
    let mut out = vec![];
    for at in boxes {
        let frame = RgbImage::from_fn(1280, 720, |x, y| {
            let inside = at.is_some_and(|b| (b..b + 200).contains(&x) && (400..680).contains(&y));
            Rgb([if inside { 230 } else { 70 }; 3])
        });
        JpegEncoder::new(&mut out).encode_image(&frame).unwrap();
    }
    out
}

#[test]
fn finds_motion_in_a_piped_video_and_deletes_the_picture() {
    let boxes = [None, None, None, Some(900), Some(1000), Some(1050)];
    let (event, ok) = run(&["--input", "-"], &video(&boxes));
    assert!(ok);
    assert_eq!(
        (&event["event"], &event["where"]),
        (&"motion".into(), &"bottom-right".into())
    );
    let frame = event["frame"].as_str().unwrap();
    assert_eq!(image::image_dimensions(frame).unwrap(), (640, 360));

    let (event, ok) = run(&["--delete", frame], b"");
    assert!(ok && event["event"] == "deleted" && !Path::new(frame).exists());
}

#[test]
fn still_video_ends_without_a_picture() {
    let (event, ok) = run(&["--input", "-"], &video(&[Some(300); 5]));
    assert!(ok && event["event"] == "ended" && event.get("frame").is_none());
}

#[test]
fn problems_are_json_too() {
    let (event, ok) = run(&["--input", "/no/such/video.mjpeg"], b"");
    assert!(!ok && event["event"] == "error");
    let (event, ok) = run(&["--delete", "Cargo.toml"], b"");
    assert!(!ok && event["event"] == "error" && Path::new("Cargo.toml").exists());
}

#[test]
fn bad_settings_are_refused() {
    for args in [
        ["--threshold", "2"],
        ["--timeout", "-1"],
        ["--confirm", "0"],
        ["--rotate", "45"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_roomwatch"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
}
