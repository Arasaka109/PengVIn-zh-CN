//! Where every app of the phone goes: on the home, or in which folder; and which of the home's rows
//! are on the grid.

use std::ops::Range;

use super::places::{Place, Places};
use super::{COLUMNS, ROWS};

/// A tile of the grid, or an app in a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tile {
    /// One of the title's own apps, by its id.
    Title(u32),
    /// One of PengVIn's, by its id.
    App(u32),
    /// A folder, by its number.
    Folder(u32),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Layout {
    /// The home's tiles, in order.
    pub tiles: Vec<Tile>,
    /// The folders on it and the apps in each, in order.
    pub folders: Vec<(u32, Vec<Tile>)>,
}

/// The apps there are.
#[derive(Clone, Copy, Debug)]
pub(super) struct Apps<'a> {
    /// The title's, in its order, and whether each can be opened.
    pub title: &'a [(u32, bool)],
    /// PengVIn's and their keys.
    pub own: &'a [(u32, String)],
    /// The objects there are for the tiles of the grid.
    pub objects: usize,
}

/// The key the places know the title's app `id` by.
pub(super) fn title_key(id: u32) -> String {
    format!("{TITLE}{id:08x}")
}

const TITLE: &str = "title:";

pub(super) fn is_title_key(key: &str) -> bool {
    key.starts_with(TITLE)
}

impl Apps<'_> {
    pub(super) fn key(&self, tile: Tile) -> Option<String> {
        match tile {
            Tile::Title(id) => Some(title_key(id)),
            Tile::App(id) => self.own.iter().find(|a| a.0 == id).map(|a| a.1.clone()),
            Tile::Folder(_) => None,
        }
    }

    /// The title's apps stay first on the home, then come the player's folders, then PengVIn's.
    pub(super) fn lay(&self, places: &Places) -> Layout {
        let mut own: Vec<&(u32, String)> = self.own.iter().collect();
        own.sort_by_key(|(_, key)| places.rank(key));
        let title = self.title.iter();
        let mut title: Vec<(String, Tile)> = title
            .map(|&(id, _)| (title_key(id), Tile::Title(id)))
            .collect();
        let mut own: Vec<(String, Tile)> = own
            .into_iter()
            .map(|(id, key)| (key.clone(), Tile::App(*id)))
            .collect();
        let mut folders = Vec::new();
        for folder in &places.folders {
            let mut inside = Vec::new();
            for key in &folder.apps {
                for left in [&mut title, &mut own] {
                    if let Some(at) = left.iter().position(|(k, _)| k == key) {
                        inside.push(left.remove(at).1);
                    }
                }
            }
            if !inside.is_empty() {
                folders.push((folder.number, inside));
            }
        }
        let loose = |left: Vec<(String, Tile)>| left.into_iter().map(|(_, tile)| tile);
        let tiles = loose(title)
            .chain(folders.iter().map(|&(number, _)| Tile::Folder(number)))
            .chain(loose(own));
        Layout {
            tiles: tiles.collect(),
            folders,
        }
    }

    /// Which of `tiles` the grid shows when row `top` is its first. The object of a title's app that
    /// cannot be opened stays faded whatever it shows, so it is for that app alone.
    pub(super) fn shown(&self, tiles: &[Tile], top: usize) -> Range<usize> {
        let faded =
            |tile: &Tile| matches!(tile, Tile::Title(id) if self.title.contains(&(*id, false)));
        let all = self.title.iter().filter(|(_, enabled)| !enabled).count();
        let mut left = self.objects.saturating_sub(all);
        let from = (top * COLUMNS).min(tiles.len());
        let fit = tiles[from..]
            .iter()
            .take(ROWS * COLUMNS)
            .take_while(|tile| {
                let own = usize::from(!faded(tile));
                let fits = own <= left;
                left -= own.min(left);
                fits
            });
        from..from + fit.count()
    }

    /// The row to be the grid's first for it to show `tile`, if any, and else rows from `top` on: the
    /// nearest to it, with no more room under the last tile than there must be.
    pub(super) fn top(&self, tiles: &[Tile], top: usize, tile: Option<Tile>) -> usize {
        let last = (0..).find(|&top| self.shown(tiles, top).end == tiles.len());
        let top = top.min(last.unwrap_or(0));
        let Some(at) = tile.and_then(|tile| tiles.iter().position(|&t| t == tile)) else {
            return top;
        };
        let row = at / COLUMNS;
        let mut tops = top.min(row)..row;
        tops.find(|&top| self.shown(tiles, top).contains(&at))
            .unwrap_or(row)
    }

    /// `places` with `app` moved to `to`; none when it is there or cannot go there.
    pub(super) fn moved(&self, places: &Places, app: Tile, to: Place) -> Option<Places> {
        if self.lay(places).place(app)? == to {
            return None;
        }
        places.moved(&self.key(app)?, to)
    }
}

impl Layout {
    /// Where `app` is.
    pub(super) fn place(&self, app: Tile) -> Option<Place> {
        if self.tiles.contains(&app) {
            return Some(Place::Home);
        }
        let mut folders = self.folders.iter();
        folders
            .find(|(_, inside)| inside.contains(&app))
            .map(|&(number, _)| Place::Folder(number))
    }
}

#[cfg(test)]
mod tests {
    use super::Tile::{App, Folder, Title};
    use super::*;

    const TITLE: [(u32, bool); 2] = [(0x101, true), (0x102, true)];

