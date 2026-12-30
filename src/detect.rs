//! Motion detection by frame differencing, matching `scripts/watch.py` of room-watch.

pub const WORK_WIDTH: usize = 320;
const KERNEL: usize = 21;

/// A small blurred grayscale picture used only for comparing frames.
#[derive(Clone, Debug, PartialEq)]
pub struct Gray {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

/// How much changed between two frames, and where.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    /// Share of the picture that changed, 0..=1.
    pub ratio: f64,
    /// Centre of the change, 0..=1 on both axes.
    pub center: (f64, f64),
}

impl Gray {
    /// BT.601 luma, the weights OpenCV uses.
    pub fn from_rgb(width: usize, height: usize, rgb: &[u8]) -> Self {
        assert_eq!(rgb.len(), width * height * 3, "rgb buffer size");
        let data = rgb
            .as_chunks::<3>()
            .0
            .iter()
            .map(|p| {
                let y = 299 * u32::from(p[0]) + 587 * u32::from(p[1]) + 114 * u32::from(p[2]);
                ((y + 500) / 1000) as u8
            })
            .collect();
        Self {
            width,
            height,
            data,
        }
    }

    pub fn mean(&self) -> f64 {
        self.data.iter().map(|&v| u64::from(v)).sum::<u64>() as f64 / self.data.len() as f64
    }

    /// Shrinks to `WORK_WIDTH` (never enlarges) and blurs away sensor noise.
    pub fn prepare(&self) -> Self {
        self.shrink(WORK_WIDTH).blur()
    }

    fn shrink(&self, width: usize) -> Self {
        if self.width <= width {
            return self.clone();
        }
        let height = self.height * width / self.width;
        let (sx, sy) = (
            self.width as f32 / width as f32,
            self.height as f32 / height as f32,
        );
        // Bilinear with half-pixel centres.
        let axis = |i: usize, scale: f32, len: usize| {
            let p = ((i as f32 + 0.5) * scale - 0.5).max(0.0);
            let a = (p as usize).min(len - 1);
            (a, (a + 1).min(len - 1), p - a as f32)
        };
        let xs: Vec<_> = (0..width).map(|x| axis(x, sx, self.width)).collect();
        let mut data = Vec::with_capacity(width * height);
        for y in 0..height {
            let (y0, y1, fy) = axis(y, sy, self.height);
            let (r0, r1) = (&self.data[y0 * self.width..], &self.data[y1 * self.width..]);
            for &(x0, x1, fx) in &xs {
                let top = f32::from(r0[x0]) * (1.0 - fx) + f32::from(r0[x1]) * fx;
                let bottom = f32::from(r1[x0]) * (1.0 - fx) + f32::from(r1[x1]) * fx;
                data.push((top * (1.0 - fy) + bottom * fy).round() as u8);
            }
        }
        Self {
            width,
            height,
            data,
        }
    }

    /// Separable 21x21 Gaussian, with the sigma OpenCV derives from that size (3.5).
    fn blur(&self) -> Self {
        let half = KERNEL as isize / 2;
        let sigma = 0.3 * ((KERNEL as f32 - 1.0) * 0.5 - 1.0) + 0.8;
        let mut kernel: Vec<f32> = (-half..=half)
            .map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp())
            .collect();
        let sum: f32 = kernel.iter().sum();
        kernel.iter_mut().for_each(|k| *k /= sum);

        let (w, h) = (self.width, self.height);
        // Mirror at the edges without repeating the edge pixel.
        let mirror = |i: isize, len: usize| {
            let last = len as isize - 1;
            if last == 0 {
                return 0;
            }
            let m = i.rem_euclid(2 * last);
            (if m > last { 2 * last - m } else { m }) as usize
        };
        let mut rows = vec![0f32; w * h];
        let mut padded = vec![0f32; w + KERNEL - 1];
        for y in 0..h {
            let src = &self.data[y * w..(y + 1) * w];
            for (i, p) in padded.iter_mut().enumerate() {
                *p = f32::from(src[mirror(i as isize - half, w)]);
            }
            for (out, win) in rows[y * w..(y + 1) * w]
                .iter_mut()
                .zip(padded.windows(KERNEL))
            {
                *out = win.iter().zip(&kernel).map(|(a, k)| a * k).sum();
            }
        }
        let mut data = Vec::with_capacity(w * h);
        let mut acc = vec![0f32; w];
        for y in 0..h {
            acc.fill(0.0);
            for (i, k) in kernel.iter().enumerate() {
                let r = mirror(y as isize + i as isize - half, h);
                for (a, v) in acc.iter_mut().zip(&rows[r * w..(r + 1) * w]) {
                    *a += v * k;
                }
            }
            data.extend(acc.iter().map(|v| v.round() as u8));
        }
        Self {
            width: w,
            height: h,
            data,
        }
    }
}

