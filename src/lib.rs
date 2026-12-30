//! Waits until something moves in a video, then keeps exactly one frame of it.
//!
//! [`detect`] compares frames, [`source`] provides them (webcam or MJPEG stream),
//! [`shot`] saves and deletes the one picture that is kept, and [`watch`] ties them together.

pub mod detect;
pub mod shot;
pub mod source;
pub mod watch;