    fn own(count: u32) -> Vec<(u32, String)> {
        (1..=count).map(|id| (id, format!("app{id}"))).collect()
    }

    fn places(apps: &[(u32, String)], folders: &[&[&str]]) -> Places {
        let mut places = Places::default();
        for (_, key) in apps {
            places.take(key);
        }
        for (i, inside) in folders.iter().enumerate() {
            for (at, key) in inside.iter().enumerate() {
                let to = if at == 0 {
                    Place::NewFolder
                } else {
                    Place::Folder(i as u32)
                };
                places = places.moved(key, to).unwrap();
            }
        }
        places
    }

    #[test]
    fn the_title_s_come_first_then_folders_then_ours() {
        type Case = (
            &'static str,
            u32,
            &'static [&'static [&'static str]],
            &'static [Tile],
        );
        let cases: [Case; 3] = [
            (
                "no folders",
                2,
                &[],
                &[Title(0x101), Title(0x102), App(1), App(2)],
            ),
            (
                "folders of both",
                4,
                &[&["app2", "title:00000101"], &["app4"]],
                &[Title(0x102), Folder(0), Folder(1), App(1), App(3)],
            ),
            (
                "a folder whose mods are off waits for them",
                1,
                &[&["gone"]],
                &[Title(0x101), Title(0x102), App(1)],
            ),
        ];
        for (name, count, folders, tiles) in cases {
            let own = own(count);
            let apps = Apps {
                title: &TITLE,
                own: &own,
                objects: 16,
            };
            let kept = places(&own, folders);
            assert_eq!(kept.folders.len(), folders.len(), "{name}");
            assert_eq!(apps.lay(&kept).tiles, tiles, "{name}");
        }
    }

    #[test]
    fn the_grid_shows_four_rows_of_them() {
        // The title's two apps, the second faded or not, and as many of ours as there are tiles.
        let shown = |enabled: bool, objects: usize, tiles: u32| {
            let title = [(0x101, true), (0x102, enabled)];
            let own = own(tiles - 2);
            move |top: usize, tile: Option<Tile>| {
                let apps = Apps {
                    title: &title,
                    own: &own,
                    objects,
                };
                let tiles = apps.lay(&Places::default()).tiles;
                let top = apps.top(&tiles, top, tile);
                (top, apps.shown(&tiles, top))
            }
        };
        // Whether none is faded, the objects and tiles there are; the first row wanted and a tile to
        // show; the first row there is and the tiles on the grid.
        let cases = [
            ("all fit", (true, 16, 16), (3, None), (0, 0..16)),
            ("a row more", (true, 16, 18), (1, None), (1, 4..18)),
            ("no further", (true, 16, 18), (9, None), (1, 4..18)),
            ("between", (true, 16, 40), (3, None), (3, 12..28)),
            ("a faded one shows", (false, 17, 40), (0, None), (0, 0..16)),
            ("it does not", (false, 17, 40), (3, None), (3, 12..28)),
            ("nor has a spare", (false, 16, 40), (3, None), (3, 12..27)),
            ("nor at the end", (false, 16, 20), (9, None), (2, 8..20)),
            (
                "a tile below",
                (true, 16, 40),
                (0, Some(App(17))),
                (1, 4..20),
            ),
            (
                "a tile above",
                (true, 16, 40),
                (4, Some(App(4))),
                (1, 4..20),
            ),
            (
                "one that shows",
                (true, 16, 40),
                (4, Some(App(20))),
                (4, 16..32),
            ),
            (
                "no such tile",
                (true, 16, 40),
                (2, Some(App(99))),
                (2, 8..24),
            ),
            ("few objects", (true, 2, 8), (0, Some(App(6))), (1, 4..6)),
        ];
        for (name, (enabled, objects, tiles), (top, tile), want) in cases {
            assert_eq!(shown(enabled, objects, tiles)(top, tile), want, "{name}");
        }
        let none = Apps {
            title: &[],
            own: &[],
            objects: 16,
        };
        assert_eq!((none.top(&[], 2, None), none.shown(&[], 0)), (0, 0..0));
    }

    #[test]
    fn an_app_goes_where_it_is_moved() {
        // One of PengVIn's three apps is in folder 0.
        let own = own(3);
        let apps = Apps {
            title: &TITLE,
            own: &own,
            objects: 8,
        };
        let places = places(&own, &[&["app1"]]);
        let title = [Title(0x101), Title(0x102)];
        let with = |more: &[Tile]| Some([&title[..], more].concat());
        let cases = [
            (
                "out of a folder, which goes",
                App(1),
                Place::Home,
                with(&[App(1), App(2), App(3)]),
            ),
            (
                "into a folder",
                App(2),
                Place::Folder(0),
                with(&[Folder(0), App(3)]),
            ),
            (
                "into a new folder",
                App(2),
                Place::NewFolder,
                with(&[Folder(0), Folder(1), App(3)]),
            ),
            (
                "the title's into a folder",
                Title(0x101),
                Place::Folder(0),
                Some(vec![Title(0x102), Folder(0), App(2), App(3)]),
            ),
            ("where it is", App(2), Place::Home, None),
            ("no such folder", App(2), Place::Folder(5), None),
            ("no such app", App(9), Place::NewFolder, None),
        ];
        for (name, app, to, want) in cases {
            let new = apps.moved(&places, app, to);
            assert_eq!(new.map(|new| apps.lay(&new).tiles), want, "{name}");
        }
    }
}
