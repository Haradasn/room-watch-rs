//! Where frames come from. Each source runs on its own thread, because reading a camera
//! or a pipe can block forever, and the caller must still be able to give up on time.

use image::{ImageFormat, RgbImage};
use std::io::Read;
use std::sync::mpsc::{Receiver, sync_channel};
use std::thread;

/// What a source sends. When a stream has no more frames, the channel closes.
pub type Item = Result<RgbImage, SourceError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    /// This frame was lost; the next one may be fine.
    Skipped,
    /// Nothing more will come. Holds a message for the user.
    Fatal(String),
}

/// Largest JPEG accepted from a stream; stops a stream that is not MJPEG from filling memory.
const MAX_PICTURE: usize = 32 * 1024 * 1024;

/// Reads MJPEG: JPEG pictures one after the other, as `rpicam-vid --codec mjpeg` writes them.
pub fn mjpeg(mut input: impl Read + Send + 'static) -> Receiver<Item> {
    let (tx, rx) = sync_channel(1);
    thread::spawn(move || {
        let mut splitter = JpegSplitter::default();
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let n = match input.read(&mut chunk) {
                Ok(0) => return,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    let _ = tx.send(Err(SourceError::Fatal(format!(
                        "Reading the video failed: {e}"
                    ))));
                    return;
                }
            };
            splitter.feed(&chunk[..n]);
            while let Some(jpeg) = splitter.next_picture() {
                if tx.send(decode(&jpeg)).is_err() {
                    return; // the caller has what it wanted
                }
            }
            if splitter.pending() > MAX_PICTURE {
                let _ = tx.send(Err(SourceError::Fatal(
                    "The input is not an MJPEG video.".into(),
                )));
                return;
            }
        }
    });
    rx
}

fn decode(jpeg: &[u8]) -> Item {
    image::load_from_memory_with_format(jpeg, ImageFormat::Jpeg)
        .map(image::DynamicImage::into_rgb8)
        .map_err(|_| SourceError::Skipped)
}

/// Cuts a byte stream into JPEG pictures by their start and end markers.
#[derive(Default)]
struct JpegSplitter {
    buf: Vec<u8>,
    /// Bytes already searched for the end marker, so that they are not searched again.
    searched: usize,
}

impl JpegSplitter {
    fn feed(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    fn pending(&self) -> usize {
        self.buf.len()
    }

    fn next_picture(&mut self) -> Option<Vec<u8>> {
        let find = |b: &[u8], marker: [u8; 2]| b.windows(2).position(|w| w == marker);
        if self.searched == 0 {
            // Drop whatever comes before the start of a picture.
            match find(&self.buf, [0xFF, 0xD8]) {
                Some(start) => drop(self.buf.drain(..start)),
                None => {
                    let half_marker = self.buf.last() == Some(&0xFF);
                    self.buf.clear();
                    self.buf.extend(half_marker.then_some(0xFF));
                    return None;
                }
            }
            self.searched = 2;
        }
        match find(&self.buf[self.searched..], [0xFF, 0xD9]) {
            Some(at) => {
                let end = self.searched + at + 2;
                self.searched = 0;
                Some(self.buf.drain(..end).collect())
            }
            None => {
                // The last byte may be the first half of a marker.
                self.searched = self.searched.max(self.buf.len() - 1);
                None
            }
        }
    }
}

/// Turns a picture whose rows may be padded (as cameras deliver them) into a plain RGB one.
/// Only used on macOS, but built for tests everywhere.
#[cfg(any(test, all(feature = "camera", target_os = "macos")))]
fn from_bgra(width: usize, height: usize, bytes_per_row: usize, bgra: &[u8]) -> Option<RgbImage> {
    if width == 0 || bytes_per_row < width * 4 || bgra.len() < bytes_per_row * height {
        return None;
    }
    let rgb = bgra
        .chunks(bytes_per_row)
        .take(height)
        .flat_map(|row| row[..width * 4].as_chunks::<4>().0)
        .flat_map(|&[b, g, r, _]| [r, g, b])
        .collect();
    RgbImage::from_raw(width.try_into().ok()?, height.try_into().ok()?, rgb)
}

#[cfg(all(feature = "camera", target_os = "macos"))]
mod avfoundation;
#[cfg(all(feature = "camera", target_os = "macos"))]
use avfoundation as webcam;
#[cfg(all(feature = "camera", not(target_os = "macos")))]
mod webcam;

#[cfg(feature = "camera")]
pub use webcam::{list as list_cameras, open as camera};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_pictures_across_reads() {
        let mut s = JpegSplitter::default();
        s.feed(&[0, 0xFF, 0xD8, 1, 2, 0xFF]);
        assert_eq!(s.next_picture(), None);
        s.feed(&[0xD9, 0xFF, 0xD8, 3, 0xFF, 0xD9]);
        assert_eq!(s.next_picture().unwrap(), [0xFF, 0xD8, 1, 2, 0xFF, 0xD9]);
        assert_eq!(s.next_picture().unwrap(), [0xFF, 0xD8, 3, 0xFF, 0xD9]);
        assert_eq!(s.next_picture(), None);
    }

    #[test]
    fn splits_the_same_way_one_byte_at_a_time() {
        let stream = [
            9, 0xFF, 0xD8, 7, 0xFF, 0, 0xFF, 0xD9, 0xFF, 0xD8, 0xFF, 0xD9,
        ];
        let mut s = JpegSplitter::default();
        let mut found = vec![];
        for b in stream {
            s.feed(&[b]);
            found.extend(s.next_picture());
        }
        assert_eq!(
            found,
            [
                vec![0xFF, 0xD8, 7, 0xFF, 0, 0xFF, 0xD9],
                vec![0xFF, 0xD8, 0xFF, 0xD9]
            ]
        );
    }

    #[test]
    fn keeps_nothing_of_a_stream_without_pictures() {
        let mut s = JpegSplitter::default();
        s.feed(&[1; 1000]);
        assert_eq!((s.next_picture(), s.pending()), (None, 0));
    }

    #[test]
    fn reads_padded_camera_rows() {
        // Two pixels and four bytes of padding per row.
        let bgra = [
            1, 2, 3, 0, 4, 5, 6, 0, 9, 9, 9, 9, 7, 8, 9, 0, 10, 11, 12, 0, 9, 9, 9, 9,
        ];
        let image = from_bgra(2, 2, 12, &bgra).unwrap();
        assert_eq!(image.into_raw(), [3, 2, 1, 6, 5, 4, 9, 8, 7, 12, 11, 10]);
        assert!(from_bgra(2, 3, 12, &bgra).is_none());
        assert!(from_bgra(2, 2, 7, &bgra).is_none());
    }

    #[test]
    fn broken_picture_is_skipped_and_the_stream_ends() {
        let rx = mjpeg(&[0xFF, 0xD8, 1, 2, 3, 0xFF, 0xD9][..]);
        assert_eq!(rx.recv().unwrap(), Err(SourceError::Skipped));
        assert!(rx.recv().is_err());
    }
}
