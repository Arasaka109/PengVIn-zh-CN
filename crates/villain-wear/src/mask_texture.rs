//! Fur-mask texture colours: zone colours for M6 (`73a62cb1`), M7 (`86d1eaad`) and "4" (`b6f2da7a`), and an eye
//! colour for those and Cat (`f253ef95`) / Fox (`c69879c5`), drawn into the masks' diffuse textures by PengVIn's
//! texture override (`pengvin_gpu::d3d12x::texture_override`).
//!
//! The colours live in the same book as the map-19 part colours (`villain-wear-mat-colours.txt`,
//! `MatOverrideBook`), under part ids the map-19 worker never writes: [`PART_ZONES`] (Main, Accent, Trim) and
//! [`PART_EYE`]. Off unless `texture_override = on` in villain-wear-render.txt (the kill switch: off tracks no
//! texture and sets no colour).

use pengvin_gpu::d3d12x::texture_override as tex;

/// Called once per overlay frame.
pub fn tick() {}

/// Book part ids of the texture zones Main, Accent, Trim (map-19 parts are 0..=7).
pub const PART_ZONES: [u8; 3] = [16, 17, 18];
/// Book part id of the painted-eye colour.
pub const PART_EYE: u8 = 20;
/// Book part id of the swappable eye style (`[style_u8, 0, 0]`: 0=Default, 1=Star, 2=Heart, 3=Round).
pub const PART_EYE_STYLE: u8 = 21;

/// Reads `texture_override = on|off` (default off) and sets PengVIn's switch. Call before the title streams
/// textures (install).
pub fn configure(cfg_text: &str) {
    let on = crate::wears_logic::parse_flag(cfg_text, "texture_override");
    tex::set_enabled(on);
    if on {
        crate::log("texture_override: on (fur mask zones and eye colours drawn into their textures)");
    }
}

/// One mask's zone colours and eye colour from a book lookup.
/// Fox (`c69879c5`) maps its parts 0..=2 (Main Fur, Cheeks & Brows, Muzzle & Ruff) into `5723.dds` so the solid mask
/// skin matches its strands; all other masks use texture zone parts 16..=18.
pub fn colours_of(get: impl Fn(u32, u8) -> Option<[u8; 3]>, item: u32) -> ([Option<[u8; 3]>; 3], Option<[u8; 3]>) {
    let parts = if item == 0xc698_79c5 { [0, 1, 2] } else { PART_ZONES };
    (parts.map(|p| get(item, p)), get(item, PART_EYE))
}

/// Hands every mask's colours and eye style in `get` to the texture override; changed ones are re-staged off the frame
/// thread. Gives the masks whose colours changed.
pub fn apply(get: impl Fn(u32, u8) -> Option<[u8; 3]>) -> usize {
    if !tex::enabled() {
        return 0;
    }
    let mut changed = 0;
    for m in &tex::MASKS {
        let (zones, eye) = colours_of(&get, m.item);
        let style = get(m.item, PART_EYE_STYLE)
            .map(|rgb| tex::EyeStyle::from_u8(rgb[0]))
            .unwrap_or_else(|| m.default_stamp.unwrap_or(tex::EyeStyle::Default));
        if tex::set_mask_colours_styled(m.name_hash, zones, eye, style) {
            changed += 1;
            crate::log(&format!(
                "texture_override: {} ({:08x}) zones={zones:?} eye={eye:?} style={style:?}",
                m.label, m.item
            ));
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn book_parts_map_to_zones_and_eye_and_map19_parts_are_not_read() {
        let get = |item: u32, part: u8| match (item, part) {
            (0x73a6_2cb1, 16) => Some([1, 2, 3]),
            (0x73a6_2cb1, 18) => Some([7, 8, 9]),
            (0x73a6_2cb1, 20) => Some([4, 5, 6]),
            (0x73a6_2cb1, 0) => Some([9, 9, 9]),
            _ => None,
        };
        assert_eq!(colours_of(get, 0x73a6_2cb1), ([Some([1, 2, 3]), None, Some([7, 8, 9])], Some([4, 5, 6])));
        assert_eq!(colours_of(get, 0xc698_79c5), ([None; 3], None));
    }
}
