//! The pictures that can be behind a folder or the phone's home screen: the title's own, read from
//! its store of UI pictures, and the player's.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use image::imageops::{self, FilterType};
use image::{ImageBuffer, Rgba, RgbaImage};
use pengvin_formats::ttpf::{self, Store};

use super::draw::GROUND;
use super::lock;
use super::places::View;
use super::{Icon, files};

/// Where the store is in the title's folder.
const STORE: [&str; 4] = ["data", "ttdb", "ui", "ttdb_ui.ttpf"];
/// The title numbers them from 1.
const MOST: u32 = 99;

static FOLDER: OnceLock<PathBuf> = OnceLock::new();
static SHELF: OnceLock<Option<Shelf>> = OnceLock::new();

/// The most small pictures kept: a few pages of them.
const MOST_SMALL: usize = 48;

/// The title's backgrounds.
pub(super) struct Shelf {
    store: Store<File>,
    pub names: Vec<String>,
}

/// A picture, wherever it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Behind {
    /// The title's, by its key.
    Title(u64),
    /// The player's, by its file.
    File(String),
}

/// The title's folder is `title`.
pub(super) fn start(title: &Path) {
    let _ = FOLDER.set(title.to_owned());
}

/// The title's backgrounds, found at the first call since [`start`]; none before it, or when the
/// store cannot be read.
pub(super) fn shelf() -> Option<&'static Shelf> {
    shelf_of(&FOLDER, &SHELF)
}

fn shelf_of<'a>(
    folder: &OnceLock<PathBuf>,
    shelf: &'a OnceLock<Option<Shelf>>,
) -> Option<&'a Shelf> {
    // The folder is first drawn as apps are added, which can be before the title's is known.
    let title = folder.get()?;
    let find = || {
        let found = Shelf::open(title);
        match &found {
            Ok(shelf) => {
                tracing::info!(count = shelf.names.len(), "phone: backgrounds found");
            }
            Err(why) => tracing::warn!(why, "phone: the title's backgrounds are not there"),
        }
        found.ok()
    };
    shelf.get_or_init(find).as_ref()
}

/// The file at `parts` in `folder`, whatever the case of its names.
fn file_in(folder: &Path, parts: &[&str]) -> Option<PathBuf> {
    parts.iter().try_fold(folder.to_owned(), |at, part| {
        let exact = at.join(part);
        if exact.exists() {
            return Some(exact);
        }
        let mut entries = std::fs::read_dir(&at).ok()?.flatten();
        entries
            .find(|e| e.file_name().eq_ignore_ascii_case(part))
            .map(|e| e.path())
    })
}

impl Shelf {
    fn open(title: &Path) -> Result<Self, String> {
        let path = file_in(title, &STORE).ok_or("no such file")?;
        let file = File::open(path).map_err(|why| why.to_string())?;
        let store = Store::open(file).map_err(|why| why.to_string())?;
        let names = (1..=MOST)
            .map(|n| format!("phone_home_background_{n:02}"))
            .filter(|name| store.reads(ttpf::name_hash(name)))
            .collect();
        Ok(Self { store, names })
    }

    /// The name to keep the picture of `key` by when it can be a background but is not among
    /// [`Shelf::names`]: the title has at least one that is not numbered like them.
    pub(super) fn other(&self, key: u64) -> Option<String> {
        let (width, height) = self.store.size(key)?;
        let known = self.names.iter().any(|name| key_of(name) == key);
        let fits = height >= 512 && height > width && self.store.reads(key);
        (!known && fits).then(|| format!("{key:#x}"))
    }

    fn picture(&self, key: u64) -> Result<Icon, ttpf::Error> {
        self.store.picture(key).map(|p| Icon {
            width: p.width,
            height: p.height,
            rgba: p.rgba,
        })
    }
}

/// The key of the title's picture `name`, which is the key itself for one that has no name.
pub(super) fn key_of(name: &str) -> u64 {
    let key = name.strip_prefix("0x");
    let key = key.and_then(|key| u64::from_str_radix(key, 16).ok());
    key.unwrap_or_else(|| ttpf::name_hash(name))
}

