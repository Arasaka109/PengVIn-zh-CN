//! The player's own pictures for the phone: the files of a folder in the mods folder.

use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use image::{DynamicImage, ImageDecoder, ImageReader, Limits};

use super::Icon;

const FOLDER: &str = "phone-pictures";
const KINDS: [&str; 8] = ["png", "jpg", "jpeg", "webp", "bmp", "gif", "tif", "tiff"];
/// The most pictures offered.
const MOST: usize = 300;
/// The largest file, sides and decoded bytes that are read.
const MOST_BYTES: u64 = 64 << 20;
const MOST_SIDE: u32 = 16384;
const MOST_DECODED: u64 = 512 << 20;
/// What a larger picture is made smaller to: enough for the phone's screen, zoomed in.
const SIDE: u32 = 2048;

static PLACE: OnceLock<PathBuf> = OnceLock::new();

/// The mods folder is `mods`.
pub(super) fn start(mods: &Path) {
    let _ = PLACE.set(mods.join(FOLDER));
}

/// The folder as the player finds it: its name and that of the one it is in.
pub(super) fn place() -> String {
    let place = PLACE.get().map_or(Path::new(FOLDER), PathBuf::as_path);
    let within = place.parent().and_then(Path::file_name);
    let within = within.map(|name| format!("{}/", name.to_string_lossy()));
    format!("{}{FOLDER}", within.unwrap_or_default())
}

/// The names of the pictures there are now, in order. The folder is made when it is not there.
pub(super) fn list() -> Vec<String> {
    let Some(place) = PLACE.get() else {
        return Vec::new();
    };
    if let Err(why) = std::fs::create_dir_all(place) {
        tracing::warn!(%why, "phone: the pictures' folder cannot be made");
    }
    list_in(place)
}

fn list_in(place: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(place).into_iter().flatten().flatten();
    let mut names: Vec<String> = entries
        .filter(|entry| entry.path().is_file())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| {
            let kind = Path::new(name).extension().and_then(|e| e.to_str());
            kind.is_some_and(|kind| KINDS.iter().any(|k| kind.eq_ignore_ascii_case(k)))
        })
        .collect();
    names.sort_by_cached_key(|name| name.to_lowercase());
    names.truncate(MOST);
    names
}

/// The picture in the file `name`, upright and no larger than it is of use.
pub(super) fn picture(name: &str) -> Option<Icon> {
    let read = PLACE.get().ok_or("no folder".to_owned());
    read.and_then(|place| read_in(place, name))
        .inspect_err(|why| tracing::warn!(name, why, "phone: a picture cannot be shown"))
        .ok()
}

fn read_in(place: &Path, name: &str) -> Result<Icon, String> {
    let text = |why: &dyn std::fmt::Display| why.to_string();
    let mut parts = Path::new(name).components();
    // The name comes from a file the player can write in.
    if !matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(_)), None)
    ) {
        return Err("not a file's name".into());
    }
    let path = place.join(name);
    let about = std::fs::metadata(&path).map_err(|why| text(&why))?;
    if !about.is_file() || about.len() > MOST_BYTES {
        return Err(format!("not a file of up to {} MB", MOST_BYTES >> 20));
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MOST_SIDE);
    limits.max_image_height = Some(MOST_SIDE);
    limits.max_alloc = Some(MOST_DECODED);
    let mut reader = ImageReader::open(&path)
        .and_then(ImageReader::with_guessed_format)
        .map_err(|why| text(&why))?;
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|why| text(&why))?;
    let turned = decoder.orientation().map_err(|why| text(&why))?;
    let mut picture = DynamicImage::from_decoder(decoder).map_err(|why| text(&why))?;
    if picture.width().max(picture.height()) > SIDE {
        picture = picture.thumbnail(SIDE, SIDE);
    }
    picture.apply_orientation(turned);
    let picture = picture.into_rgba8();
    Ok(Icon {
        width: picture.width(),
        height: picture.height(),
        rgba: picture.into_raw(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pictures_are_offered_in_order() {
        let place = tempfile::tempdir().unwrap();
        for name in ["b.JPG", "A.png", "notes.txt", "c.webp", "png"] {
            std::fs::write(place.path().join(name), b"").unwrap();
        }
        std::fs::create_dir(place.path().join("d.png")).unwrap();
        assert_eq!(list_in(place.path()), ["A.png", "b.JPG", "c.webp"]);
        assert_eq!(list_in(&place.path().join("none")), [""; 0]);
    }

    #[test]
    fn a_picture_is_read_smaller_when_it_is_large() {
        let place = tempfile::tempdir().unwrap();
        let sizes = [
            ("small.png", (3, 2), (3, 2)),
            ("wide.png", (4096, 2), (2048, 1)),
        ];
        for (name, (width, height), want) in sizes {
            let made = image::RgbaImage::from_pixel(width, height, image::Rgba([9, 8, 7, 255]));
            made.save(place.path().join(name)).unwrap();
            let read = read_in(place.path(), name).unwrap();
            assert_eq!((read.width, read.height), want, "{name}");
            assert_eq!(read.rgba[..4], [9, 8, 7, 255], "{name}");
        }
    }

    #[test]
    fn what_is_no_picture_of_the_folder_s_is_refused() {
        let outer = tempfile::tempdir().unwrap();
        let place = outer.path().join("in");
        std::fs::create_dir(&place).unwrap();
        image::RgbaImage::new(1, 1)
            .save(outer.path().join("out.png"))
            .unwrap();
        std::fs::write(place.join("broken.png"), b"\x89PNG\r\n\x1a\nrest").unwrap();
        let out = outer.path().join("out.png");
        for name in [
            "../out.png",
            out.to_str().unwrap(),
            "",
            ".",
            "gone.png",
            "broken.png",
        ] {
            assert!(read_in(&place, name).is_err(), "{name:?}");
        }
    }
}
