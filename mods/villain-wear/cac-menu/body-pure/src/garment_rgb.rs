//! Live per-piece RGB garment dyeing: pure parameter-block builder, route classifier,
//! persistence format, and UI/DLL shared state.
//!
//! Adapted from Modmee Character Editor v0.37.1 (`garment_rgb.hpp`, `garment_rgb.inc`,
//! GPL-3.0-or-later, <https://github.com/Modmee/modmee-character-editor>).
//! Villain Wear — Copyright (c) 2026 Villain (Villain-GH), GPL-3.0-or-later.

use std::sync::{Mutex, MutexGuard};

/// Shader parameter key for `tiletint` read by the `0xf00`-byte material block builder (`+0x4d36f0`).
pub const TILE_KEY: u32 = 0xf574_261b;
/// Entries written on the `Forced` / `Bare` routes: 8 sub-materials x 4 tile colour entries.
pub const FORCED_SLOTS: usize = 32;
pub const MAX_PARAMS: usize = 512;
pub const PRESET_SIZE: usize = 0x1d8;
pub const TABLE_SIZE: usize = 0x100;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Parameter {
    pub key: u32,
    pub value: u32,
    pub layer: u8,
    pub part: u8,
    pub reserved: u16,
}

const _: () = assert!(std::mem::size_of::<Parameter>() == 12);

/// Dye route for a worn garment piece.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Route {
    /// Piece has a material preset with at least one live (alpha > 0) `tiletint` entry.
    #[default]
    Layered = 0,
    /// Piece has a material preset without a live `tiletint` entry; we inject 32 tile entries in a private copy.
    Forced = 1,
    /// Piece has no material preset at all; we build a private bare (or donor-borrowed) preset + 32 tile entries.
    Bare = 2,
}

impl Route {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Route::Layered),
            1 => Some(Route::Forced),
            2 => Some(Route::Bare),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Route::Layered => "Layered",
            Route::Forced => "Forced",
            Route::Bare => "Bare",
        }
    }
}

/// Swaps R and B channels between `0x00RRGGBB` and `0x00BBGGRR` (parameter value layout).
#[inline]
pub const fn unpack_rgb(v: u32) -> u32 {
    ((v & 0xff) << 16) | (v & 0xff00) | ((v >> 16) & 0xff)
}

#[inline]
pub const fn rgb_to_u32(rgb: [u8; 3]) -> u32 {
    ((rgb[0] as u32) << 16) | ((rgb[1] as u32) << 8) | (rgb[2] as u32)
}

#[inline]
pub const fn u32_to_rgb(v: u32) -> [u8; 3] {
    [((v >> 16) & 0xff) as u8, ((v >> 8) & 0xff) as u8, (v & 0xff) as u8]
}

/// True for a `tiletint` parameter with non-zero strength byte in a valid layer/part slot.
#[inline]
pub fn usable(p: &Parameter) -> bool {
    p.key == TILE_KEY && (p.value >> 24) != 0 && (p.layer <= 3 || p.layer == 255) && (p.part < 8 || p.part == 255)
}

/// True for any `tiletint` parameter in a valid layer/part slot regardless of strength byte.
#[inline]
pub fn tile_slot(p: &Parameter) -> bool {
    p.key == TILE_KEY && (p.layer <= 3 || p.layer == 255) && (p.part < 8 || p.part == 255)
}

/// Returns the starting RGB (`0x00RRGGBB`) for a piece, or `None` if uncolourable on `route`.
pub fn base_colour(params: &[Parameter], route: Route) -> Option<u32> {
    if let Some(p) = params.iter().find(|p| usable(p)) {
        return Some(unpack_rgb(p.value));
    }
    if route != Route::Forced && route != Route::Bare {
        return None;
    }
    match params.iter().find(|p| tile_slot(p)) {
        Some(p) => Some(unpack_rgb(p.value)),
        None => Some(0x808080),
    }
}