/// Compares two prepared frames. `None` if their sizes differ.
pub fn motion(prev: &Gray, next: &Gray, pixel_delta: u8) -> Option<Motion> {
    if (prev.width, prev.height) != (next.width, next.height) {
        return None;
    }
    let (mut n, mut sx, mut sy) = (0u64, 0u64, 0u64);
    for (i, (a, b)) in prev.data.iter().zip(&next.data).enumerate() {
        if a.abs_diff(*b) > pixel_delta {
            n += 1;
            sx += (i % next.width) as u64;
            sy += (i / next.width) as u64;
        }
    }
    let center = if n == 0 {
        (0.5, 0.5)
    } else {
        (
            sx as f64 / n as f64 / next.width as f64,
            sy as f64 / n as f64 / next.height as f64,
        )
    };
    Some(Motion {
        ratio: n as f64 / next.data.len() as f64,
        center,
    })
}

/// "middle-left", "top-center" and so on.
pub fn place((cx, cy): (f64, f64)) -> String {
    let pick = |v: f64, lo, hi, mid| {
        if v < 0.33 {
            lo
        } else if v > 0.67 {
            hi
        } else {
            mid
        }
    };
    format!(
        "{}-{}",
        pick(cy, "top", "bottom", "middle"),
        pick(cx, "left", "right", "center")
    )
}

/// Fires once motion has been seen in `confirm` frames in a row.
pub struct Detector {
    pub threshold: f64,
    pub pixel_delta: u8,
    pub confirm: u32,
    prev: Option<Gray>,
    streak: u32,
}

impl Detector {
    pub fn new(threshold: f64, pixel_delta: u8, confirm: u32) -> Self {
        Self {
            threshold,
            pixel_delta,
            confirm,
            prev: None,
            streak: 0,
        }
    }

    /// Takes `frame` as the new baseline without looking for motion.
    pub fn rebase(&mut self, frame: Gray) {
        self.prev = Some(frame);
        self.streak = 0;
    }

    pub fn push(&mut self, frame: Gray) -> Option<Motion> {
        // The last frame is the baseline, so slow changes in light are followed.
        let seen = self
            .prev
            .as_ref()
            .and_then(|p| motion(p, &frame, self.pixel_delta));
        self.prev = Some(frame);
        match seen {
            Some(m) if m.ratio >= self.threshold => self.streak += 1,
            _ => self.streak = 0,
        }
        seen.filter(|_| self.streak >= self.confirm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(v: u8) -> Gray {
        Gray {
            width: 320,
            height: 180,
            data: vec![v; 320 * 180],
        }
    }
    fn with_box(v: u8, x0: usize, y0: usize, size: usize) -> Gray {
        let mut g = flat(50);
        for y in y0..y0 + size {
            g.data[y * 320 + x0..y * 320 + x0 + size].fill(v);
        }
        g
    }

    #[test]
    fn still_picture_has_no_motion() {
        let m = motion(&flat(80), &flat(80), 25).unwrap();
        assert_eq!((m.ratio, m.center), (0.0, (0.5, 0.5)));
    }
    #[test]
    fn slow_light_change_is_ignored() {
        let mut d = Detector::new(0.005, 25, 2);
        assert!((0..200u8).all(|v| d.push(flat(v)).is_none()));
    }
    #[test]
    fn needs_two_frames_in_a_row() {
        let mut d = Detector::new(0.005, 25, 2);
        d.push(flat(50));
        assert!(d.push(with_box(200, 10, 20, 40)).is_none());
        assert!(d.push(with_box(200, 60, 20, 40)).is_some());
    }
    #[test]
    fn one_flash_resets() {
        let mut d = Detector::new(0.005, 25, 3);
        d.push(flat(50));
        d.push(with_box(200, 10, 20, 40)); // 1
        assert!(d.push(flat(50)).is_none()); // 2
        assert!(d.push(flat(50)).is_none()); // reset
        assert!(d.push(with_box(200, 10, 20, 40)).is_none());
    }
    #[test]
    fn names_the_place() {
        let m = motion(&flat(50), &with_box(200, 5, 5, 40), 25).unwrap();
        assert_eq!(place(m.center), "top-left");
        let m = motion(&flat(50), &with_box(200, 270, 130, 40), 25).unwrap();
        assert_eq!(place(m.center), "bottom-right");
    }
    #[test]
    fn size_change_is_not_motion() {
        let small = Gray {
            width: 2,
            height: 2,
            data: vec![0; 4],
        };
        assert!(motion(&flat(1), &small, 25).is_none());
    }
}
