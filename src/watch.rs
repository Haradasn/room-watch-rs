//! The waiting itself: takes frames from a source until there is motion or time runs out.

use crate::detect::{Detector, Gray, place};
use crate::shot::{self, Rotation};
use crate::source::{Item, SourceError};
use image::RgbImage;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Mean brightness (0-255) below which a picture is reported as too dark to read.
const DARK_LEVEL: f64 = 18.0;
/// This many lost frames in a row means that the source is broken.
const MAX_SKIPPED: u32 = 50;

/// What happened. Printed as one line of JSON.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum Event {
    Motion {
        frame: PathBuf,
        ratio: f64,
        r#where: String,
        dark: bool,
        waited_s: f64,
    },
    Snapshot {
        frame: PathBuf,
        dark: bool,
    },
    Timeout {
        waited_s: f64,
    },
    /// The video was over before anything moved (only with a recorded or piped video).
    Ended {
        waited_s: f64,
    },
}

#[derive(Debug, Clone)]
pub struct Options {
    pub rotate: Rotation,
    /// Share of the picture that must change to count as motion.
    pub threshold: f64,
    /// Brightness change (0-255) for one pixel to count as changed.
    pub pixel_delta: u8,
    /// Motion must show in this many comparisons in a row.
    pub confirm: u32,
    pub timeout: Duration,
    /// Motion is ignored for this long at the start.
    pub cooldown: Duration,
    /// Frames are thrown away for this long first, while the camera adjusts its exposure.
    pub warmup: Duration,
    /// Time between motion and the picture that is kept.
    pub settle: Duration,
    /// Shortest time between two compared frames. At 30 frames a second, neighbouring frames
    /// hardly differ, so slow movement would be missed.
    pub interval: Duration,
    pub width: u32,
}

struct Frames {
    source: Receiver<Item>,
    rotate: Rotation,
}

enum Next {
    Frame(RgbImage),
    TimeUp,
    Ended,
}

impl Frames {
    /// The next readable frame, unless `deadline` comes first.
    fn next(&self, deadline: Instant) -> Result<Next, String> {
        let mut skipped = 0;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.source.recv_timeout(left) {
                Ok(Ok(frame)) => return Ok(Next::Frame(self.rotate.apply(frame))),
                Ok(Err(SourceError::Fatal(message))) => return Err(message),
                Ok(Err(SourceError::Skipped)) => {
                    skipped += 1;
                    if skipped > MAX_SKIPPED {
                        return Err("The camera stopped returning pictures.".into());
                    }
                }
                Err(RecvTimeoutError::Timeout) => return Ok(Next::TimeUp),
                Err(RecvTimeoutError::Disconnected) => return Ok(Next::Ended),
            }
        }
    }

    /// Throws frames away for `time`; returns the last one, if any.
    fn drain(&self, time: Duration) -> Result<Option<RgbImage>, String> {
        let deadline = Instant::now() + time;
        let mut last = None;
        while Instant::now() < deadline {
            match self.next(deadline)? {
                Next::Frame(frame) => last = Some(frame),
                Next::TimeUp | Next::Ended => break,
            }
        }
        Ok(last)
    }
}

fn is_dark(frame: &RgbImage) -> bool {
    gray(frame).mean() < DARK_LEVEL
}

fn gray(frame: &RgbImage) -> Gray {
    Gray::from_rgb(
        frame.width() as usize,
        frame.height() as usize,
        frame.as_raw(),
    )
}

fn keep(frame: &RgbImage, width: u32) -> Result<PathBuf, String> {
    shot::save(frame, width).map_err(|e| format!("The frame could not be saved: {e}"))
}

fn tenths(d: Duration) -> f64 {
    (d.as_secs_f64() * 10.0).round() / 10.0
}

/// Saves one frame right away.
pub fn snapshot(source: Receiver<Item>, o: &Options) -> Result<Event, String> {
    let frames = Frames {
        source,
        rotate: o.rotate,
    };
    let warm = frames.drain(o.warmup)?;
    let frame = match frames.next(Instant::now() + o.timeout)? {
        Next::Frame(frame) => frame,
        Next::TimeUp | Next::Ended => warm.ok_or("The camera returned no picture.")?,
    };
    Ok(Event::Snapshot {
        dark: is_dark(&frame),
        frame: keep(&frame, o.width)?,
    })
}