/// The whole picture, read now; the last one read is kept.
pub(super) fn source(behind: &Behind) -> Option<Arc<Icon>> {
    let mut last = lock(&LAST);
    if let Some((_, picture)) = last.as_ref().filter(|(of, _)| of == behind) {
        return picture.clone();
    }
    *last = None;
    let picture = match behind {
        Behind::Title(key) => title(*key),
        Behind::File(name) => files::picture(name),
    };
    let picture = picture.map(Arc::new);
    *last = Some((behind.clone(), picture.clone()));
    picture
}

/// The title's picture of `key`.
pub(super) fn title(key: u64) -> Option<Icon> {
    let warn = |why: &ttpf::Error| {
        tracing::warn!(key = format_args!("{key:#x}"), %why, "phone: a picture of the title's cannot be shown");
    };
    shelf()?.picture(key).inspect_err(warn).ok()
}

type Made = (Behind, Option<Arc<Icon>>);
/// The last picture read whole, and the small ones, the latest last.
static LAST: Mutex<Option<Made>> = Mutex::new(None);
static SMALL: Mutex<Vec<Made>> = Mutex::new(Vec::new());

/// The small picture of `behind`; `None` while [`make_small`] has not made it.
pub(super) fn small(behind: &Behind) -> Option<Option<Arc<Icon>>> {
    let small = lock(&SMALL);
    let found = small.iter().find(|(of, _)| of == behind);
    found.map(|(_, icon)| icon.clone())
}

pub(super) fn make_small(behind: &Behind, size: (u32, u32)) {
    let made = source(behind).map(|p| Arc::new(backdrop(&p, size, View::default())));
    let mut small = lock(&SMALL);
    if small.len() >= MOST_SMALL {
        small.remove(0);
    }
    small.push((behind.clone(), made));
}

/// Forgets the player's files, which can have changed.
pub(super) fn forget_files() {
    let file = |(of, _): &Made| matches!(of, Behind::File(_));
    let mut small = lock(&SMALL);
    small.retain(|made| !file(made));
    drop(small);
    let mut last = lock(&LAST);
    last.take_if(|made| file(made));
}

/// The part `view` of `picture`, scaled to fill `size`; zoomed out past its sides, all of it with
/// nothing round it.
pub(super) fn cover(picture: &Icon, size: (u32, u32), view: View) -> Icon {
    let (width, height) = size;
    let from = (picture.width, picture.height);
    let mut made = RgbaImage::new(width, height);
    let whole = ImageBuffer::<Rgba<u8>, &[u8]>::from_raw(from.0, from.1, &picture.rgba);
    if let Some(whole) = whole {
        let part =
            |side: u32, by: u32, over: u32| u64::from(side) * u64::from(by) / u64::from(over);
        // Of a side of the picture and of the place: how much is seen, from where, and how large.
        // The most of the picture that has the shape of `size` is what no zoom shows.
        let fit = |side: u32, most: u64, place: u32, at: u8| {
            let zoom = u64::from(view.zoom.max(View::LEAST));
            let wanted = u64::from(side).min(most).max(1) * 100 / zoom;
            let wanted = wanted.max(1);
            let seen = wanted.min(side.into()) as u32;
            let large = (u64::from(place) * u64::from(seen) / wanted).max(1) as u32;
            let from = part(side - seen, at.into(), 100) as u32;
            (seen, from, large, part(place - large, at.into(), 100))
        };
        let (seen_x, x, large_x, left) = fit(from.0, part(from.1, width, height), width, view.x);
        let (seen_y, y, large_y, top) = fit(from.1, part(from.0, height, width), height, view.y);
        let cut = imageops::crop_imm(&whole, x, y, seen_x, seen_y);
        let scaled = imageops::resize(&*cut, large_x, large_y, FilterType::Triangle);
        imageops::replace(&mut made, &scaled, left as i64, top as i64);
    }
    Icon {
        width,
        height,
        rgba: made.into_raw(),
    }
}

