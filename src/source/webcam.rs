//! Webcams on Linux (V4L2) and Windows (Media Foundation), through the nokhwa crate.

use super::{Item, SourceError, decode};
use nokhwa::pixel_format::RgbFormat;
use nokhwa::utils::{
    ApiBackend, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType, Resolution,
};
use nokhwa::{Camera, NokhwaError};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread;
use std::time::Duration;

/// Opens webcam number `index`. Only the newest frame is kept, so frames never pile up.
pub fn open(index: u32) -> Receiver<Item> {
    let (tx, rx) = sync_channel(1);
    thread::spawn(move || {
        if let Err(message) = run(index, &tx) {
            let _ = tx.send(Err(SourceError::Fatal(message)));
        }
    });
    rx
}

fn run(index: u32, tx: &SyncSender<Item>) -> Result<(), String> {
    let mut camera = open_camera(index).map_err(|e| {
        format!("Camera {index} could not be opened: {e}. Check the number with --list.")
    })?;
    loop {
        let item = match camera.frame() {
            Ok(buffer) if buffer.source_frame_format() == FrameFormat::MJPEG => {
                decode(buffer.buffer())
            }
            Ok(buffer) => buffer
                .decode_image::<RgbFormat>()
                .map_err(|_| SourceError::Skipped),
            Err(_) => Err(SourceError::Skipped),
        };
        let failed = item.is_err();
        match tx.try_send(item) {
            Ok(()) | Err(TrySendError::Full(_)) => {}
            Err(TrySendError::Disconnected(_)) => return Ok(()),
        }
        if failed {
            thread::sleep(Duration::from_millis(200));
        }
    }
}

/// A webcam offers a fixed set of formats. Ask for a modest size first: frames are
/// compared at 320 pixels wide, so a 4K picture would only cost time.
fn open_camera(index: u32) -> Result<Camera, NokhwaError> {
    let wishes = [
        RequestedFormatType::HighestResolution(Resolution::new(1280, 720)),
        RequestedFormatType::HighestResolution(Resolution::new(640, 480)),
        RequestedFormatType::AbsoluteHighestFrameRate,
        RequestedFormatType::None,
    ];
    let mut last = NokhwaError::GeneralError("no usable picture format".into());
    for wish in wishes {
        let opened = Camera::new(
            CameraIndex::Index(index),
            RequestedFormat::new::<RgbFormat>(wish),
        )
        .and_then(|mut camera| camera.open_stream().map(|()| camera));
        match opened {
            Ok(camera) => return Ok(camera),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Number and name of each connected camera.
pub fn list() -> Result<Vec<(String, String)>, String> {
    nokhwa::query(ApiBackend::Auto)
        .map(|all| {
            all.iter()
                .map(|c| (c.index().to_string(), c.human_name()))
                .collect()
        })
        .map_err(|e| format!("The cameras could not be listed: {e}"))
}
