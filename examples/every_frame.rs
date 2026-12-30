//! Prints the result for every frame of an MJPEG video, instead of stopping at the first
//! motion. Used by `compare/compare.py` to check this program against the Python one.

use roomwatch::detect::{Detector, Gray, place};

fn main() {
    let mut detector = Detector::new(0.005, 25, 2);
    for (i, frame) in roomwatch::source::mjpeg(std::io::stdin())
        .iter()
        .enumerate()
    {
        let frame = frame.expect("readable picture");
        let gray = Gray::from_rgb(
            frame.width() as usize,
            frame.height() as usize,
            frame.as_raw(),
        );
        if let Some(m) = detector.push(gray.prepare()) {
            println!("{i} {:.4} {}", m.ratio, place(m.center));
        }
    }
}
