//! Webcams on macOS, straight through AVFoundation.
//!
//! The system converts every camera's own format to BGRA for us, so there is no
//! per-camera format handling here.

use super::{Item, SourceError, from_bgra};
use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::{
    AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceInput, AVCaptureOutput, AVCaptureSession,
    AVCaptureSessionPreset1280x720, AVCaptureVideoDataOutput,
    AVCaptureVideoDataOutputSampleBufferDelegate, AVMediaType, AVMediaTypeVideo,
};
use objc2_core_media::CMSampleBuffer;
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread;
use std::time::Duration;

/// How long to wait for the user to answer the system's camera question.
const PERMISSION_WAIT: Duration = Duration::from_secs(60);

struct Sink {
    frames: SyncSender<Item>,
    /// Set once nobody reads the frames any more.
    done: AtomicBool,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `Delegate` does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = Sink]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for Delegate {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn frame_arrived(
            &self,
            _output: &AVCaptureOutput,
            sample: &CMSampleBuffer,
            _connection: &AVCaptureConnection,
        ) {
            let item = copy_picture(sample).ok_or(SourceError::Skipped);
            // A full channel means that the reader is busy: drop this frame.
            if let Err(TrySendError::Disconnected(_)) = self.ivars().frames.try_send(item) {
                self.ivars().done.store(true, Ordering::Relaxed);
            }
        }
    }
);

impl Delegate {
    fn new(frames: SyncSender<Item>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Sink {
            frames,
            done: AtomicBool::new(false),
        });
        // SAFETY: this is NSObject's plain `init`.
        unsafe { msg_send![super(this), init] }
    }
}

fn copy_picture(sample: &CMSampleBuffer) -> Option<image::RgbImage> {
    // SAFETY: the buffer is only read, and only between lock and unlock; its size is
    // height * bytes per row, because BGRA is a packed (single plane) format.
    unsafe {
        let pixels = sample.image_buffer()?;
        if CVPixelBufferLockBaseAddress(&pixels, CVPixelBufferLockFlags::ReadOnly) != 0 {
            return None;
        }
        let (width, height) = (
            CVPixelBufferGetWidth(&pixels),
            CVPixelBufferGetHeight(&pixels),
        );
        let bytes_per_row = CVPixelBufferGetBytesPerRow(&pixels);
        let base = CVPixelBufferGetBaseAddress(&pixels)
            .cast::<u8>()
            .cast_const();
        let image = (!base.is_null())
            .then(|| std::slice::from_raw_parts(base, height * bytes_per_row))
            .and_then(|bytes| from_bgra(width, height, bytes_per_row, bytes));
        CVPixelBufferUnlockBaseAddress(&pixels, CVPixelBufferLockFlags::ReadOnly);
        image
    }
}

/// Opens webcam number `index`. Only recent frames are passed on, so they never pile up.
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
    ask_permission()?;
    let device = devices()?
        .into_iter()
        .nth(index as usize)
        .ok_or_else(|| format!("There is no camera {index}. Check the number with --list."))?;
    let failed = |why: &str| format!("Camera {index} could not be opened: {why}");

    // SAFETY: plain calls into AVFoundation with valid objects. The settings dictionary holds
    // the one key and value type that the API documents. All objects outlive the session's use.
    unsafe {
        let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&device)
            .map_err(|e| failed(&e.localizedDescription().to_string()))?;
        let session = AVCaptureSession::new();
        let output = AVCaptureVideoDataOutput::new();
        let delegate = Delegate::new(tx.clone());
        let queue = DispatchQueue::new("roomwatch.frames", None);

        session.beginConfiguration();
        if !session.canAddInput(&input) {
            return Err(failed("the system refused it"));
        }
        session.addInput(&input);
        // Frames are compared at 320 pixels wide; anything above 720p only costs time.
        if session.canSetSessionPreset(AVCaptureSessionPreset1280x720) {
            session.setSessionPreset(AVCaptureSessionPreset1280x720);
        }
        if !session.canAddOutput(&output) {
            return Err(failed("the system refused the video output"));
        }
        session.addOutput(&output);
        let key: &NSString = &*(kCVPixelBufferPixelFormatTypeKey as *const _ as *const NSString);
        let format = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
        let format: &AnyObject = &format;
        output.setVideoSettings(Some(&NSDictionary::from_slices(&[key], &[format])));
        output.setAlwaysDiscardsLateVideoFrames(true);
        output.setSampleBufferDelegate_queue(
            Some(ProtocolObject::from_ref(&*delegate)),
            Some(&queue),
        );
        session.commitConfiguration();
        session.startRunning();
        if !session.isRunning() {
            return Err(failed("it did not start"));
        }

        // Frames arrive on `queue`. This thread keeps the session alive and watches over it.
        while !delegate.ivars().done.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(200));
            if !device.isConnected() {
                return Err(format!("Camera {index} was disconnected."));
            }
            if !session.isRunning() {
                return Err(format!("Camera {index} stopped."));
            }
        }
        session.stopRunning();
    }
    Ok(())
}

fn video() -> Result<&'static AVMediaType, String> {
    // SAFETY: a constant string that the framework defines.
    unsafe { AVMediaTypeVideo }.ok_or_else(|| "This Mac has no video support.".into())
}

fn ask_permission() -> Result<(), String> {
    let (tx, rx) = sync_channel(1);
    let answer = RcBlock::new(move |granted: Bool| {
        let _ = tx.try_send(granted.as_bool());
    });
    // SAFETY: the block only sends on a channel, which is safe from any thread.
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(video()?, &answer) };
    match rx.recv_timeout(PERMISSION_WAIT) {
        Ok(true) => Ok(()),
        _ => Err(
            "No permission to use the camera. Allow it for your terminal app in \
                  System Settings > Privacy & Security > Camera, then try again."
                .into(),
        ),
    }
}

/// All cameras, with the system's default one first.
fn devices() -> Result<Vec<Retained<AVCaptureDevice>>, String> {
    let video = video()?;
    // SAFETY: both calls only take the media type. The first is deprecated in favour of a
    // discovery session, which needs constants that older macOS versions do not have.
    #[allow(deprecated)]
    let (all, default) = unsafe {
        (
            AVCaptureDevice::devicesWithMediaType(video).to_vec(),
            AVCaptureDevice::defaultDeviceWithMediaType(video),
        )
    };
    let mut all = all;
    if let Some(default) = default {
        // SAFETY: reads a property.
        all.sort_by_key(|d| unsafe { d.uniqueID() != default.uniqueID() });
    }
    Ok(all)
}

/// Number and name of each connected camera.
pub fn list() -> Result<Vec<(String, String)>, String> {
    ask_permission()?;
    let name = |d: &AVCaptureDevice| unsafe { d.localizedName() }.to_string();
    Ok(devices()?
        .iter()
        .enumerate()
        .map(|(i, d)| (i.to_string(), name(d)))
        .collect())
}