/// Builds the forced/bare parameter list: preserves all non-`tiletint` entries in ascending key order
/// and inserts 32 `tiletint` entries (`part 0..8` x `layer 0..4`) at `TILE_KEY`'s sorted position.
/// Returns `None` if the resulting list would exceed `MAX_PARAMS` (512).
pub fn with_block(input: &[Parameter], rgb: u32) -> Option<Vec<Parameter>> {
    if rgb > 0x00ff_ffff {
        return None;
    }
    let mut out = Vec::with_capacity(input.len() + FORCED_SLOTS);
    let mut at = 0usize;
    while at < input.len() && input[at].key < TILE_KEY {
        out.push(input[at]);
        at += 1;
    }
    let val = 0xff00_0000 | unpack_rgb(rgb);
    for part in 0..8u8 {
        for layer in 0..4u8 {
            out.push(Parameter { key: TILE_KEY, value: val, layer, part, reserved: 0 });
        }
    }
    for &p in &input[at..] {
        if p.key != TILE_KEY {
            out.push(p);
        }
    }
    (out.len() <= MAX_PARAMS).then_some(out)
}

/// Private copy of a garment's preset, parameter table, and parameter list passed to `+0x4d36f0`.
/// Never modifies the title's original preset or shared renderer allocations.
#[repr(C, align(16))]
pub struct PresetCopy {
    pub preset: [u8; PRESET_SIZE],
    pub table: [u8; TABLE_SIZE],
    pub params: Vec<Parameter>,
}

impl Default for PresetCopy {
    fn default() -> Self {
        Self { preset: [0u8; PRESET_SIZE], table: [0u8; TABLE_SIZE], params: Vec::new() }
    }
}

impl PresetCopy {
    /// Prepares a `Layered` or `Forced` private preset copy from raw preset & table bytes.
    pub fn prepare_preset(
        &mut self,
        route: Route,
        src_preset: &[u8; PRESET_SIZE],
        src_table: &[u8; TABLE_SIZE],
        orig_table_ptr: u64,
        orig_colours_ptr: u64,
        orig_flags: u32,
        orig_params: &[Parameter],
        rgb: u32,
    ) -> bool {
        if rgb > 0x00ff_ffff || orig_params.len() > MAX_PARAMS {
            return false;
        }
        let forced = route == Route::Forced;
        if !forced && orig_params.is_empty() {
            return false;
        }
        // Verify preset/table header pointers match snapshot
        let p_table = u64::from_le_bytes(src_preset[8..16].try_into().unwrap());
        let t_flags = u32::from_le_bytes(src_table[4..8].try_into().unwrap());
        let t_size = u32::from_le_bytes(src_table[0x7c..0x80].try_into().unwrap()) as usize;
        let t_colours = u64::from_le_bytes(src_table[0x80..0x88].try_into().unwrap());
        if p_table != orig_table_ptr || t_flags != orig_flags || t_size != orig_params.len() || t_colours != orig_colours_ptr {
            return false;
        }
        self.preset = *src_preset;
        self.table = *src_table;
        if forced {
            let Some(out) = with_block(orig_params, rgb) else { return false };
            self.params = out;
            let sz = self.params.len() as u32;
            self.table[0x7c..0x80].copy_from_slice(&sz.to_le_bytes());
        } else {
            self.params = orig_params.to_vec();
            let mut found = false;
            for p in &mut self.params {
                if usable(p) {
                    p.value = (p.value & 0xff00_0000) | unpack_rgb(rgb);
                    found = true;
                }
            }
            if !found {
                return false;
            }
        }
        self.rebind_pointers();
        true
    }

    /// Prepares a `Bare` private preset copy (zeroed or borrowed from a donor preset).
    pub fn prepare_bare(
        &mut self,
        donor: Option<(&[u8; PRESET_SIZE], &[u8; TABLE_SIZE], &[Parameter])>,
        rgb: u32,
    ) -> bool {
        if rgb > 0x00ff_ffff {
            return false;
        }
        self.preset.fill(0);
        self.table.fill(0);
        let donor_params: &[Parameter] = if let Some((dp, dt, dparams)) = donor {
            self.preset = *dp;
            self.table = *dt;
            dparams
        } else {
            &[]
        };
        let Some(out) = with_block(donor_params, rgb) else { return false };
        self.params = out;
        let sz = self.params.len() as u32;
        self.table[0x7c..0x80].copy_from_slice(&sz.to_le_bytes());
        self.rebind_pointers();
        true
    }

