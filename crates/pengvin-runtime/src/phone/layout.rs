//! Where every app of the phone goes, and which of the home's rows are on the grid.

use std::ops::Range;

use super::{COLUMNS, ROWS};

/// A tile of the grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tile {
    /// One of the title's own apps, by its id.
    Title(u32),
    /// One of PengVIn's, by its id.
    App(u32),
}

/// The apps there are.
#[derive(Clone, Copy, Debug)]
pub(super) struct Apps<'a> {
    /// The title's, in its order, and whether each can be opened.
    pub title: &'a [(u32, bool)],
    /// PengVIn's and their keys, in the order they came.
    pub own: &'a [(u32, String)],
    /// The objects there are for the tiles of the grid.
    pub objects: usize,
}

impl Apps<'_> {
    /// The title's apps stay first on the home, then come PengVIn's.
    pub(super) fn lay(&self) -> Vec<Tile> {
        let title = self.title.iter().map(|&(id, _)| Tile::Title(id));
        let own = self.own.iter().map(|&(id, _)| Tile::App(id));
        title.chain(own).collect()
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

    /// The row to be the grid's first for it to show rows from `top` on, or the nearest to it with
    /// no more room under the last tile than there must be.
    pub(super) fn top(&self, tiles: &[Tile], top: usize) -> usize {
        let last = (0..).find(|&top| self.shown(tiles, top).end == tiles.len());
        top.min(last.unwrap_or(0))
    }
}

#[cfg(test)]
mod tests {
    use super::Tile::{App, Title};
    use super::*;

    #[test]
    fn the_grid_shows_four_rows_of_them() {
        // The title's two apps, the second faded or not, and as many of ours as there are tiles.
        let shown = |enabled: bool, objects: usize, tiles: u32, top: usize| {
            let title = [(0x101, true), (0x102, enabled)];
            let own: Vec<_> = (1..=tiles - 2).map(|id| (id, String::new())).collect();
            let apps = Apps {
                title: &title,
                own: &own,
                objects,
            };
            let tiles = apps.lay();
            assert_eq!(tiles[..3], [Title(0x101), Title(0x102), App(1)]);
            let top = apps.top(&tiles, top);
            (top, apps.shown(&tiles, top))
        };
        // Whether none is faded, the objects and tiles there are, the first row wanted; the first row
        // there is and the tiles on the grid.
        let cases = [
            ("all fit", (true, 16, 16, 3), (0, 0..16)),
            ("a row more", (true, 16, 18, 1), (1, 4..18)),
            ("no further", (true, 16, 18, 9), (1, 4..18)),
            ("between", (true, 16, 40, 3), (3, 12..28)),
            ("a faded one shows", (false, 17, 40, 0), (0, 0..16)),
            ("it does not", (false, 17, 40, 3), (3, 12..28)),
            ("nor has a spare", (false, 16, 40, 3), (3, 12..27)),
            ("nor at the end", (false, 16, 20, 9), (2, 8..20)),
        ];
        for (name, (enabled, objects, tiles, top), want) in cases {
            assert_eq!(shown(enabled, objects, tiles, top), want, "{name}");
        }
        let none = Apps {
            title: &[],
            own: &[],
            objects: 16,
        };
        assert_eq!((none.top(&[], 2), none.shown(&[], 0)), (0, 0..0));
    }
}
