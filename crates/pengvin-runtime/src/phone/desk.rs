//! What is where on the phone: PengVIn's apps, the title's and the grid they are on. Any thread
//! changes it; the script thread shows it on the title's grid.

use std::ops::Range;
use std::sync::{LazyLock, Mutex, MutexGuard};

use super::COLUMNS;
use super::grid::{Board, Cell};
use super::layout::{Apps, Tile};
use super::open::{DOWN, RIGHT, UP};
use super::state::MAX_APPS;
use crate::route::lock;

#[derive(Default)]
pub(super) struct Desk {
    /// PengVIn's apps by their ids, and their keys.
    own: Vec<(u32, String)>,
    grid: Option<Grid>,
}

/// The phone's grid while its home is up.
struct Grid {
    board: Board,
    /// The names of the title's tiles.
    names: Vec<String>,
    /// The home's tiles, in order.
    tiles: Vec<Tile>,
    /// The row of the home that is the grid's first, and the tiles that show.
    top: usize,
    shown: Range<usize>,
    /// It cannot be changed until the title fills it again.
    stuck: bool,
}

/// What of the home shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Rows {
    pub tiles: usize,
    /// Whether there are more before them, and after.
    pub above: bool,
    pub below: bool,
}

/// What the grid is to show, for the script thread to make.
pub(super) struct Wanted {
    pub board: Board,
    pub tiles: Vec<Tile>,
}

pub(super) fn desk() -> MutexGuard<'static, Desk> {
    static DESK: LazyLock<Mutex<Desk>> = LazyLock::new(Mutex::default);
    lock(&DESK)
}

impl Desk {
    /// The id of the app that has `key`.
    pub(super) fn id_of(&self, key: &str) -> Option<u32> {
        self.own.iter().find(|(_, k)| k == key).map(|&(id, _)| id)
    }

    pub(super) fn add(&mut self, id: u32, key: &str) {
        self.own.push((id, key.to_owned()));
        self.lay();
    }

    /// App `id` is no more.
    pub(super) fn remove(&mut self, id: u32) {
        self.own.retain(|&(own, _)| own != id);
        self.lay();
    }

    /// Whether PengVIn's apps are as many as there can be.
    pub(super) fn full(&self) -> bool {
        self.own.len() >= MAX_APPS
    }

    /// The home's tiles in order, and whether each shows.
    pub(super) fn all(&self) -> Vec<(Tile, bool)> {
        let Some(grid) = &self.grid else {
            return Vec::new();
        };
        let tiles = grid.tiles.iter().enumerate();
        tiles
            .map(|(at, &tile)| (tile, grid.shown.contains(&at)))
            .collect()
    }

    /// What the title made for its app `id`, and its name.
    pub(super) fn title_app(&self, id: u32) -> Option<(Cell, &str)> {
        let grid = self.grid.as_ref()?;
        let mut cells = grid.board.title.iter().zip(&grid.names);
        let (cell, name) = cells.find(|(cell, _)| cell.id() == id)?;
        Some((*cell, name))
    }

    /// The home came up with the grid `board`, its tiles named `names`; or went.
    pub(super) fn set_grid(&mut self, grid: Option<(Board, Vec<String>)>) {
        self.grid = grid.map(|(board, names)| Grid {
            board,
            names,
            tiles: Vec::new(),
            top: 0,
            shown: 0..0,
            stuck: false,
        });
        self.lay();
    }

    /// The grid is as `board` says now; when not `all` of it was done, it stays so.
    pub(super) fn arranged(&mut self, board: Board, all: bool) {
        if let Some(grid) = &mut self.grid {
            grid.board = board;
            grid.stuck = !all;
        }
    }

    /// Has the grid show the rows it does, as far as there are.
    fn lay(&mut self) {
        let Some(grid) = &mut self.grid else { return };
        let cells = grid.board.title.iter();
        let title: Vec<_> = cells.map(|cell| (cell.id(), cell.enabled())).collect();
        let apps = Apps {
            title: &title,
            own: &self.own,
            objects: grid.board.slots.len(),
        };
        grid.tiles = apps.lay();
        grid.top = apps.top(&grid.tiles, grid.top);
        grid.shown = apps.shown(&grid.tiles, grid.top);
    }

    /// What of the home shows; nothing while that cannot be changed.
    pub(super) fn rows(&self) -> Rows {
        let grid = self.grid.as_ref().filter(|g| !g.stuck);
        grid.map_or(Rows::default(), |grid| Rows {
            tiles: grid.shown.len(),
            above: grid.shown.start > 0,
            below: grid.shown.end < grid.tiles.len(),
        })
    }

    /// Shows one more row under the ones that show, or over them, for the arrows `asked`. The answer
    /// is where the focus goes from `slot`: up or down a row, to the last tile when that row is too
    /// short, or to the tile before or after.
    pub(super) fn scroll(&mut self, asked: u8, slot: usize) -> Option<usize> {
        let rows = self.rows();
        let down = asked & DOWN != 0 || asked & (UP | RIGHT) == RIGHT;
        let by = if asked & (UP | DOWN) != 0 { COLUMNS } else { 1 };
        let grid = self.grid.as_mut()?;
        let was = grid.shown.start + slot;
        let to = if down && rows.below {
            grid.top += 1;
            was + by
        } else if !down && rows.above {
            grid.top -= 1;
            was.saturating_sub(by)
        } else {
            return None;
        };
        self.lay();
        let shown = &self.grid.as_ref()?.shown;
        let slot = to.saturating_sub(shown.start);
        Some(slot.min(shown.len().saturating_sub(1)))
    }

    /// The objects of the title's apps that do not show: where they are in the grid's storage, the
    /// ids of the tiles they show or last did, and whether those had a mark.
    pub(super) fn hidden(&self) -> Vec<(usize, u32, bool)> {
        let Some(Grid { board, .. }) = &self.grid else {
            return Vec::new();
        };
        let slots = board.slots.iter().enumerate();
        slots
            .filter(|(at, slot)| {
                let other = |t: usize| slot.cell.id() != board.title[t].id();
                slot.title.is_some_and(|t| *at >= board.shown || other(t))
            })
            .map(|(at, slot)| (at, slot.cell.id(), slot.cell.dot()))
            .collect()
    }

    /// The script changed the mark of the object at `at`: that of the app it was made for, whatever
    /// tile it shows.
    pub(super) fn set_dot(&mut self, at: usize, dot: bool) {
        if let Some(Grid { board, .. }) = &mut self.grid
            && let Some(slot) = board.slots.get_mut(at)
        {
            slot.cell.set_dot(dot);
            if let Some(title) = slot.title {
                board.title[title].set_dot(dot);
            }
        }
    }

    /// None while there is no grid that can be changed.
    pub(super) fn wanted(&self) -> Option<Wanted> {
        let grid = self.grid.as_ref().filter(|g| !g.stuck)?;
        Some(Wanted {
            board: grid.board.clone(),
            tiles: grid.tiles[grid.shown.clone()].to_vec(),
        })
    }
}