/// Waits for motion and saves one frame of it.
pub fn motion(source: Receiver<Item>, o: &Options) -> Result<Event, String> {
    let frames = Frames {
        source,
        rotate: o.rotate,
    };
    frames.drain(o.warmup)?;

    let begin = Instant::now();
    let deadline = begin + o.timeout;
    let mut detector = Detector::new(o.threshold, o.pixel_delta, o.confirm);
    let mut seen_any = false;
    loop {
        let frame = match frames.next(deadline)? {
            Next::Frame(frame) => frame,
            // A camera that opens but never sends a picture is a fault, not a quiet room.
            Next::TimeUp | Next::Ended if !seen_any => {
                return Err("No picture arrived.".into());
            }
            Next::TimeUp => {
                return Ok(Event::Timeout {
                    waited_s: tenths(begin.elapsed()),
                });
            }
            Next::Ended => {
                return Ok(Event::Ended {
                    waited_s: tenths(begin.elapsed()),
                });
            }
        };
        seen_any = true;
        let compared = Instant::now();
        let small = gray(&frame).prepare();
        if begin.elapsed() < o.cooldown {
            detector.rebase(small);
        } else if let Some(m) = detector.push(small) {
            let frame = frames.drain(o.settle)?.unwrap_or(frame);
            return Ok(Event::Motion {
                dark: is_dark(&frame),
                frame: keep(&frame, o.width)?,
                ratio: (m.ratio * 10_000.0).round() / 10_000.0,
                r#where: place(m.center),
                waited_s: tenths(begin.elapsed()),
            });
        }
        // Whatever arrived while waiting here is stale, so read past it.
        if !o.interval.is_zero() {
            let next = (compared + o.interval).min(deadline);
            frames.drain(next.saturating_duration_since(Instant::now()))?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;
    use std::thread;

    fn options() -> Options {
        Options {
            rotate: Rotation::None,
            threshold: 0.005,
            pixel_delta: 25,
            confirm: 2,
            timeout: Duration::from_secs(20),
            cooldown: Duration::ZERO,
            warmup: Duration::ZERO,
            settle: Duration::ZERO,
            interval: Duration::ZERO,
            width: 640,
        }
    }

    /// A grey room, with a bright box at `x` if given.
    fn room(x: Option<u32>) -> RgbImage {
        RgbImage::from_fn(320, 180, |px, py| {
            let inside = x.is_some_and(|x| (x..x + 50).contains(&px) && (100..160).contains(&py));
            image::Rgb([if inside { 220 } else { 60 }; 3])
        })
    }

    fn play(items: Vec<Item>) -> Receiver<Item> {
        let (tx, rx) = sync_channel(1);
        thread::spawn(move || items.into_iter().all(|i| tx.send(i).is_ok()));
        rx
    }

    fn moving() -> Vec<Item> {
        [None, None, Some(10), Some(40), Some(70), Some(100)]
            .map(|x| Ok(room(x)))
            .into()
    }

    #[test]
    fn reports_motion_and_keeps_one_picture() {
        let Event::Motion {
            frame,
            r#where,
            dark,
            ratio,
            ..
        } = motion(play(moving()), &options()).unwrap()
        else {
            panic!("no motion")
        };
        assert_eq!((r#where.as_str(), dark), ("bottom-left", false));
        assert!(ratio > 0.005);
        assert_eq!(image::image_dimensions(&frame).unwrap(), (320, 180));
        shot::delete(&frame).unwrap();
    }

    #[test]
    fn cooldown_ignores_motion_and_then_starts_fresh() {
        let o = Options {
            cooldown: Duration::from_secs(10),
            ..options()
        };
        assert!(matches!(
            motion(play(moving()), &o),
            Ok(Event::Ended { .. })
        ));
    }

    #[test]
    fn quiet_room_times_out_even_if_the_source_hangs() {
        let (tx, rx) = sync_channel(4);
        tx.send(Ok(room(None))).unwrap(); // then nothing, but the channel stays open
        let o = Options {
            timeout: Duration::from_millis(100),
            ..options()
        };
        assert!(matches!(motion(rx, &o), Ok(Event::Timeout { .. })));
    }

    #[test]
    fn a_source_without_any_picture_is_an_error() {
        assert!(motion(play(vec![]), &options()).is_err());
        assert!(snapshot(play(vec![]), &options()).is_err());
    }

    #[test]
    fn lost_frames_are_tolerated_up_to_a_point() {
        let mut items = vec![Err(SourceError::Skipped); 10];
        items.extend(moving());
        let Ok(Event::Motion { frame, .. }) = motion(play(items), &options()) else {
            panic!("no motion")
        };
        shot::delete(&frame).unwrap();
        assert!(motion(play(vec![Err(SourceError::Skipped); 60]), &options()).is_err());
    }

    #[test]
    fn camera_errors_reach_the_user() {
        let source = play(vec![Err(SourceError::Fatal(
            "Camera 3 could not be opened".into(),
        ))]);
        assert_eq!(
            motion(source, &options()),
            Err("Camera 3 could not be opened".into())
        );
    }

    #[test]
    fn dark_snapshot_is_marked() {
        let black = RgbImage::new(320, 180);
        let Ok(Event::Snapshot { frame, dark }) = snapshot(play(vec![Ok(black)]), &options())
        else {
            panic!("no snapshot")
        };
        assert!(dark);
        shot::delete(&frame).unwrap();
    }

    #[test]
    fn json_has_the_shape_that_room_watch_reads() {
        let event = Event::Motion {
            frame: "/tmp/roomwatch-1.jpg".into(),
            ratio: 0.031,
            r#where: "middle-left".into(),
            dark: false,
            waited_s: 42.1,
        };
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"event":"motion","frame":"/tmp/roomwatch-1.jpg","ratio":0.031,"where":"middle-left","dark":false,"waited_s":42.1}"#
        );
    }
}
