//! The one picture that is kept: written to a private temp file, and deleted on request.

use image::RgbImage;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::{self, FilterType};
use std::io;
use std::path::{Path, PathBuf};

const PREFIX: &str = "roomwatch-";
const SUFFIX: &str = ".jpg";
const QUALITY: u8 = 75;

/// Clockwise turn applied to every frame, for cameras that are mounted sideways.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Rotation {
    #[default]
    #[value(name = "0")]
    None,
    #[value(name = "90")]
    Quarter,
    #[value(name = "180")]
    Half,
    #[value(name = "270")]
    ThreeQuarters,
}

impl Rotation {
    pub fn apply(self, frame: RgbImage) -> RgbImage {
        match self {
            Self::None => frame,
            Self::Quarter => imageops::rotate90(&frame),
            Self::Half => imageops::rotate180(&frame),
            Self::ThreeQuarters => imageops::rotate270(&frame),
        }
    }
}

/// Saves `frame`, at most `max_width` wide, as a JPEG in the temp folder.
/// On Unix the file is created so that only its owner can read it.
pub fn save(frame: &RgbImage, max_width: u32) -> io::Result<PathBuf> {
    let (w, h) = frame.dimensions();
    let resized = (w > max_width).then(|| {
        let height = (u64::from(h) * u64::from(max_width) / u64::from(w)).max(1) as u32;
        imageops::resize(frame, max_width, height, FilterType::Triangle)
    });
    let mut file = tempfile::Builder::new()
        .prefix(PREFIX)
        .suffix(SUFFIX)
        .tempfile()?;
    JpegEncoder::new_with_quality(io::BufWriter::new(&mut file), QUALITY)
        .encode_image(resized.as_ref().unwrap_or(frame))
        .map_err(io::Error::other)?;
    let (_, path) = file.keep().map_err(|e| e.error)?;
    Ok(path)
}

/// Deletes a picture that [`save`] made. Refuses every other path, so that a confused
/// caller (or an AI agent) cannot use this to remove something else.
/// A picture that is already gone counts as deleted.
pub fn delete(path: &Path) -> io::Result<PathBuf> {
    let refused = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Only frames saved by roomwatch can be deleted.",
        )
    };
    let real = match path.canonicalize() {
        Ok(real) => real,
        // Already gone: resolve the folder instead.
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let folder = path
                .parent()
                .and_then(|p| p.canonicalize().ok())
                .ok_or_else(refused)?;
            folder.join(path.file_name().ok_or_else(refused)?)
        }
        Err(e) => return Err(e),
    };
    let ours = real
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with(PREFIX) && n.ends_with(SUFFIX));
    if !ours || real.parent() != Some(std::env::temp_dir().canonicalize()?.as_path()) {
        return Err(refused());
    }
    match std::fs::remove_file(&real) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(real),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(w: u32, h: u32) -> RgbImage {
        RgbImage::from_fn(w, h, |x, _| image::Rgb([(x % 256) as u8, 90, 40]))
    }

    #[test]
    fn saves_small_private_jpeg_and_deletes_it() {
        let path = save(&picture(1280, 720), 640).unwrap();
        assert_eq!(image::image_dimensions(&path).unwrap(), (640, 360));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        delete(&path).unwrap();
        assert!(!path.exists());
        delete(&path).unwrap(); // a second time is fine
    }

    #[test]
    fn never_enlarges() {
        let path = save(&picture(100, 50), 640).unwrap();
        assert_eq!(image::image_dimensions(&path).unwrap(), (100, 50));
        delete(&path).unwrap();
    }

    #[test]
    fn refuses_to_delete_anything_else() {
        let dir = tempfile::tempdir().unwrap();
        let same_name = dir.path().join("roomwatch-abc.jpg"); // right name, wrong folder
        std::fs::write(&same_name, "x").unwrap();
        let other = tempfile::Builder::new()
            .prefix("notes-")
            .suffix(".jpg")
            .tempfile()
            .unwrap();
        for path in [
            same_name.as_path(),
            other.path(),
            Path::new("/"),
            Path::new(""),
        ] {
            assert!(delete(path).is_err(), "{path:?}");
        }
        assert!(same_name.exists() && other.path().exists());
    }

    #[cfg(unix)]
    #[test]
    fn does_not_follow_a_link_out_of_the_temp_folder() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("precious.jpg");
        std::fs::write(&target, "x").unwrap();
        let link = std::env::temp_dir().join(format!("roomwatch-link-{}.jpg", std::process::id()));
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let result = delete(&link);
        std::fs::remove_file(&link).unwrap();
        assert!(result.is_err() && target.exists());
    }

    #[test]
    fn turns_clockwise() {
        let mut p = picture(4, 2);
        p.put_pixel(0, 0, image::Rgb([255, 0, 0])); // top left
        let turned = Rotation::Quarter.apply(p);
        assert_eq!(turned.dimensions(), (2, 4));
        assert_eq!(turned.get_pixel(1, 0).0, [255, 0, 0]); // now top right
    }
}