/// The same with the color of the picture's edge where there is nothing of it.
pub(super) fn backdrop(picture: &Icon, size: (u32, u32), view: View) -> Icon {
    let ground = edge(picture);
    let mut made = cover(picture, size, view);
    for [rgb @ .., a] in made.rgba.as_chunks_mut::<4>().0 {
        let over = u32::from(std::mem::replace(a, 255));
        for (c, ground) in rgb.iter_mut().zip(ground) {
            *c = ((u32::from(*c) * over + u32::from(ground) * (255 - over)) / 255) as u8;
        }
    }
    made
}

/// The color the edge of `picture` has on the whole, the windows' own when it is mostly clear.
fn edge(picture: &Icon) -> [u8; 3] {
    let (width, height) = (picture.width as usize, picture.height as usize);
    let (mut sum, mut all, mut count) = ([0u64; 3], 0, 0);
    for (i, &[r, g, b, a]) in picture.rgba.as_chunks::<4>().0.iter().enumerate() {
        let (x, y) = (i % width, i / width);
        if x == 0 || y == 0 || x + 1 == width || y + 1 == height {
            for (sum, c) in sum.iter_mut().zip([r, g, b]) {
                *sum += u64::from(c) * u64::from(a);
            }
            all += u64::from(a);
            count += 255;
        }
    }
    if all * 2 <= count {
        return GROUND;
    }
    sum.map(|sum| (sum / all) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_fills_the_place_with_the_part_chosen() {
        // Three bands of color, across or down.
        let bands = |width: u32, height: u32, across: bool| Icon {
            width,
            height,
            rgba: (0..width * height)
                .flat_map(|i| {
                    let (x, y) = (i % width, i / width);
                    let at = if across {
                        x * 3 / width
                    } else {
                        y * 3 / height
                    };
                    [at as u8 * 100, 0, 0, 255]
                })
                .collect(),
        };
        let view = |zoom, x, y| View { zoom, x, y };
        // The picture, the size, the part, and the band that shows.
        let cases = [
            (
                "tall into square",
                bands(30, 90, false),
                (12, 12),
                view(100, 50, 50),
                1,
            ),
            (
                "wide into square",
                bands(90, 30, true),
                (12, 12),
                view(100, 50, 50),
                1,
            ),
            (
                "wide into tall",
                bands(90, 30, true),
                (10, 20),
                view(100, 50, 50),
                1,
            ),
            (
                "its top",
                bands(30, 90, false),
                (12, 12),
                view(100, 50, 0),
                0,
            ),
            (
                "its right",
                bands(90, 30, true),
                (12, 12),
                view(100, 100, 0),
                2,
            ),
            (
                "no room to move",
                bands(30, 90, false),
                (12, 12),
                view(100, 100, 50),
                1,
            ),
            (
                "zoomed into a corner",
                bands(30, 30, true),
                (12, 12),
                view(300, 100, 0),
                2,
            ),
        ];
        for (name, picture, size, view, band) in cases {
            let made = cover(&picture, size, view);
            assert_eq!((made.width, made.height), size, "{name}");
            assert_eq!(made.rgba.len(), (size.0 * size.1 * 4) as usize, "{name}");
            let shown = made
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p == &[band * 100, 0, 0, 255]);
            assert!(shown, "{name}: only band {band} shows");
        }
        let same = bands(30, 90, false);
        assert_eq!(cover(&same, (30, 90), View::default()).rgba, same.rgba);
    }

    #[test]
    fn a_picture_zoomed_out_shows_whole_where_it_is_put() {
        const RED: [u8; 4] = [200, 0, 0, 255];
        let red = Icon {
            width: 20,
            height: 10,
            rgba: RED.repeat(200),
        };
        // The size, the part, and the place of the picture: from its left and top to its end.
        let cases = [
            ("in the middle", (40, 80), (20, 50, 50), (4, 32, 36, 48)),
            ("at the top left", (40, 80), (20, 0, 0), (0, 0, 32, 16)),
            (
                "at the bottom right",
                (40, 80),
                (20, 100, 100),
                (8, 64, 40, 80),
            ),
            (
                "less far: bars over and under",
                (40, 80),
                (50, 50, 50),
                (0, 20, 40, 60),
            ),
        ];
        for (name, size, (zoom, x, y), (left, top, right, bottom)) in cases {
            let made = cover(&red, size, View { zoom, x, y });
            for (i, pixel) in made.rgba.as_chunks::<4>().0.iter().enumerate() {
                let (x, y) = (i as u32 % size.0, i as u32 / size.0);
                let inside = (left..right).contains(&x) && (top..bottom).contains(&y);
                let want = if inside { RED } else { [0; 4] };
                assert_eq!(*pixel, want, "{name}: at {x}, {y}");
            }
        }
    }

    #[test]
    fn round_a_picture_is_the_color_of_its_edge() {
        // A dot of green on `ground`.
        let picture = |ground: [u8; 4]| Icon {
            width: 5,
            height: 5,
            rgba: (0..25)
                .flat_map(|i| if i == 12 { [0, 255, 0, 255] } else { ground })
                .collect(),
        };
        let [r, g, b] = GROUND;
        let view = View {
            zoom: 20,
            ..View::default()
        };
        for (name, ground, want) in [
            ("a plain one", [200, 10, 60, 255], [200, 10, 60, 255]),
            ("a clear one", [9, 9, 9, 0], [r, g, b, 255]),
        ] {
            let made = backdrop(&picture(ground), (25, 25), view);
            let pixel = |x: usize, y: usize| made.rgba.as_chunks::<4>().0[y * 25 + x];
            assert_eq!(pixel(0, 0), want, "{name}: round it");
            assert_eq!(pixel(10, 10), want, "{name}: in it");
            assert_eq!(pixel(12, 12), [0, 255, 0, 255], "{name}: the dot");
        }
    }

    #[test]
    fn a_picture_without_a_name_is_kept_by_its_key() {
        let named = ttpf::name_hash("phone_home_background_02");
        assert_eq!(key_of("phone_home_background_02"), named);
        assert_eq!(key_of(&format!("{named:#x}")), named);
    }

    #[test]
    fn backgrounds_asked_for_too_early_are_found_later() {
        let (known, shelf) = (OnceLock::new(), OnceLock::new());
        let find = || shelf_of(&known, &shelf);
        assert!(find().is_none(), "the title's folder is not known yet");
        // A store of two chunks' places and one texture, the second background.
        let mut store = vec![0; 256];
        store[..8].copy_from_slice(b"RDS5\x02\0\0\0");
        store[16] = 1;
        store.extend(b"ETPF\0\0\0\0\x01\0\0\0\0\0\0\0");
        // A picture of 1 by 1, BC7.
        store.extend([0, 98 << 3, 0, 0].into_iter().flat_map(u32::to_le_bytes));
        store.extend(ttpf::name_hash("phone_home_background_02").to_le_bytes());
        let title = tempfile::tempdir().unwrap();
        let folder = title.path().join("data/ttdb/ui");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("ttdb_ui.ttpf"), store).unwrap();
        known.set(title.path().to_owned()).unwrap();
        let found = find().map(|shelf| shelf.names.as_slice());
        assert_eq!(found, Some(&["phone_home_background_02".to_owned()][..]));
    }

    #[test]
    fn the_store_is_found_whatever_the_case_of_its_folders() {
        let title = tempfile::tempdir().unwrap();
        let folder = title.path().join("Data/ttdb/UI");
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(file_in(title.path(), &STORE), None);
        let file = folder.join("TTDB_ui.ttpf");
        std::fs::write(&file, b"").unwrap();
        assert_eq!(file_in(title.path(), &STORE), Some(file));
    }
}