    /// Re-points `preset+8 -> &self.table` and `table+0x80 -> self.params.as_ptr()`.
    /// Must be called after `self` is in its final memory address before passing `preset_ptr()` to the title.
    pub fn rebind_pointers(&mut self) {
        let tbl_ptr = self.table.as_ptr() as usize as u64;
        let par_ptr = self.params.as_ptr() as usize as u64;
        self.preset[8..16].copy_from_slice(&tbl_ptr.to_le_bytes());
        self.table[0x80..0x88].copy_from_slice(&par_ptr.to_le_bytes());
    }

    pub fn preset_ptr(&self) -> usize {
        self.preset.as_ptr() as usize
    }
}

// ----------------------------------------------------------------------------------------------- persistence

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedDye {
    pub model: u64,
    pub item: u32,
    pub place: u32,
    pub flags: u32,
    pub route: Route,
    pub rgb: [u8; 3],
}

pub fn format_saved(entries: &[SavedDye]) -> String {
    let mut out = String::from("# Villain Wear garment dye colours\n# format: dye <model_hex> <item_hex> <place_hex> <flags_hex> <route> <rrggbb>\n");
    for e in entries {
        out.push_str(&format!(
            "dye {:016x} {:08x} {:08x} {:08x} {} {:02x}{:02x}{:02x}\n",
            e.model, e.item, e.place, e.flags, e.route as u8, e.rgb[0], e.rgb[1], e.rgb[2]
        ));
    }
    out
}

pub fn parse_saved(text: &str) -> Vec<SavedDye> {
    let mut out = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split('#').next().unwrap_or("").split_whitespace().collect();
        let [tag, m_s, it_s, pl_s, fl_s, rt_s, rgb_s] = parts[..] else { continue };
        if tag != "dye" || rgb_s.len() != 6 {
            continue;
        }
        let (Ok(model), Ok(item), Ok(place), Ok(flags), Ok(rt_u), Ok(rgb_u)) = (
            u64::from_str_radix(m_s, 16),
            u32::from_str_radix(it_s, 16),
            u32::from_str_radix(pl_s, 16),
            u32::from_str_radix(fl_s, 16),
            rt_s.parse::<u8>(),
            u32::from_str_radix(rgb_s, 16),
        ) else {
            continue;
        };
        let Some(route) = Route::from_u8(rt_u) else { continue };
        if model == 0 || item == 0 || item == u32::MAX {
            continue;
        }
        let entry = SavedDye { model, item, place, flags, route, rgb: u32_to_rgb(rgb_u) };
        out.retain(|e: &SavedDye| !(e.model == model && e.item == item && e.place == place && e.flags == flags && e.route == route));
        out.push(entry);
    }
    out
}

// ----------------------------------------------------------------------------------------------- shared UI/DLL state

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WornPieceInfo {
    pub slot: u32,
    pub item: u32,
    pub place: u32,
    pub label: String,
    pub route: Route,
    pub base_rgb: [u8; 3],
    pub dyed_rgb: Option<[u8; 3]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DyeAction {
    Set { slot: u32, item: u32, rgb: [u8; 3] },
    /// On the preview copy only, saved when the look is worn (Random's dyes, owner 12-17: they were saved at once).
    Try { slot: u32, item: u32, rgb: [u8; 3] },
    Restore { slot: u32, item: u32 },
    RestoreAll,
}

#[derive(Clone, Debug, Default)]
pub struct GarmentDyeShared {
    pub enabled: bool,
    pub pieces: Vec<WornPieceInfo>,
    pub selected: usize,
    pub rev: u64,
    pub pending: Option<DyeAction>,
    /// The tried dyes: Some(true) saves them (Wear), Some(false) drops them (not worn).
    pub trials: Option<bool>,
}

static SHARED: Mutex<GarmentDyeShared> = Mutex::new(GarmentDyeShared {
    enabled: false,
    pieces: Vec::new(),
    selected: 0,
    rev: 0,
    pending: None,
    trials: None,
});

pub fn lock() -> MutexGuard<'static, GarmentDyeShared> {
    SHARED.lock().unwrap_or_else(|e| e.into_inner())
}

/// UI: requests dyeing the selected piece to `rgb`.
pub fn ui_set_selected(rgb: [u8; 3]) -> bool {
    let mut g = lock();
    if !g.enabled || g.pieces.is_empty() {
        return false;
    }
    let idx = g.selected.min(g.pieces.len() - 1);
    let p = &mut g.pieces[idx];
    p.dyed_rgb = Some(rgb);
    let (slot, item) = (p.slot, p.item);
    g.pending = Some(DyeAction::Set { slot, item, rgb });
    g.rev += 1;
    true
}

/// UI: restores the selected piece to its stock colour.
pub fn ui_restore_selected() -> bool {
    let mut g = lock();
    if !g.enabled || g.pieces.is_empty() {
        return false;
    }
    let idx = g.selected.min(g.pieces.len() - 1);
    let p = &mut g.pieces[idx];
    p.dyed_rgb = None;
    let (slot, item) = (p.slot, p.item);
    g.pending = Some(DyeAction::Restore { slot, item });
    g.rev += 1;
    true
}

/// UI: restores all worn pieces to stock colours.
pub fn ui_restore_all() -> bool {
    let mut g = lock();
    if !g.enabled {
        return false;
    }
    for p in &mut g.pieces {
        p.dyed_rgb = None;
    }
    g.pending = Some(DyeAction::RestoreAll);
    g.rev += 1;
    true
}

/// Quick garment dye swatches (name, RGB).
pub const PRESETS: [(&str, [u8; 3]); 12] = [
    ("Jet Black", [0x14, 0x14, 0x16]),
    ("Pure White", [0xee, 0xee, 0xf2]),
    ("Crimson", [0xc8, 0x1e, 0x28]),
    ("Hot Pink", [0xe8, 0x38, 0x98]),
    ("Sunset Orange", [0xe8, 0x6c, 0x18]),
    ("Gold", [0xdc, 0xb0, 0x24]),
    ("Emerald", [0x1e, 0x9c, 0x58]),
    ("Teal", [0x18, 0x98, 0xa8]),
    ("Royal Blue", [0x24, 0x54, 0xd8]),
    ("Violet", [0x78, 0x32, 0xc8]),
    ("Tan", [0xb8, 0x96, 0x6c]),
    ("Olive", [0x58, 0x68, 0x38]),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_block_preserves_key_order_and_replaces_tile_entries() {
        let input = vec![
            Parameter { key: 0x1000_0000, value: 1, layer: 0, part: 0, reserved: 0 },
            Parameter { key: TILE_KEY, value: 0x0011_2233, layer: 0, part: 0, reserved: 0 },
            Parameter { key: 0xffff_0000, value: 2, layer: 0, part: 0, reserved: 0 },
        ];
        let out = with_block(&input, 0x123456).unwrap();
        assert_eq!(out.len(), 2 + FORCED_SLOTS);
        assert_eq!(out[0].key, 0x1000_0000);
        assert_eq!(out[1].key, TILE_KEY);
        assert_eq!(out[1].value, 0xff56_3412); // BGR + alpha 0xff
        assert_eq!(out[1].part, 0);
        assert_eq!(out[1].layer, 0);
        assert_eq!(out[32].part, 7);
        assert_eq!(out[32].layer, 3);
        assert_eq!(out[33].key, 0xffff_0000);
        assert!(out.windows(2).all(|w| w[0].key <= w[1].key));
    }

    #[test]
    fn base_colour_and_preset_copy_all_routes() {
        let live_param = Parameter { key: TILE_KEY, value: 0xff33_2211, layer: 0, part: 0, reserved: 0 };
        assert_eq!(base_colour(&[live_param], Route::Layered), Some(0x112233));
        assert_eq!(base_colour(&[], Route::Layered), None);
        assert_eq!(base_colour(&[], Route::Forced), Some(0x808080));
        assert_eq!(base_colour(&[], Route::Bare), Some(0x808080));

        // Layered route
        let mut src_preset = [0u8; PRESET_SIZE];
        let mut src_table = [0u8; TABLE_SIZE];
        src_preset[8..16].copy_from_slice(&0x1000u64.to_le_bytes());
        src_table[4..8].copy_from_slice(&0x42u32.to_le_bytes());
        src_table[0x7c..0x80].copy_from_slice(&1u32.to_le_bytes());
        src_table[0x80..0x88].copy_from_slice(&0x2000u64.to_le_bytes());

        let mut copy = PresetCopy::default();
        assert!(copy.prepare_preset(Route::Layered, &src_preset, &src_table, 0x1000, 0x2000, 0x42, &[live_param], 0xabcdef));
        assert_eq!(copy.params.len(), 1);
        assert_eq!(copy.params[0].value, 0xffef_cdab);

        // Forced route
        let mut copy_f = PresetCopy::default();
        assert!(copy_f.prepare_preset(Route::Forced, &src_preset, &src_table, 0x1000, 0x2000, 0x42, &[live_param], 0x010203));
        assert_eq!(copy_f.params.len(), FORCED_SLOTS);
        assert_eq!(u32::from_le_bytes(copy_f.table[0x7c..0x80].try_into().unwrap()) as usize, FORCED_SLOTS);

        // Bare route
        let mut copy_b = PresetCopy::default();
        assert!(copy_b.prepare_bare(None, 0xff0080));
        assert_eq!(copy_b.params.len(), FORCED_SLOTS);
        assert_eq!(copy_b.params[0].value, 0xff80_00ff);
    }

    #[test]
    fn saved_dye_round_trip() {
        let entries = vec![
            SavedDye { model: 0x1234, item: 0xaaaa, place: 0xbbbb, flags: 0x10, route: Route::Layered, rgb: [0x11, 0x22, 0x33] },
            SavedDye { model: 0x5678, item: 0xcccc, place: 0xdddd, flags: 0, route: Route::Bare, rgb: [0xff, 0x00, 0x80] },
        ];
        let text = format_saved(&entries);
        assert_eq!(parse_saved(&text), entries);
    }

    /// The shared UI state is process-global: tests that touch it run one at a time and start clean.
    static SHARED_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn with_clean_shared<R>(enabled: bool, pieces: Vec<WornPieceInfo>, selected: usize, f: impl FnOnce() -> R) -> R {
        let _serial = SHARED_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        *lock() = GarmentDyeShared { enabled, pieces, selected, rev: 0, pending: None, trials: None };
        let out = f();
        *lock() = GarmentDyeShared::default();
        out
    }

    fn piece(slot: u32, item: u32) -> WornPieceInfo {
        WornPieceInfo { slot, item, place: 0, label: String::new(), route: Route::Layered, base_rgb: [1, 2, 3], dyed_rgb: None }
    }

    fn tile(value: u32, layer: u8, part: u8) -> Parameter {
        Parameter { key: TILE_KEY, value, layer, part, reserved: 0 }
    }

    fn other(key: u32) -> Parameter {
        Parameter { key, value: key ^ 0x55, layer: 0, part: 0, reserved: 0 }
    }

    fn snapshot(params: &[Parameter]) -> ([u8; PRESET_SIZE], [u8; TABLE_SIZE]) {
        let mut preset = [0u8; PRESET_SIZE];
        let mut table = [0u8; TABLE_SIZE];
        preset[8..16].copy_from_slice(&0x1000u64.to_le_bytes());
        preset[100] = 0xAB;
        table[4..8].copy_from_slice(&0x42u32.to_le_bytes());
        table[0x7c..0x80].copy_from_slice(&(params.len() as u32).to_le_bytes());
        table[0x80..0x88].copy_from_slice(&0x2000u64.to_le_bytes());
        table[0x20] = 0xCD;
        (preset, table)
    }

    #[test]
    fn colour_packing_swaps_red_and_blue_and_round_trips() {
        assert_eq!(unpack_rgb(0x00112233), 0x00332211);
        assert_eq!(unpack_rgb(0xff112233), 0x00332211, "strength byte is dropped");
        for v in [0u32, 0x00ff_ffff, 0x0012_3456, 0x00ab_cdef] {
            assert_eq!(unpack_rgb(unpack_rgb(v)), v);
            assert_eq!(rgb_to_u32(u32_to_rgb(v)), v);
        }
        assert_eq!(rgb_to_u32([0x12, 0x34, 0x56]), 0x123456);
        assert_eq!(u32_to_rgb(0xff12_3456), [0x12, 0x34, 0x56]);
    }

    #[test]
    fn route_codes_round_trip_and_reject_unknown() {
        for r in [Route::Layered, Route::Forced, Route::Bare] {
            assert_eq!(Route::from_u8(r as u8), Some(r));
        }
        assert_eq!(Route::from_u8(3), None);
        assert_eq!(Route::from_u8(255), None);
        assert_ne!(Route::Layered.label(), Route::Bare.label());
    }

    #[test]
    fn tile_parameter_predicates_check_key_strength_layer_and_part() {
        let cases = [
            ("live", tile(0xff00_0000, 0, 0), true, true),
            ("zero strength", tile(0x0000_00ff, 0, 0), false, true),
            ("layer 3", tile(0x0100_0000, 3, 7), true, true),
            ("layer 4", tile(0x0100_0000, 4, 0), false, false),
            ("layer 255 wildcard", tile(0x0100_0000, 255, 255), true, true),
            ("part 8", tile(0x0100_0000, 0, 8), false, false),
            ("other key", Parameter { key: 1, value: 0xff00_0000, layer: 0, part: 0, reserved: 0 }, false, false),
        ];
        for (name, p, usable_want, slot_want) in cases {
            assert_eq!(usable(&p), usable_want, "usable: {name}");
            assert_eq!(tile_slot(&p), slot_want, "tile_slot: {name}");
        }
    }

    #[test]
    fn base_colour_prefers_live_entries_then_slots_then_grey_by_route() {
        let dead = tile(0x0044_5566, 0, 0);
        let live = tile(0xff33_2211, 1, 1);
        assert_eq!(base_colour(&[dead, live], Route::Layered), Some(0x112233), "live entry wins over earlier dead one");
        assert_eq!(base_colour(&[dead], Route::Layered), None, "layered needs a live entry");
        assert_eq!(base_colour(&[dead], Route::Forced), Some(0x665544), "forced reads the dead slot");
        assert_eq!(base_colour(&[other(5)], Route::Bare), Some(0x808080));
    }

    #[test]
    fn with_block_enforces_limits_and_replaces_every_old_tile_entry() {
        assert!(with_block(&[], 0x0100_0000).is_none(), "rgb above 24 bits");
        let empty = with_block(&[], 0).unwrap();
        assert_eq!(empty.len(), FORCED_SLOTS);
        let slots: std::collections::HashSet<(u8, u8)> = empty.iter().map(|p| (p.part, p.layer)).collect();
        assert_eq!(slots.len(), FORCED_SLOTS, "every part x layer once");

        let mut fits: Vec<Parameter> = (0..MAX_PARAMS - FORCED_SLOTS).map(|i| other(i as u32)).collect();
        assert_eq!(with_block(&fits, 1).unwrap().len(), MAX_PARAMS);
        fits.push(other(MAX_PARAMS as u32));
        assert!(with_block(&fits, 1).is_none(), "one over the cap");

        // Old tile entries (also duplicates) are dropped; neighbours keep order around the new block.
        let input = [other(1), tile(1, 0, 0), tile(2, 1, 1), other(TILE_KEY + 1), tile(3, 2, 2)];
        let out = with_block(&input, 0xaabbcc).unwrap();
        assert_eq!(out.len(), 2 + FORCED_SLOTS);
        assert_eq!(out.iter().filter(|p| p.key == TILE_KEY).count(), FORCED_SLOTS);
        assert!(out.iter().filter(|p| p.key == TILE_KEY).all(|p| p.value == 0xffcc_bbaa));
        assert_eq!((out[0].key, out[FORCED_SLOTS + 1].key), (1, TILE_KEY + 1));
    }

    #[test]
    fn layered_copy_recolours_only_live_entries_and_keeps_the_snapshot_untouched() {
        let params = [other(7), tile(0xff33_2211, 0, 0), tile(0x0044_5566, 1, 0)];
        let (preset, table) = snapshot(&params);
        let mut copy = PresetCopy::default();
        assert!(copy.prepare_preset(Route::Layered, &preset, &table, 0x1000, 0x2000, 0x42, &params, 0xabcdef));
        assert_eq!(copy.params[0], params[0]);
        assert_eq!(copy.params[1].value, 0xffef_cdab, "strength byte kept, colour swapped to BGR");
        assert_eq!(copy.params[2], params[2], "dead entry unchanged");
        assert_eq!(copy.preset[100], 0xAB);
        assert_eq!(copy.table[0x20], 0xCD);
        // Pointers now address the private copy, not the title's allocations.
        assert_eq!(u64::from_le_bytes(copy.preset[8..16].try_into().unwrap()), copy.table.as_ptr() as u64);
        assert_eq!(u64::from_le_bytes(copy.table[0x80..0x88].try_into().unwrap()), copy.params.as_ptr() as u64);
        assert_eq!(copy.preset_ptr(), copy.preset.as_ptr() as usize);
        assert_eq!(params[1].value, 0xff33_2211);
    }

    #[test]
    fn prepare_preset_rejects_mismatched_snapshots_and_bad_inputs() {
        let live = tile(0xff33_2211, 0, 0);
        let params = [live];
        let (preset, table) = snapshot(&params);
        let try_with = |route: Route, tbl: u64, cols: u64, flags: u32, p: &[Parameter], rgb: u32| {
            PresetCopy::default().prepare_preset(route, &preset, &table, tbl, cols, flags, p, rgb)
        };
        assert!(try_with(Route::Layered, 0x1000, 0x2000, 0x42, &params, 1));
        let cases = [
            ("table pointer moved", try_with(Route::Layered, 0x1001, 0x2000, 0x42, &params, 1)),
            ("colours pointer moved", try_with(Route::Layered, 0x1000, 0x2001, 0x42, &params, 1)),
            ("flags changed", try_with(Route::Layered, 0x1000, 0x2000, 0x43, &params, 1)),
            ("parameter count changed", try_with(Route::Layered, 0x1000, 0x2000, 0x42, &[live, live], 1)),
            ("rgb above 24 bits", try_with(Route::Layered, 0x1000, 0x2000, 0x42, &params, 0x0100_0000)),
            ("layered without parameters", try_with(Route::Layered, 0x1000, 0x2000, 0x42, &[], 1)),
        ];
        for (name, ok) in cases {
            assert!(!ok, "{name}");
        }
        let dead = [tile(0x0000_0001, 0, 0)];
        let (p2, t2) = snapshot(&dead);
        assert!(!PresetCopy::default().prepare_preset(Route::Layered, &p2, &t2, 0x1000, 0x2000, 0x42, &dead, 1), "no live entry to recolour");
        assert!(PresetCopy::default().prepare_preset(Route::Forced, &p2, &t2, 0x1000, 0x2000, 0x42, &dead, 1), "forced injects its own");
    }

    #[test]
    fn bare_copy_borrows_donor_parameters_and_resizes_the_table() {
        let donor_params = [other(3), other(TILE_KEY + 9)];
        let (dp, dt) = snapshot(&donor_params);
        let mut copy = PresetCopy::default();
        assert!(copy.prepare_bare(Some((&dp, &dt, &donor_params)), 0x102030));
        assert_eq!(copy.params.len(), 2 + FORCED_SLOTS);
        assert_eq!(copy.preset[100], 0xAB, "donor preset bytes copied");
        assert_eq!(copy.table[0x20], 0xCD);
        assert_eq!(u32::from_le_bytes(copy.table[0x7c..0x80].try_into().unwrap()) as usize, 2 + FORCED_SLOTS);
        assert_eq!(u64::from_le_bytes(copy.table[0x80..0x88].try_into().unwrap()), copy.params.as_ptr() as u64);
        assert!(!copy.prepare_bare(None, 0x0100_0000));
        assert!(copy.prepare_bare(None, 0), "reusing the copy clears the donor bytes");
        assert_eq!(copy.preset[100], 0);
    }

    #[test]
    fn parse_saved_skips_malformed_lines_and_dedupes_by_piece() {
        let text = "\
# comment only\n\
dye 0000000000001234 0000aaaa 0000bbbb 00000010 0 112233 # trailing\n\
dye 0000000000001234 0000aaaa 0000bbbb 00000010 0 445566\n\
dye 0000000000001234 0000aaaa 0000cccc 00000010 0 778899\n\
dye 0 0000aaaa 0 0 0 112233\n\
dye 0000000000001234 00000000 0 0 0 112233\n\
dye 0000000000001234 ffffffff 0 0 0 112233\n\
dye 0000000000001234 0000aaaa 0 0 3 112233\n\
dye 0000000000001234 0000aaaa 0 0 0 11223\n\
dye 0000000000001234 0000aaaa 0 0 0 zzzzzz\n\
dyx 0000000000001234 0000aaaa 0 0 0 112233\n\
dye 0000000000001234 0000aaaa\n";
        let got = parse_saved(text);
        let rgbs: Vec<[u8; 3]> = got.iter().map(|e| e.rgb).collect();
        assert_eq!(rgbs, [[0x44, 0x55, 0x66], [0x77, 0x88, 0x99]], "later line replaces the same piece; other place kept");
        assert_eq!(parse_saved(&format_saved(&[])), vec![]);
    }

    #[test]
    fn dye_requests_need_enabled_state_and_a_piece_and_queue_one_action() {
        assert!(!with_clean_shared(false, vec![piece(1, 10)], 0, || ui_set_selected([1, 2, 3])), "disabled");
        assert!(!with_clean_shared(true, vec![], 0, || ui_set_selected([1, 2, 3])), "no pieces");
        assert!(!with_clean_shared(true, vec![], 0, ui_restore_selected));
        assert!(!with_clean_shared(false, vec![], 0, ui_restore_all));

        with_clean_shared(true, vec![piece(1, 10), piece(2, 20)], 1, || {
            assert!(ui_set_selected([9, 8, 7]));
            {
                let g = lock();
                assert_eq!(g.pending, Some(DyeAction::Set { slot: 2, item: 20, rgb: [9, 8, 7] }));
                assert_eq!(g.pieces[1].dyed_rgb, Some([9, 8, 7]));
                assert_eq!(g.pieces[0].dyed_rgb, None);
                assert_eq!(g.rev, 1);
            }
            assert!(ui_restore_selected());
            let g = lock();
            assert_eq!(g.pending, Some(DyeAction::Restore { slot: 2, item: 20 }));
            assert_eq!(g.pieces[1].dyed_rgb, None);
            assert_eq!(g.rev, 2);
        });
    }

    #[test]
    fn dye_selection_past_the_end_clamps_and_restore_all_clears_every_piece() {
        with_clean_shared(true, vec![piece(1, 10), piece(2, 20)], 99, || {
            assert!(ui_set_selected([1, 1, 1]));
            assert_eq!(lock().pending, Some(DyeAction::Set { slot: 2, item: 20, rgb: [1, 1, 1] }));
            lock().selected = 0;
            assert!(ui_set_selected([2, 2, 2]));
            assert!(ui_restore_all());
            let g = lock();
            assert!(g.pieces.iter().all(|p| p.dyed_rgb.is_none()));
            assert_eq!(g.pending, Some(DyeAction::RestoreAll));
            assert_eq!(g.rev, 3);
        });
    }
}
