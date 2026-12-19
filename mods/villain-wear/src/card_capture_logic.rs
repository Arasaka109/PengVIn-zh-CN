//! Pure logic of the title-native card capture (findings/CI-card-capture.md); the title, Direct3D and file side is
//! `card_capture.rs` (driver glue, worker) and `render/card_grab.rs` (the frame copy). Std only, host-tested by
//! `card-capture-pure/` (`cargo +1.98.1 test --offline`).
//!
//! * `Config`: `card_capture = on|off` (default off), `card_capture_order = demand|catalog` (default demand),
//!   `card_capture_idle_s` (default 60; the overnight script may set 6).
//! * `crop_box`: the box of the title's frame where the section camera puts the framed body part.
//! * `downscale`, `mean_abs_diff`, `changed_frac`, `luma_std`: pixels and checks.
//! * `Queue`: what to capture next: cards on screen, then the open card's other variations and hovered items, then
//!   the rest of the catalog (grouped by camera view so the camera moves rarely); within each of those tiers an item of
//!   the view the camera shows now goes first.
//! * `mean_luma`: the exposure settle after a view change (owner 12-10 run 14: "the lighting seems like it keeps
//!   changing"): consecutive frames are compared until their mean luminance agrees (bounded), then the shot.
//! * Ported from Modmee thumbcap.cpp and thumbs.inc (KLVS, Z-ROX), GPL-3.0-or-later (findings/CZ-modmee-port.md):
//!   `is_black` (a frame whose mean channel value is below 3 is black: no picture is better), the retake of a black
//!   picture twice at most (`MAX_RETAKES`), and the readiness floor after the copy is read back wearing the piece
//!   (`card_capture_settle_ms`, Modmee's `seen_wait` + `floor`). Our own addition in the same spirit: a picture much
//!   darker than its view's base is taken again too (the light had not settled), and the optional texture-streaming
//!   check `card_capture_stream_check` (a pair whose second frame is sharper than the first is not settled: mips are
//!   still streaming in).
//! * `Driver`: the state machine run on the UI thread. It only ever asks for a pick on the preview copy (the takeover
//!   refuses the player), a camera view, a frame copy, or that its own pick be taken off. Any owner input, a closed
//!   menu, a missing copy or camera, or a model change releases everything at once.

use std::collections::{HashMap, HashSet};

use crate::probe_logic::config_value as value;

/// Stored picture size (4:5, the card plate's picture; ui `capture_cache::CARD_W/H`).
pub const CARD_W: u32 = 96;
pub const CARD_H: u32 = 120;
/// Size a saved card is stored at: twice the checked size, about one picture pixel per screen pixel on a card.
pub const HD_W: u32 = 2 * CARD_W;
pub const HD_H: u32 = 2 * CARD_H;
/// Share of the frame height the crop box takes (the section camera frames the part in the middle 84%).
pub const CROP_H: f32 = 0.84;

/// The owner has not touched the menu for this long before capture starts or resumes (default of
/// `card_capture_idle_s`; owner 12-10 run 14: the 6 s of before cycled items under the owner, "hair keeps flickering").
pub const IDLE_MS: u64 = 60_000;
/// Bounds of `card_capture_idle_s`.
pub const IDLE_MIN_S: u64 = 1;
pub const IDLE_MAX_S: u64 = 3_600;
/// Exposure settle after a view change (or a fresh start): frames this far apart ...
pub const EXPO_GAP_MS: u64 = 200;
/// ... agree when their mean luminance (0..255) differs by at most this ...
pub const EXPO_TOL: f32 = 0.75;
/// ... this many times in a row ...
pub const EXPO_STABLE_N: u8 = 1;
/// ... and after this long the shot goes ahead anyway (logged; the pair check still guards the shot).
pub const EXPO_MAX_MS: u64 = 2_500;
/// The copy shows the asked state (item on, or our item off) and nothing on it changed for this long.
pub const SETTLE_MS: u64 = 2_500;
/// The camera view was changed at least this long ago (the section camera eases about 0.3 per frame).
pub const VIEW_SETTLE_MS: u64 = 500;
/// The section camera's eased framing has not moved for this long (`Inputs::cam_still_since`). Run 12 (12-10
/// 20:38, three "base head failed (unstable)" in a row): the camera followed the head bone, which the copy's idle
/// animation sways by a few cm (probe scene_cam x -20.489..-20.555, y 30.586..30.632 between 1 s samples, rotation
/// fixed), so the whole picture slid by several card pixels between the two frames of every pair. While the driver
/// captures, the camera now holds its framing (`section_cam::hold`) and the shot waits for it to stand still.
pub const CAM_STILL_MS: u64 = 250;
/// Between the two frames of a stability pair.
pub const PAIR_GAP_MS: u64 = 150;
/// Asked state never showed (the takeover skips a refused item itself and says so earlier).
pub const WAIT_TIMEOUT_MS: u64 = 6_000;
/// A frame copy that never came back (overlay not drawing, ring busy).
pub const GRAB_TIMEOUT_MS: u64 = 2_000;
/// Consecutive lost frame copies before capture switches itself off for the session.
pub const MAX_GRAB_TIMEOUTS: u32 = 5;
/// Consecutive base shots that failed before capture switches itself off for the session.
pub const MAX_BASE_FAILS: u32 = 3;
/// Views given up (base never settled) before the whole capture stops: one bad view is the view, more is the scene.
pub const MAX_VIEWS_GIVEN_UP: usize = 3;
/// Failed attempts per item and body before it is left for this session.
pub const MAX_TRIES: u8 = 2;
/// Frame pairs per shot before the shot is given up as unstable.
pub const MAX_PAIRS: u8 = 4;
/// Two frames of a pair agree: mean absolute RGB difference at card size below this (0..255) ...
pub const STABLE_MEAN: f32 = 2.5;
/// ... or, at a quarter of card size (`LOW_W` x `LOW_H`, 4x4 card pixels per cell, which also averages TAA noise
/// and the idle breathing of hair and cloth edges away), the mean difference is below `STABLE_LOW_MEAN` and fewer
/// than `STABLE_LOW_FRAC` of the cells changed by more than `STABLE_LOW_THR`. A camera still moving or the
/// picture sliding changes most cells; an item or texture still loading changes a block of them strongly; both stay
/// refused.
pub const LOW_W: u32 = CARD_W / 4;
pub const LOW_H: u32 = CARD_H / 4;
pub const STABLE_LOW_MEAN: f32 = 3.0;
pub const STABLE_LOW_THR: u8 = 32;
pub const STABLE_LOW_FRAC: f32 = 0.02;
/// ... or a slow, even brightness drift (12-12 overnight: neck base refused 3 times at low 3.1..5.1 with 0.0..0.1% of
/// cells changed, time held at 0.05 while light still shifts): almost no cell changed strongly and the low mean below
/// `DRIFT_LOW_MEAN`. Motion and loading still change many cells strongly (face unfrozen: 6.8..51.5%).
pub const DRIFT_LOW_MEAN: f32 = 6.0;
pub const DRIFT_LOW_FRAC: f32 = 0.005;
/// Item vs base: a pixel changed when a channel differs by more than this ...
pub const CHANGE_THR: u8 = 24;
/// ... and the item counts as not visible when fewer than this share of pixels changed.
pub const VISIBLE_FRAC: f32 = 0.004;
/// A frame whose luma spread is below this is blank (black loading frame, faded screen).
pub const BLANK_STD: f32 = 2.0;
/// Ported from Modmee thumbcap.cpp `shrink` (KLVS, Z-ROX): a picture whose mean channel value (0..255) is below this
/// is black (the copy not drawn in that frame, a loading screen, a refused grab).
pub const BLACK_MEAN: f32 = 3.0;
/// Ported from Modmee thumbs.inc `g_tb_again` (KLVS, Z-ROX): a black picture is taken again, twice at most; after
/// that the item fails (no picture is better than a black one).
pub const MAX_RETAKES: u8 = 2;

/// `card_capture_dir`: a plain folder name beside the DLL (letters, digits, `-_.`, not starting with `.`); anything else
/// (a path, `..`, empty) is ignored and the usual folder is used.
pub fn staging_dir(v: Option<&str>) -> Option<String> {
    let v = v?.trim();
    (!v.is_empty() && !v.starts_with('.') && v.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))).then(|| v.to_string())
}
/// An item picture whose mean luma is below this share of its view's base is taken again (within `MAX_RETAKES`, the
/// exposure settling first): Modmee found the first pictures after a camera move dark (thumbs.inc `cam_first`, "the
/// view had not taken the light yet"). After the retakes it is saved all the same (a black mask is dark by design).
pub const DARK_FRAC: f32 = 0.5;
/// Bounds of `card_capture_settle_ms` (the default is `SETTLE_MS`; Modmee's readiness is 0.5 s seen + 0.15 s floor).
pub const SETTLE_MIN_MS: u64 = 150;
pub const SETTLE_MAX_MS: u64 = 10_000;
/// Texture-streaming check (`card_capture_stream_check = on`): the second frame of a pair is "sharper" when its
/// `detail` exceeds the first's by more than this share plus `DETAIL_ABS`; such a pair is not settled.
pub const DETAIL_RISE: f32 = 0.04;
pub const DETAIL_ABS: f32 = 0.3;
/// `card_capture_fast`: the settle after the item showed (Modmee readiness floor 0.15 s) ...
pub const FAST_SETTLE_MS: u64 = 150;
/// ... and stable pairs in a row (two frames `PAIR_GAP_MS` apart agree, and not still sharpening).
pub const FAST_STABLE_RUN: u8 = 1;

/// Section camera views in `section_cam::View` order (`view_index`), as index tokens.
pub const VIEW_TOKENS: [&str; 16] = [
    "whole", "upper", "legs", "feet", "head", "face", "neck", "ear", "wrist", "hand", "hips", "nails", "hat", "left_wrist", "pelvis_close", "tail",
];

/// The view token of a view code (the turn bits, `aim_code`, are not part of it: the cache's view column stays one of
/// `VIEW_TOKENS`).
pub fn view_token(v: Code) -> &'static str {
    VIEW_TOKENS.get(code_view(v) as usize).copied().unwrap_or("whole")
}

// ------------------------------------------------------------------------------------------------------ tattoo aim

/// A job's view code (u16): bits 0..3 the section view index, 4..5 the side quadrant, 6 parlor, 7 nails,
/// 8..11 + 13..15 a 7-bit parlor-preset index (0 = none, 1.. = `PARLOR_PRESETS`),
/// 12 on the clean Lucia copy instead of the Mandy parlor copy (`LUCIA_BIT`).
pub type Code = u16;

/// Parlor-calibrated tattoo camera preset (exact bone, distance at 32 deg FOV, anatomical azimuth:
/// 0 deg = front, +90 deg = ped left, 180 deg = back, -90 deg = ped right, vertical offset `dz` in metres,
/// and `raw_bone` to aim directly at a limb joint instead of lerping down the limb).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParlorPreset {
    /// Bone name (empty = view's own target, e.g. torso side).
    pub bone: &'static str,
    /// Distance in metres at 32 deg FOV.
    pub dist: f32,
    /// Anatomical azimuth in degrees.
    pub az_deg: f32,
    /// Vertical target offset in metres (+ = up).
    pub dz: f32,
    /// Aim directly at `bone` joint without `cam_frame::limb_end` lerp (e.g. knee = `skel_*_calf`, elbow = `skel_*_forearm`).
    pub raw_bone: bool,
}

const fn pp(bone: &'static str, dist: f32, az_deg: f32) -> ParlorPreset {
    ParlorPreset { bone, dist, az_deg, dz: 0.0, raw_bone: false }
}

const fn pp_ext(bone: &'static str, dist: f32, az_deg: f32, dz: f32, raw_bone: bool) -> ParlorPreset {
    ParlorPreset { bone, dist, az_deg, dz, raw_bone }
}

const PRESET_BASE: usize = 1;

macro_rules! parlor_presets {
    ($($name:ident = $preset:expr,)*) => {
        #[derive(Clone, Copy)]
        enum P {
            $($name,)*
        }

        pub const PARLOR_PRESETS: &[ParlorPreset] = &[$($preset),*];
    };
}

parlor_presets! {
    // Face & ears (compensate for Mandy's slight rightward head turn in idle pose)
    FaceSideR = pp("skel_head", 0.55, -40.0),
    FaceSideL = pp("skel_head", 0.55, 41.0),
    FaceFront = pp("skel_head", 0.55, 0.0),
    EarL = pp_ext("earrig_l_lobe", 0.50, 95.0, 0.02, false), // left ear front/side
    EarR = pp_ext("earrig_r_lobe", 0.50, -55.0, 0.02, false), // right ear front/side
    EarBackL = pp_ext("earrig_l_lobe", 0.50, 130.0, 0.02, false), // behind left ear
    EarBackR = pp_ext("earrig_r_lobe", 0.50, -125.0, 0.02, false), // behind right ear
    // Neck
    NeckSideR = pp("skel_neck1", 0.52, -74.0),
    NeckSideL = pp("skel_neck1", 0.52, 79.0),
    NeckFront = pp_ext("skel_neck1", 0.56, 0.0, -0.02, false),
    NeckBack = pp("skel_neck1", 0.56, 180.0), // nape / upper-mid
    // Torso front & sides
    Chest = pp_ext("skel_spine3", 0.85, 0.0, 0.12, false), // upper chest / sternum, raised above bra line
    Collar = pp_ext("skel_neck1", 0.68, 0.0, -0.06, false), // collarbone left/right/centre
    SternumFullFront = pp("skel_spine3", 1.20, 0.0),
    Abdomen = pp("skel_spine2", 0.94, 0.0),
    ObliqueL = pp_ext("skel_spine2", 0.82, 55.0, 0.05, false), // front-3/4 past hanging arm
    ObliqueR = pp_ext("skel_spine2", 0.82, -55.0, 0.05, false), // front-3/4 past hanging arm
    // Back
    BackFull = pp("skel_spine3", 1.20, 180.0),
    BackUpper = pp_ext("skel_spine3", 0.92, 180.0, 0.15, false), // shoulder blades / traps
    BackLower = pp_ext("skel_pelvis", 0.82, 180.0, 0.12, false), // lower back above hips
    Butt = pp("skel_pelvis", 0.79, 180.0),
    // Arms
    UpperArmOuterL = pp("skel_l_upperarm", 0.78, 72.0),
    UpperArmOuterR = pp("skel_r_upperarm", 0.78, -72.0),
    ShoulderL = pp("skel_l_upperarm", 0.85, 73.0),
    ShoulderR = pp("skel_r_upperarm", 0.85, -73.0),
    ArmSleeveL = pp_ext("skel_l_forearm", 1.15, 70.0, 0.0, true), // elbow midpoint, full shoulder-to-wrist sleeve
    ArmSleeveR = pp_ext("skel_r_forearm", 1.15, -70.0, 0.0, true),
    BackUpperArmL = pp("skel_l_upperarm", 0.72, 135.0),
    BackUpperArmR = pp("skel_r_upperarm", 0.72, -135.0),
    InnerBicepL = pp("skel_l_upperarm", 0.65, 22.0), // same-side front-3/4, avoids chest occlusion
    InnerBicepR = pp("skel_r_upperarm", 0.65, -22.0),
    InsideElbowL = pp_ext("skel_l_forearm", 0.79, -25.0, 0.0, true),
    InsideElbowR = pp_ext("skel_r_forearm", 0.79, 25.0, 0.0, true),
    ElbowBackL = pp_ext("skel_l_forearm", 0.65, 155.0, 0.0, true), // raw elbow joint from rear-outer
    ElbowBackR = pp_ext("skel_r_forearm", 0.65, -155.0, 0.0, true),
    ForearmOuterL = pp("skel_l_forearm", 0.72, 68.0),
    ForearmOuterR = pp("skel_r_forearm", 0.72, -75.0),
    ForearmInnerL = pp("skel_l_forearm", 0.60, -35.0), // diagonal across front onto palm-side
    ForearmInnerR = pp("skel_r_forearm", 0.60, 35.0),
    ForearmBackL = pp("skel_l_forearm", 0.68, 158.0), // rear-outer so hip doesn't clip forearm
    ForearmBackR = pp("skel_r_forearm", 0.68, -158.0),
    // Wrists & hands
    WristInnerL = pp_ext("skel_l_hand", 0.50, 14.0, 0.03, true), // raw wrist joint from same-side front
    WristInnerR = pp_ext("skel_r_hand", 0.50, -14.0, 0.03, true),
    WristOuterL = pp_ext("skel_l_hand", 0.52, 75.0, 0.03, true),
    WristOuterR = pp_ext("skel_r_hand", 0.52, -75.0, 0.03, true),
    WristBackL = pp_ext("skel_l_hand", 0.52, 130.0, 0.03, true),
    WristBackR = pp_ext("skel_r_hand", 0.52, -130.0, 0.03, true),
    HandL = pp_ext("skel_l_hand", 0.46, 78.0, -0.05, false), // side-on back of hand & fingers, clears hip
    HandR = pp_ext("skel_r_hand", 0.46, -78.0, -0.05, false),
    // Legs, knees, ankles & feet
    ThighFrontL = pp("skel_l_thigh", 0.97, 0.0),
    ThighFrontR = pp("skel_r_thigh", 0.97, 0.0),
    HipOuterThighL = pp("skel_l_thigh", 0.88, 52.0), // front-3/4 clears hanging hand
    HipOuterThighR = pp("skel_r_thigh", 0.88, -52.0),
    KneeFrontL = pp_ext("skel_l_calf", 0.85, 0.0, 0.0, true), // raw knee joint, no calf lerp
    KneeFrontR = pp_ext("skel_r_calf", 0.85, 0.0, 0.0, true),
    KneeBackL = pp_ext("skel_l_calf", 0.85, 180.0, 0.0, true),
    KneeBackR = pp_ext("skel_r_calf", 0.85, 180.0, 0.0, true),
    CalfInnerL = pp("skel_l_calf", 0.72, -32.0), // angled across gap onto inner calf
    CalfInnerR = pp("skel_r_calf", 0.72, 32.0),
    CalfFrontL = pp("skel_l_calf", 0.95, 0.0),
    CalfFrontR = pp("skel_r_calf", 0.95, 0.0),
    CalfOuterL = pp("skel_l_calf", 0.95, 70.0),
    CalfOuterR = pp("skel_r_calf", 0.95, -70.0),
    AnkleOuterL = pp_ext("skel_l_foot", 0.65, 60.0, 0.06, false),
    AnkleOuterR = pp_ext("skel_r_foot", 0.65, -60.0, 0.06, false),
    AnkleInnerL = pp_ext("skel_l_foot", 0.52, -74.0, 0.06, false),
    AnkleInnerR = pp_ext("skel_r_foot", 0.52, 74.0, 0.06, false),
    AnkleBackL = pp_ext("skel_l_foot", 0.65, 180.0, 0.08, false),
    AnkleBackR = pp_ext("skel_r_foot", 0.65, 180.0, 0.08, false),
    FootL = pp("skel_l_foot", 0.48, 0.0),
    FootR = pp("skel_r_foot", 0.48, 0.0),
    BackLegL = pp("skel_l_calf", 1.00, 180.0),
    BackLegR = pp("skel_r_calf", 1.00, 180.0),
    BackThighL = pp("skel_l_thigh", 1.00, 180.0),
    BackThighR = pp("skel_r_thigh", 1.00, 180.0),
}

fn preset_bits(p: P) -> Code {
    let idx = PRESET_BASE + (p as usize);
    debug_assert!(idx < 128);
    (((idx & 0x0F) as Code) << 8) | ((((idx >> 4) & 0x07) as Code) << 13)
}

fn code_preset_index(code: Code) -> usize {
    usize::from((code >> 8) & 0x0F) | (usize::from((code >> 13) & 0x07) << 4)
}

pub fn bone_id(name: &str) -> u32 {
    let mut h: u32 = 0;
    for b in name.bytes() {
        h = h.wrapping_add(u32::from(b.to_ascii_lowercase()));
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

/// Parlor-calibrated camera preset encoded in `code`, if any.
pub fn code_preset(code: Code) -> Option<ParlorPreset> {
    let i = code_preset_index(code);
    (i >= PRESET_BASE).then(|| PARLOR_PRESETS.get(i - PRESET_BASE).copied()).flatten()
}

/// The aim of a code: (bone id, distance m), None = the view's own framing.
pub fn code_aim(code: Code) -> Option<(u32, f32)> {
    code_preset(code).map(|p| (bone_id(p.bone), p.dist))
}

/// Packed `section_cam::AIM` word for `code`: low 32 bits bone id (0 = view target), high 32 bits distance f32 bits.
pub fn code_aim_word(code: Code) -> u64 {
    code_aim(code).map_or(0, |(b, d)| u64::from(b) | (u64::from(d.to_bits()) << 32))
}

/// True when card capture should temporarily swap loose female hair to the tied-up parlor bun (`PARLOR_UPDO`) so
/// hair never hides earrings, ear tattoos, neck tattoos, collarbone/chest tattoos, or back tattoos (owner 12-14).
pub fn code_needs_updo(code: Code) -> bool {
    let v = code_view(code);
    if v == V_EAR || v == V_NECK {
        return true;
    }
    if code & PARLOR_BIT != 0 {
        let idx = code_preset_index(code);
        return idx == PRESET_BASE + P::BackUpper as usize
            || idx == PRESET_BASE + P::BackFull as usize
            || idx == PRESET_BASE + P::Collar as usize;
    }
    false
}

/// Exact camera azimuth (radians, 0 = front, + = ped left, - = ped right): parlor-calibrated preset when set,
/// else the coarse quadrant turn (`quadrant_facing`).
pub fn code_facing(code: Code) -> f32 {
    match code_preset(code) {
        Some(p) => p.az_deg.to_radians(),
        None => quadrant_facing(code_quadrant(code)),
    }
}

/// A job's view code: the section view index (low 4 bits) and the side the camera looks from (bits 4..5): 0 front,
/// 1 the character's left, 2 back, 3 the character's right. Each code has its own base picture and exposure, and the
/// queue groups jobs by code, so the tattoos of one place are taken together with one turn and one strip.
/// Set in the view code of every tattoo job: the copy is in parlor mode for these (`probe_logic::PARLOR_CAPTURE`), and
/// the queue's view grouping puts every tattoo after all other cards, one block (owner 12-11).
pub const PARLOR_BIT: Code = 0x40;
/// Set in the view code of every Nails job: the copy holds the nail pose (`anim_play::NAILS_CAPTURE`) and the queue's
/// grouping makes Nails one block after every other card (owner 12-11).
pub const NAILS_BIT: Code = 0x80;
/// Set in the view code of a tattoo job the Mandy parlor copy cannot show (the title's fit lookup refused it on her
/// body, or the plan moved the whole block; owner 12-11 option A): it is taken on the clean Lucia copy. Its own group,
/// so the stand-in changes once per group, not per card.
pub const LUCIA_BIT: Code = 0x1000;

/// The view code a tattoo job gets from the parlor plan: `LUCIA_BIT` when it is shown on Lucia (`on_lucia`), else
/// without it; codes of other jobs unchanged.
pub fn parlor_code(code: Code, on_lucia: bool) -> Code {
    if code & PARLOR_BIT == 0 {
        return code;
    }
    if on_lucia {
        code | LUCIA_BIT
    } else {
        code & !LUCIA_BIT
    }
}

/// The index's variation column for a card taken on the Mandy parlor copy (owner 12-11: Lucia's tattoo catalog, marked
/// "shown on Mandy"): the catalog's label with the note, cut to the column's 64 bytes keeping the note whole.
pub fn shown_on(variation: Option<String>, model: &str) -> Option<String> {
    let note = format!("shown on {model}");
    let Some(v) = variation.filter(|v| !v.is_empty()) else { return Some(note) };
    let room = 64usize.saturating_sub(note.len() + 3);
    let mut cut = String::new();
    for ch in v.chars() {
        if cut.len() + ch.len_utf8() > room {
            break;
        }
        cut.push(ch);
    }
    Some(format!("{} ({note})", cut.trim_end()))
}

/// The body key the capture files its cards under and picks its gender filter / framing from. Normally the played ped's
/// model. With the partner diagnostic (`card_capture_target = partner`) the copy is the other lead's model while the
/// player stays the played lead, so the copy's own model is the body (12-13 run8b: Jason copy filed under Lucia's key,
/// female items worn on him, gender framing of the wrong body). A parlor copy stays the player's key.
pub fn capture_body(player: Option<u64>, copy_model: u64, copy_is_ours: bool, parlor: bool, partner_diag: bool) -> Option<u64> {
    if partner_diag && copy_is_ours && !parlor && copy_model != 0 {
        Some(copy_model)
    } else {
        player
    }
}

/// Categories captured on both bodies whatever their catalog gender: hair and facial hair have cross-body mesh
/// patches (`villain-wear-meshpatch`, 12-13 cross-body remesh), hair colour is a tint on whatever hair is worn.
pub fn cross_body_ok(category: &str) -> bool {
    matches!(category, "Hairstyles" | "Facial Hair" | "Hair Color")
}

/// The view code of a Nails card: the hand, from the front, in the nail pose.
pub fn nails_code() -> Code {
    aim_code(V_HAND, 0) | NAILS_BIT
}

/// The view code of a Toenails card: close-up top-down on the left foot and toes.
pub fn toenails_code() -> Code {
    aim_code(V_FEET, 0) | preset_bits(P::FootL)
}

/// Close-up views (ear, wrist, hand): idle motion fills a bigger share of the picture, so a pair is also settled at
/// the looser `CLOSE_*` measures (owner 12-11: five "unstable" failures at hand, ear and wrist).
pub fn close_up(code: Code) -> bool {
    matches!(code_view(code), V_EAR | V_WRIST | V_HAND | V_FACE)
}
pub const CLOSE_LOW_MEAN: f32 = 5.0;
pub const CLOSE_LOW_FRAC: f32 = 0.06;
pub const CLOSE_MEAN: f32 = 4.0;

pub fn aim_code(view: u8, quadrant: u8) -> Code {
    Code::from(view & 0x0F) | (Code::from(quadrant & 3) << 4)
}
pub fn code_view(code: Code) -> u8 {
    (code & 0x0F) as u8
}
pub fn code_quadrant(code: Code) -> u8 {
    ((code >> 4) & 3) as u8
}
/// The camera's turn of a side, radians, in `section_cam::facing_of`'s convention (+pi/2 = the character's left).
pub fn quadrant_facing(q: u8) -> f32 {
    use std::f32::consts::{FRAC_PI_2, PI};
    [0.0, FRAC_PI_2, PI, -FRAC_PI_2][(q & 3) as usize]
}

/// The quadrant of a camera turn in `quadrant_facing`'s convention (the nearest of front, left, back, right).
pub fn facing_quadrant(facing: f32) -> u8 {
    use std::f32::consts::FRAC_PI_2;
    ((facing / FRAC_PI_2).round() as i32).rem_euclid(4) as u8
}

const V_WHOLE: u8 = 0;
const V_UPPER: u8 = 1;
const V_LEGS: u8 = 2;
const V_FEET: u8 = 3;
const V_FACE: u8 = 5;
const V_NECK: u8 = 6;
const V_EAR: u8 = 7;
const V_WRIST: u8 = 8;
const V_HAND: u8 = 9;
const V_HIPS: u8 = 10;

/// The words of a tattoo place id's source ("tattoonecklt" -> neck, lt), longest match first (Modmee's place words,
/// core tattoo_places). Unknown letters end the split (None).
fn place_words(src: &str) -> Option<Vec<&'static str>> {
    // 12-13: + the words of the 36 places named from Menyoo's slots (cheekbone, forehead, butt, body, head, inn = inner,
    // a / b = the second and third piece of one place, "armlwrart")
    const W: [&str; 43] = [
        "cheekbone", "forehead", "fingers", "shoulder", "stomach", "temple", "collar", "sleeve", "elbow", "ankle", "thumb", "torso", "wrist", "chest", "knee",
        "neck", "back", "face", "brow", "butt", "body", "head", "feet", "hand", "ribs", "full", "arm", "ear", "hip", "leg", "lwr", "upr", "bck", "out", "frt",
        "ctr", "mid", "inn", "lt", "rt", "in", "a", "b",
    ];
    let mut rest = src.strip_prefix("tattoo")?;
    let mut out = Vec::new();
    'outer: while !rest.is_empty() {
        for w in W {
            if let Some(r) = rest.strip_prefix(w) {
                out.push(w);
                rest = r;
                continue 'outer;
            }
        }
        return None;
    }
    Some(out)
}

/// Fallback synthetic place words for uncracked metaped `+0x18` `grp=` hashes verified in the 2026-12-14 audit
/// (not in `cac_core::tattoo_places::PLACES` because `PLACES` enforces `joaat(word) == id`).
pub fn unnamed_tattoo_place(place_id: u32, category: &str) -> Option<&'static str> {
    match place_id {
        // Hand/knuckle tattoos (`98ac8891` Vice, `5b396320` Four Suits) sitting inside Hand L/R in metaped order
        0x1527_e13c => Some("tattoohandfingerslt"),
        0xa478_2c36 => Some("tattoohandfingersrt"),
        // Upper-back/shoulder-blade groups (`4c5656c4`/`c324feba`, `1a63fce2`, `8ed2ddd0`, `d9093af3`, `42a59ae2`)
        0x5798_9f8a | 0x60b5_31c3 | 0x2eed_ce35 => Some("tattoobackuprrt"),
        0xe534_fd0f => Some("tattoobackuprlt"),
        0xe0bb_7418 => Some("tattoobackmidlt"),
        // `0xb3a9_19f8` spans two UV sheets (`56583771` upper-left back, `9a27e503` right leg): only map back items
        0xb3a9_19f8 if category == "Back Tattoos" => Some("tattoobackuprlt"),
        // `f776a66c` Together Forever (leg tattoo with no placement block)
        0xaef4_908b => Some("tattooleguprrtlt"),
        _ => None,
    }
}

const SIDE: u8 = 4;
const NONE: [Option<P>; 3] = [None; 3];

const fn lr(l: P, r: P) -> [Option<P>; 3] {
    [Some(l), Some(r), None]
}

const fn one(p: P) -> [Option<P>; 3] {
    [Some(p), Some(p), Some(p)]
}

type Aim = (&'static [&'static str], u8, u8, [Option<P>; 3]);

const AIMS: &[(&[&str], &[Aim])] = &[
    (&["butt"], &[(&[], V_HIPS, 2, one(P::Butt))]),
    (&["ear"], &[
        (&["bck"], V_EAR, SIDE, lr(P::EarBackL, P::EarBackR)),
        (&[], V_EAR, SIDE, lr(P::EarL, P::EarR)),
    ]),
    (&["temple", "cheekbone", "forehead", "brow", "face", "head"], &[(&[], V_FACE, 0, [Some(P::FaceSideL), Some(P::FaceSideR), Some(P::FaceFront)])]),
    (&["body"], &[(&[], V_UPPER, 0, one(P::SternumFullFront))]),
    (&["neck"], &[
        (&["bck"], V_NECK, 2, one(P::NeckBack)),
        (&["ctr", "full"], V_NECK, 0, one(P::NeckFront)),
        (&["rt"], V_NECK, 3, one(P::NeckSideR)),
        (&["lt"], V_NECK, 1, one(P::NeckSideL)),
        (&[], V_NECK, 0, one(P::NeckFront)),
    ]),
    (&["back"], &[
        (&["lwr"], V_HIPS, 2, one(P::BackLower)),
        (&["upr"], V_UPPER, 2, one(P::BackUpper)),
        (&[], V_UPPER, 2, one(P::BackFull)),
    ]),
    (&["ribs", "torso sided"], &[(&[], V_UPPER, SIDE, lr(P::ObliqueL, P::ObliqueR))]),
    (&["stomach"], &[(&[], V_UPPER, 0, one(P::Abdomen))]),
    (&["collar"], &[
        (&["full"], V_UPPER, 0, one(P::SternumFullFront)),
        (&[], V_UPPER, 0, one(P::Collar)),
    ]),
    (&["chest", "torso"], &[
        (&["full", "torso"], V_UPPER, 0, one(P::SternumFullFront)),
        (&[], V_UPPER, 0, one(P::Chest)),
    ]),
    (&["hip"], &[(&[], V_HIPS, SIDE, lr(P::HipOuterThighL, P::HipOuterThighR))]),
    (&["hand", "fingers", "thumb"], &[
        (&["bck"], V_HAND, 2, lr(P::HandL, P::HandR)),
        (&[], V_HAND, SIDE, lr(P::HandL, P::HandR)),
    ]),
    (&["wrist"], &[
        (&["inn", "frt"], V_WRIST, 0, lr(P::WristInnerL, P::WristInnerR)),
        (&["bck"], V_WRIST, 2, lr(P::WristBackL, P::WristBackR)),
        (&[], V_WRIST, SIDE, lr(P::WristOuterL, P::WristOuterR)),
    ]),
    (&["shoulder"], &[(&[], V_UPPER, SIDE, lr(P::ShoulderL, P::ShoulderR))]),
    (&["both arm"], &[
        (&["bck"], V_UPPER, 2, one(P::BackFull)),
        (&[], V_UPPER, 0, one(P::SternumFullFront)),
    ]),
    (&["arm sleeve"], &[(&[], V_UPPER, SIDE, lr(P::ArmSleeveL, P::ArmSleeveR))]),
    (&["elbow"], &[
        (&["bck"], V_UPPER, 2, lr(P::ElbowBackL, P::ElbowBackR)),
        (&[], V_UPPER, 0, lr(P::InsideElbowL, P::InsideElbowR)),
    ]),
    (&["arm upr"], &[
        (&["bck"], V_UPPER, 2, lr(P::BackUpperArmL, P::BackUpperArmR)),
        (&["inn", "frt"], V_UPPER, 0, lr(P::InnerBicepL, P::InnerBicepR)),
        (&[], V_UPPER, SIDE, lr(P::UpperArmOuterL, P::UpperArmOuterR)),
    ]),
    (&["arm"], &[
        (&["bck"], V_UPPER, 2, lr(P::ForearmBackL, P::ForearmBackR)),
        (&["inn", "frt"], V_UPPER, 0, lr(P::ForearmInnerL, P::ForearmInnerR)),
        (&[], V_UPPER, SIDE, lr(P::ForearmOuterL, P::ForearmOuterR)),
    ]),
    (&["ankle"], &[
        (&["bck"], V_FEET, 2, lr(P::AnkleBackL, P::AnkleBackR)),
        (&["out"], V_FEET, SIDE, lr(P::AnkleOuterL, P::AnkleOuterR)),
        (&["inn"], V_FEET, 0, lr(P::AnkleInnerL, P::AnkleInnerR)),
        (&[], V_FEET, 0, lr(P::AnkleOuterL, P::AnkleOuterR)),
    ]),
    (&["feet"], &[(&[], V_FEET, 0, lr(P::FootL, P::FootR))]),
    (&["both leg", "both knee"], &[(&["bck"], V_LEGS, 2, NONE), (&[], V_LEGS, 0, NONE)]),
    (&["leg sleeve"], &[(&[], V_LEGS, 0, NONE)]),
    (&["knee"], &[
        (&["bck"], V_LEGS, 2, lr(P::KneeBackL, P::KneeBackR)),
        (&[], V_LEGS, 0, lr(P::KneeFrontL, P::KneeFrontR)),
    ]),
    (&["leg upr"], &[
        (&["bck"], V_LEGS, 2, lr(P::BackThighL, P::BackThighR)),
        (&["out"], V_LEGS, SIDE, lr(P::HipOuterThighL, P::HipOuterThighR)),
        (&[], V_LEGS, 0, lr(P::ThighFrontL, P::ThighFrontR)),
    ]),
    (&["leg"], &[
        (&["bck"], V_LEGS, 2, lr(P::BackLegL, P::BackLegR)),
        (&["inn"], V_LEGS, 0, lr(P::CalfInnerL, P::CalfInnerR)),
        (&["out"], V_LEGS, SIDE, lr(P::CalfOuterL, P::CalfOuterR)),
        (&[], V_LEGS, 0, lr(P::CalfFrontL, P::CalfFrontR)),
    ]),
];

/// Where the card camera looks for a tattoo (parlor-calibrated azimuth, distance, and target bone from
/// `place_src`, else from its category). Returns `aim_code(view, quadrant) | PARLOR_BIT | preset_bits(...)`.
pub fn tattoo_aim(place_src: Option<&str>, category: &str) -> Code {
    if let Some(w) = place_src.and_then(place_words) {
        let has = |x: &str| w.contains(&x);
        let both = has("lt") && has("rt");
        let side = if both || has("inn") { 0 } else if has("lt") { 1 } else if has("rt") { 3 } else { 0 };
        let named = |alts: &[&str]| alts.is_empty() || alts.iter().any(|alt| alt.split(' ').all(|x| has(x) || (x == "both" && both) || (x == "sided" && side != 0)));
        let aim = AIMS.iter().find(|(area, _)| named(area)).and_then(|(_, aims)| aims.iter().find(|a| named(a.0)));
        if let Some(&(_, v, q, [l, r, n])) = aim {
            let p = if has("rt") { r } else if has("lt") { l } else { n };
            return aim_code(v, if q == SIDE { side } else { q }) | PARLOR_BIT | p.map_or(0, preset_bits);
        }
    }
    let area = category.strip_suffix(" Tattoos").unwrap_or(category);
    let (v, q) = match area {
        "Back" => (V_UPPER, 2),
        "Left Arm" => (V_UPPER, 1),
        "Right Arm" => (V_UPPER, 3),
        "Torso" => (V_UPPER, 0),
        "Left Leg" | "Right Leg" => (V_LEGS, 0),
        "Back of Left Leg" | "Back of Right Leg" => (V_LEGS, 2),
        "Neck" => (V_NECK, 0),
        "Face" => (V_FACE, 0),
        _ => (V_WHOLE, 0),
    };
    aim_code(v, q) | PARLOR_BIT
}


// ------------------------------------------------------------------------------------------------------ config

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// Cards on screen, then strip/hovered variations, then the catalog grouped by view.
    Demand,
    /// The catalog in its own order only.
    Catalog,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub on: bool,
    pub order: Order,
    /// The owner has not touched the menu for this long before capture starts or resumes.
    pub idle_ms: u64,
    pub ignore_input: bool,
    /// The copy shows the asked state and its worn list has not changed for this long before the shot
    /// (`card_capture_settle_ms`, default `SETTLE_MS`).
    pub settle_ms: u64,
    /// `card_capture_stream_check = on` (default off): a pair that is still sharpening is not settled.
    pub stream_check: bool,
    /// `card_capture_fast = on` (default off, owner 12-11 "speed up the capture"): the settle counts from the item
    /// showing (not from the worn list's read-back), `FAST_SETTLE_MS` unless `card_capture_settle_ms` says otherwise,
    /// the streaming check on, and `FAST_STABLE_RUN` stable pairs in a row before the picture is kept.
    pub fast: bool,
    /// Stable pairs in a row needed (1 normally, `FAST_STABLE_RUN` with `fast`).
    pub stable_run: u8,
    /// `card_capture_prefetch = on` (default off; on with `fast`): while an item is photographed, the next item's look
    /// is built and loaded ahead on the copy's script (Modmee thumbs.inc prefetch).
    pub prefetch: bool,
    /// `card_capture_slow_time_scale` in percent (default 20 = 0.2; 100 = off): the title's time scale while a view that
    /// needs it is photographed (`needs_slow`). Hair keeps moving on face, neck and ear views at normal speed.
    pub slow_pct: u8,
    /// `card_capture_skip = Tattoos, Nails, Underwear` (owner 12-11: run the other blocks while one is not ready): the
    /// listed words, lower-cased (`skipped`).
    pub skip: Vec<String>,
    /// `card_capture_retake = Hairstyles, Dresses & Jumpsuits` (owner 12-13: "a lot of the cards aren't very well done"):
    /// categories (same word rule as `skip`) whose existing pictures are taken again; the new index line wins.
    pub retake: Vec<String>,
    /// `card_capture_retake_since = <unix seconds>`: a retake picture taken at or after this time counts as done, so a
    /// stopped retake carries on where it left off instead of starting over (0 = every picture in the categories again).
    pub retake_since: Option<u64>,
    /// Diagnostic (12-13 cross-body tattoo test): `card_capture_only = <hex ids>` captures only these items; empty = all.
    pub only: Vec<u32>,
    /// Sentinel `card_capture_only = outfits`: exclude regular catalog items from the queue so only outfit jobs run.
    pub only_outfits: bool,
    /// `card_capture_all_variations = on` (default off): bypass `lead_jobs` so every variation in every browser card is queued.
    pub all_variations: bool,
    pub salon: bool,
    pub on_player: bool,
    pub partner: bool,
    /// Diagnostic turn added to every capture side, degrees (`card_capture_facing_turn_deg`, default none; 12-13: are the
    /// blank arm tattoo cards shot from the wrong side?). Never set for real captures.
    pub facing_turn_deg: Option<f32>,
}

/// Default of `card_capture_slow_time_scale` (percent).
pub const SLOW_PCT: u8 = 20;
/// Lowest accepted (the world freeze never goes below 0.05 either: SET_TIME_SCALE(0) locks the scale).
pub const SLOW_MIN_PCT: u8 = 5;

/// The time scale a view is photographed at, None = normal speed. Face, neck and ear always (hair moves there at normal
/// speed and the base never settles, owner 12-14 log B); any other view only after one of its pictures failed as
/// unstable (`escalated`). `pct` 100 = off. Pure: the host applies it through `Action::TimeScale`.
pub fn needs_slow(code: Code, escalated: bool, pct: u8) -> Option<f32> {
    if pct >= 100 {
        return None;
    }
    let always = matches!(code_view(code), V_FACE | V_NECK | V_EAR);
    (always || escalated).then(|| f32::from(pct.max(SLOW_MIN_PCT)) / 100.0)
}

impl Default for Config {
    fn default() -> Config {
        Config {
            on: false,
            order: Order::Demand,
            idle_ms: IDLE_MS,
            ignore_input: false,
            settle_ms: SETTLE_MS,
            stream_check: false,
            fast: false,
            stable_run: 1,
            prefetch: false,
            slow_pct: SLOW_PCT,
            skip: Vec::new(),
            retake: Vec::new(),
            retake_since: None,
            only: Vec::new(),
            only_outfits: false,
            all_variations: false,
            salon: false,
            on_player: false,
            partner: false,
            facing_turn_deg: None,
        }
    }
}

fn flag(text: &str, key: &str) -> bool {
    value(text, key).is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "on" | "1" | "yes" | "true"))
}

fn words(text: &str, key: &str) -> Vec<String> {
    value(text, key).map_or_else(Vec::new, |v| v.split(',').map(|w| w.trim().to_ascii_lowercase()).filter(|w| !w.is_empty()).collect())
}

pub(crate) fn setting<T>(text: &str, key: &str, w: &mut Vec<String>, expect: &str, parse: impl Fn(&str) -> Option<T>) -> Option<T> {
    let v = value(text, key)?;
    let got = parse(v);
    if got.is_none() {
        w.push(format!("{key} = {v:?}: {expect}"));
    }
    got
}

fn on_off(text: &str, key: &str, w: &mut Vec<String>) -> Option<bool> {
    setting(text, key, w, "on or off; off used", |v| match v.to_ascii_lowercase().as_str() {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    })
}

fn ranged(text: &str, key: &str, (lo, hi, default): (u64, u64, u64), w: &mut Vec<String>) -> Option<u64> {
    setting(text, key, w, &format!("{lo} to {hi}; {default} used"), |v| v.parse().ok().filter(|n| (lo..=hi).contains(n)))
}

impl Config {
    /// Reads the three keys from villain-wear-render.txt; anything else is someone else's. Returns warnings.
    pub fn parse(text: &str) -> (Config, Vec<String>) {
        let mut c = Config::default();
        let mut w = Vec::new();
        c.on = on_off(text, "card_capture", &mut w).unwrap_or(c.on);
        c.ignore_input = flag(text, "card_capture_ignore_input");
        let order = |v: &str| match v.to_ascii_lowercase().as_str() {
            "demand" => Some(Order::Demand),
            "catalog" => Some(Order::Catalog),
            _ => None,
        };
        c.order = setting(text, "card_capture_order", &mut w, "demand or catalog; demand used", order).unwrap_or(c.order);
        c.idle_ms = ranged(text, "card_capture_idle_s", (IDLE_MIN_S, IDLE_MAX_S, IDLE_MS / 1000), &mut w).map_or(c.idle_ms, |n| n * 1000);
        if on_off(text, "card_capture_fast", &mut w) == Some(true) {
            c.fast = true;
            c.settle_ms = FAST_SETTLE_MS;
            c.stream_check = true;
            c.stable_run = FAST_STABLE_RUN;
            c.prefetch = true;
        }
        c.prefetch = on_off(text, "card_capture_prefetch", &mut w).unwrap_or(c.prefetch);
        c.settle_ms = ranged(text, "card_capture_settle_ms", (SETTLE_MIN_MS, SETTLE_MAX_MS, SETTLE_MS), &mut w).unwrap_or(c.settle_ms);
        c.stream_check = on_off(text, "card_capture_stream_check", &mut w).unwrap_or(c.stream_check);
        let expect = format!("{} to 1.0 (1.0 = off); {} used", f32::from(SLOW_MIN_PCT) / 100.0, f32::from(SLOW_PCT) / 100.0);
        let slow = |v: &str| v.parse::<f32>().ok().filter(|x| x.is_finite() && (f32::from(SLOW_MIN_PCT) / 100.0..=1.0).contains(x)).map(|x| (x * 100.0).round() as u8);
        c.slow_pct = setting(text, "card_capture_slow_time_scale", &mut w, &expect, slow).unwrap_or(c.slow_pct);
        c.skip = parse_skip(text);
        c.retake = words(text, "card_capture_retake");
        c.retake_since = value(text, "card_capture_retake_since").and_then(|v| v.parse().ok());
        let only = value(text, "card_capture_only");
        c.only_outfits = only.is_some_and(|v| v.eq_ignore_ascii_case("outfits"));
        c.only = only.map_or_else(Vec::new, |v| v.split(',').filter_map(|x| u32::from_str_radix(x.trim().trim_start_matches("0x"), 16).ok()).collect());
        c.all_variations = flag(text, "card_capture_all_variations");
        c.salon = flag(text, "card_capture_salon");
        let target = value(text, "card_capture_target");
        c.on_player = target.is_some_and(|v| v.eq_ignore_ascii_case("player"));
        c.partner = target.is_some_and(|v| v.eq_ignore_ascii_case("partner"));
        c.facing_turn_deg = value(text, "card_capture_facing_turn_deg").and_then(|v| v.parse::<f32>().ok()).filter(|d| d.is_finite());
        (c, w)
    }

    pub fn wants(&self, item: u32, outfit: bool) -> bool {
        if self.only_outfits {
            outfit
        } else {
            self.only.is_empty() || self.only.contains(&item)
        }
    }
}

pub fn parse_skip(text: &str) -> Vec<String> {
    words(text, "card_capture_skip")
}

/// A category is skipped when it equals a listed word or contains it ("tattoos" skips every tattoo category).
pub fn skipped(category: &str, skip: &[String]) -> bool {
    let c = category.to_ascii_lowercase();
    skip.iter().any(|w| c == *w || c.contains(w.as_str()))
}

// ------------------------------------------------------------------------------------------------------ frame

/// The box `[left, top, right, bottom]` of a `w x h` frame where the section camera shows its target, 4:5, `CROP_H` of
/// the height. The camera is shifted sideways by `side * dist` along its right axis (section_cam `write_frame`), so the
/// target sits at `0.5 - side / (2 tan(fov/2) aspect)` of the width (vertical lens, findings/CE item 7), mid height.
pub fn crop_box(w: u32, h: u32, side: f32, fov_deg: f32) -> Option<[u32; 4]> {
    if w < 64 || h < 64 || !side.is_finite() || !fov_deg.is_finite() || !(5.0..=90.0).contains(&fov_deg) {
        return None;
    }
    let aspect = w as f32 / h as f32;
    let t = (fov_deg.to_radians() / 2.0).tan();
    let cx = (0.5 - side / (2.0 * t * aspect)) * w as f32;
    let mut ch = (h as f32 * CROP_H).round() as u32;
    let mut cw = (ch as f32 * 4.0 / 5.0).round() as u32;
    if cw > w {
        cw = w;
        ch = (cw as f32 * 5.0 / 4.0).round().min(h as f32) as u32;
    }
    let left = (cx - cw as f32 / 2.0).round().clamp(0.0, (w - cw) as f32) as u32;
    let top = (h - ch) / 2;
    Some([left, top, left + cw, top + ch])
}

/// Tight 4:5 crop around the curled left hand in the nail salon chair camera (centered on all 5
/// fingernails with clean white cushion and above the bottom-left swatch HUD).
pub fn salon_crop_box(w: u32, h: u32) -> Option<[u32; 4]> {
    if w < 64 || h < 64 {
        return None;
    }
    let ch = (h as f32 * 0.56).round() as u32;
    let cw = (ch as f32 * 4.0 / 5.0).round().min(w as f32) as u32;
    let cx = w as f32 * 0.285;
    let cy = h as f32 * 0.42;
    let left = (cx - cw as f32 * 0.5).round().clamp(0.0, (w - cw) as f32) as u32;
    let top = (cy - ch as f32 * 0.5).round().clamp(0.0, (h - ch) as f32) as u32;
    Some([left, top, left + cw, top + ch])
}

/// Area-average resize of RGBA8 (exact box weights, separable).
pub fn downscale(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Option<Vec<u8>> {
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || src.len() != sw as usize * sh as usize * 4 {
        return None;
    }
    // per destination column/row: (first source index, weights)
    let spans = |s: u32, d: u32| -> Vec<(usize, Vec<f32>)> {
        let k = s as f64 / d as f64;
        (0..d)
            .map(|i| {
                let (a, b) = (i as f64 * k, (i + 1) as f64 * k);
                let first = a.floor() as usize;
                let last = (b.ceil() as usize).min(s as usize);
                let ws: Vec<f32> = (first..last).map(|j| ((b.min(j as f64 + 1.0) - a.max(j as f64)) / k) as f32).collect();
                (first, ws)
            })
            .collect()
    };
    let (xs, ys) = (spans(sw, dw), spans(sh, dh));
    let mut mid = vec![0f32; dw as usize * sh as usize * 4];
    for y in 0..sh as usize {
        for (x, (first, ws)) in xs.iter().enumerate() {
            let mut acc = [0f32; 4];
            for (j, wgt) in ws.iter().enumerate() {
                let at = (y * sw as usize + first + j) * 4;
                for c in 0..4 {
                    acc[c] += src[at + c] as f32 * wgt;
                }
            }
            mid[(y * dw as usize + x) * 4..][..4].copy_from_slice(&acc);
        }
    }
    let mut out = vec![0u8; dw as usize * dh as usize * 4];
    for (y, (first, ws)) in ys.iter().enumerate() {
        for x in 0..dw as usize {
            let mut acc = [0f32; 4];
            for (j, wgt) in ws.iter().enumerate() {
                let at = ((first + j) * dw as usize + x) * 4;
                for c in 0..4 {
                    acc[c] += mid[at + c] * wgt;
                }
            }
            for c in 0..4 {
                out[(y * dw as usize + x) * 4 + c] = acc[c].round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Some(out)
}

/// A card-size picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Small {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

pub fn mean_abs_diff(a: &Small, b: &Small) -> f32 {
    if (a.w, a.h) != (b.w, b.h) || a.px.len() != b.px.len() || a.px.is_empty() {
        return f32::MAX;
    }
    let s: u64 = a.px.chunks_exact(4).zip(b.px.chunks_exact(4)).map(|(p, q)| (0..3).map(|i| p[i].abs_diff(q[i]) as u64).sum::<u64>()).sum();
    s as f32 / (a.px.len() / 4 * 3) as f32
}

/// Share of pixels where any channel differs by more than `thr`.
pub fn changed_frac(a: &Small, b: &Small, thr: u8) -> f32 {
    if (a.w, a.h) != (b.w, b.h) || a.px.len() != b.px.len() || a.px.is_empty() {
        return 1.0;
    }
    let n = a.px.chunks_exact(4).zip(b.px.chunks_exact(4)).filter(|(p, q)| (0..3).any(|i| p[i].abs_diff(q[i]) > thr)).count();
    n as f32 / (a.px.len() / 4) as f32
}

/// The tattoo's own mark on a card against its base (12-13, owner: "OK means the intended tattoo is demonstrably
/// visible"): the card and its base share the view, aim, pose and light, so ink shows as blocks that differ. Returns
/// (blocks of `INK_BLOCK` px whose mean RGB difference exceeds `INK_THR`, the largest block mean, the block count).
pub const INK_BLOCK: u32 = 4;
pub const INK_THR: f32 = 10.0;
pub fn ink_blocks(img: &Small, base: &Small) -> (u32, f32, u32) {
    if (img.w, img.h) != (base.w, base.h) || img.px.len() != base.px.len() || img.w < INK_BLOCK || img.h < INK_BLOCK {
        return (0, 0.0, 0);
    }
    let (bw, bh) = (img.w / INK_BLOCK, img.h / INK_BLOCK);
    let (mut over, mut max) = (0, 0.0f32);
    for by in 0..bh {
        for bx in 0..bw {
            let mut sum = 0u32;
            for y in by * INK_BLOCK..(by + 1) * INK_BLOCK {
                for x in bx * INK_BLOCK..(bx + 1) * INK_BLOCK {
                    let i = ((y * img.w + x) * 4) as usize;
                    sum += (0..3).map(|c| u32::from(img.px[i + c].abs_diff(base.px[i + c]))).sum::<u32>();
                }
            }
            let mean = sum as f32 / (3 * INK_BLOCK * INK_BLOCK) as f32;
            max = max.max(mean);
            if mean > INK_THR {
                over += 1;
            }
        }
    }
    (over, max, bw * bh)
}

/// How much two frames of a stability pair differ (for the verdict and the log).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PairDiff {
    /// Mean absolute RGB difference at card size.
    pub full: f32,
    /// The same at `LOW_W` x `LOW_H`.
    pub low: f32,
    /// Share of the low-resolution cells where a channel differs by more than `STABLE_LOW_THR`.
    pub low_changed: f32,
}

impl PairDiff {
    pub fn stable(&self) -> bool {
        self.full < STABLE_MEAN || (self.low < STABLE_LOW_MEAN && self.low_changed < STABLE_LOW_FRAC) || (self.low < DRIFT_LOW_MEAN && self.low_changed < DRIFT_LOW_FRAC)
    }

    /// The close-up measures (`close_up`).
    pub fn stable_close(&self) -> bool {
        self.full < CLOSE_MEAN || (self.low < CLOSE_LOW_MEAN && self.low_changed < CLOSE_LOW_FRAC)
    }

    /// The smaller (closer to stable) of two, by the low-resolution measures first.
    fn better(self, o: PairDiff) -> PairDiff {
        if (self.low_changed, self.low, self.full) <= (o.low_changed, o.low, o.full) {
            self
        } else {
            o
        }
    }
}

fn shrink(a: &Small) -> Option<Small> {
    downscale(&a.px, a.w, a.h, LOW_W, LOW_H).map(|px| Small { w: LOW_W, h: LOW_H, px })
}

pub fn pair_diff(a: &Small, b: &Small) -> PairDiff {
    let full = mean_abs_diff(a, b);
    match (shrink(a), shrink(b)) {
        (Some(la), Some(lb)) if full != f32::MAX => PairDiff { full, low: mean_abs_diff(&la, &lb), low_changed: changed_frac(&la, &lb, STABLE_LOW_THR) },
        _ => PairDiff { full: f32::MAX, low: f32::MAX, low_changed: 1.0 },
    }
}

fn luma(p: &[u8]) -> f32 {
    0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32
}

pub fn luma_std(a: &Small) -> f32 {
    let n = (a.px.len() / 4) as f32;
    if n == 0.0 {
        return 0.0;
    }
    let m = mean_luma(a);
    (a.px.chunks_exact(4).map(|p| luma(p) - m).map(|d| d * d).sum::<f32>() / n).sqrt()
}

/// Mean luminance (Rec. 709 weights, 0..255) of a picture; NaN for an empty one.
pub fn mean_luma(a: &Small) -> f32 {
    let n = a.px.len() / 4;
    if n == 0 {
        return f32::NAN;
    }
    a.px.chunks_exact(4).map(luma).sum::<f32>() / n as f32
}

/// Ported from Modmee thumbcap.cpp `shrink` (KLVS, Z-ROX): the mean of all colour channels is below `BLACK_MEAN`.
pub fn is_black(a: &Small) -> bool {
    let n = a.px.len() / 4;
    if n == 0 {
        return true;
    }
    let sum: u64 = a.px.chunks_exact(4).map(|p| u64::from(p[0]) + u64::from(p[1]) + u64::from(p[2])).sum();
    (sum as f32 / (3 * n) as f32) < BLACK_MEAN
}

/// Why a picture is taken again (None: keep it): "black" (Modmee's black frame, or no luma spread at all), "dark"
/// (an item far darker than its view's base).
pub fn retake_reason(img: &Small, base: Option<&Small>) -> Option<&'static str> {
    if is_black(img) || luma_std(img) < BLANK_STD {
        return Some("black");
    }
    match base {
        Some(b) if mean_luma(img) < DARK_FRAC * mean_luma(b) => Some("dark"),
        _ => None,
    }
}

/// Fine detail of a picture: mean absolute luma step to the right and downward neighbour (0..255). A texture whose
/// sharper mips stream in raises it; the camera and the copy holding still leave it alone.
pub fn detail(a: &Small) -> f32 {
    let (w, h) = (a.w as usize, a.h as usize);
    if w < 2 || h < 2 || a.px.len() < w * h * 4 {
        return 0.0;
    }
    let l = |x: usize, y: usize| luma(&a.px[(y * w + x) * 4..]);
    let mut s = 0.0f64;
    for y in 0..h - 1 {
        for x in 0..w - 1 {
            let c = l(x, y);
            s += f64::from((l(x + 1, y) - c).abs() + (l(x, y + 1) - c).abs());
        }
    }
    (s / (2 * (w - 1) * (h - 1)) as f64) as f32
}

/// The second frame of a pair is sharper than the first by more than `DETAIL_RISE` (texture still streaming in).
pub fn sharpening(first: &Small, second: &Small) -> bool {
    let (a, b) = (detail(first), detail(second));
    b > a * (1.0 + DETAIL_RISE) + DETAIL_ABS
}

/// The exposure check's next step: (`streak` of agreeing frame pairs so far, the last frame's mean luma) and a new
/// frame's luma give the new streak; settled once it reaches `EXPO_STABLE_N`.
pub fn expo_step(streak: u8, last: Option<f32>, luma: f32) -> u8 {
    match last {
        Some(l) if luma.is_finite() && l.is_finite() && (luma - l).abs() <= EXPO_TOL => streak.saturating_add(1),
        _ => 0,
    }
}

/// Quality verdict for `item` on `view`: tiny nail tips (`NAILS_BIT`) use a `0.0008` (~10 card pixels) visibility floor.
pub fn item_verdict_for(item: u32, view: Code, img: &Small, base: Option<&Small>) -> Option<&'static str> {
    let min_vis = if view & NAILS_BIT != 0 { 0.0008 } else { VISIBLE_FRAC };
    match base {
        Some(b) if !cac_core::outfits::is_outfit(item) && changed_frac(b, img, CHANGE_THR) < min_vis => Some("not_visible"),
        Some(_) => None,
        None => Some("no_base"),
    }
}

/// Share of changed pixels (`CHANGE_THR`) below which two cards of `view` count as `same_as_previous` even when
/// `pair_diff.stable()` is true. Tiny subjects (nails, face piercings, rings, ear/wrist/hand/neck close-ups, small
/// tattoos) legitimately change only ~0.1–0.4% of card pixels, which leaves whole-card `pair_diff.full < 2.5`.
fn same_prev_frac(view: Code) -> f32 {
    if view & NAILS_BIT != 0 || matches!(code_view(view), V_FACE | V_EAR | V_HAND | V_WRIST | V_NECK) || view & PARLOR_BIT != 0 {
        0.0008
    } else {
        VISIBLE_FRAC
    }
}

// ------------------------------------------------------------------------------------------------------ queue

/// One catalog item to capture (pack 0: the only pack the takeover equips from).
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub item: u32,
    /// `section_cam::view_index` of the item's category.
    pub view: Code,
    pub category: String,
    pub variation: Option<String>,
    /// 0 any, 1 male, 2 female (catalog gender).
    pub gender: u8,
    /// Optional capture key body override (e.g. a Protagonist Swap character's model key for Outfit cards).
    pub body_override: Option<u64>,
}

/// (item, pack, body model key): the capture key (ui `capture_cache::Key`).
pub type Key = (u32, u32, u64);

impl Job {
    fn key(&self, body: u64) -> Key {
        (self.item, 0, self.body_override.unwrap_or(body))
    }
}

/// One picture per browser card (owner 12-11: "we're not taking a picture of every single color variant"): only the
/// card's lead variation, the one the card shows by default (`cac_ui::models::Model::items[0]`), keeps its job; the
/// card's other variations are swatches on it and get none. A pattern the browser shows as its own card is that
/// card's lead and keeps its picture. Job order (the catalog's) is kept; `cards` = each card's items, lead first.
pub fn lead_jobs(jobs: Vec<Job>, cards: &[(&[u32], &[String])]) -> Vec<Job> {
    let leads: HashSet<u32> = cards.iter().filter_map(|(items, labels)| card_lead(items, labels)).collect();
    jobs.into_iter().filter(|j| leads.contains(&j.item)).collect()
}

/// The one variation of a card that gets a picture: its lead (`items[0]`), except on a tattoo card that comes as
/// Outline / Shaded / Colored, where the Colored one does (owner 12-11: "only take a picture of the colored variation
/// for the ones that have outline/shaded/colored variations"; the browser falls back to it for the other two).
pub fn card_lead(items: &[u32], labels: &[String]) -> Option<u32> {
    let low: Vec<String> = labels.iter().map(|l| l.to_ascii_lowercase()).collect();
    let coloured = |l: &str| l.contains("colored") || l.contains("coloured") || l.split(|c: char| !c.is_ascii_alphabetic()).any(|w| w == "color" || w == "colour");
    let tiered = low.iter().any(|l| l.contains("outline") || l.contains("shaded"));
    if tiered {
        if let Some(i) = low.iter().position(|l| coloured(l)) {
            return items.get(i).copied();
        }
    }
    items.first().copied()
}

#[derive(Default)]
pub struct Queue {
    jobs: Vec<Job>,
    by_item: HashMap<u32, usize>,
    /// Job indices sorted by (view, catalog position): the background fill of `Order::Demand`.
    by_view: Vec<usize>,
    done: HashSet<Key>,
    tries: HashMap<Key, u8>,
    /// (body, view) whose base never settled: its cards are left out for this session (12-14 overnight: a head
    /// tattoo's Face view switched the whole capture off, every batch).
    given_up: HashSet<(u64, Code)>,
}

fn view_sort_key(c: Code) -> (u8, Code) {
    let block = if c & NAILS_BIT != 0 {
        3
    } else if c & PARLOR_BIT != 0 {
        if c & LUCIA_BIT != 0 { 2 } else { 1 }
    } else {
        0
    };
    (block, c)
}

impl Queue {
    /// `jobs` in catalog order; a repeated item keeps its first job.
    pub fn new(mut jobs: Vec<Job>) -> Queue {
        let mut seen = HashSet::new();
        jobs.retain(|j| seen.insert(j.item));
        let mut q = Queue { jobs, by_item: HashMap::new(), by_view: Vec::new(), done: HashSet::new(), tries: HashMap::new(), given_up: HashSet::new() };
        q.reindex();
        q
    }

    fn reindex(&mut self) {
        self.by_item = self.jobs.iter().enumerate().map(|(i, j)| (j.item, i)).collect();
        self.by_view = (0..self.jobs.len()).collect();
        let jobs = &self.jobs;
        self.by_view.sort_by_key(|&i| (view_sort_key(jobs[i].view), i));
    }

    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    /// Replaces all queued outfit jobs with `outfits` (e.g. when switching models or Protagonist Swap characters)
    /// so stale outfit IDs and `body_override` keys never linger. Returns the number of outfit jobs now queued.
    pub fn replace_outfits(&mut self, outfits: Vec<Job>) -> usize {
        self.jobs.retain(|j| !cac_core::outfits::is_outfit(j.item) || cac_core::mat_override::preset_of(j.item).is_some());
        let before = self.jobs.len();
        let mut seen: HashSet<u32> = self.jobs.iter().map(|j| j.item).collect();
        self.jobs.extend(outfits.into_iter().filter(|j| seen.insert(j.item)));
        self.reindex();
        self.jobs.len() - before
    }

    pub fn mark_done(&mut self, k: Key) {
        self.done.insert(k);
    }

    /// One failed attempt; returns the attempts so far.
    pub fn fail(&mut self, k: Key) -> u8 {
        let n = self.tries.entry(k).or_insert(0);
        *n = n.saturating_add(1);
        *n
    }

    /// Leaves out every card of `view` for `body` (its base never settled); returns the views given up so far.
    pub fn give_up_view(&mut self, body: u64, view: Code) -> usize {
        self.given_up.insert((body, view));
        self.given_up.len()
    }

    fn eligible(&self, i: usize, body: u64, gender: u8, skip: &dyn Fn(u32) -> bool) -> bool {
        let j = &self.jobs[i];
        if self.given_up.contains(&(body, j.view)) {
            return false;
        }
        let k = j.key(body);
        !self.done.contains(&k) && self.tries.get(&k).copied().unwrap_or(0) < MAX_TRIES && (gender == 0 || j.gender == 0 || j.gender == gender || cross_body_ok(&j.category)) && !skip(j.item)
    }

    /// The next job for `body`: with `Order::Demand` the items on screen (in drawing order), then the strip and hovered
    /// items (newest first), then the catalog grouped by view; with `Order::Catalog` the catalog in order. Items not
    /// in the catalog are ignored. `skip` = the title refused the item for this body (fit table).
    ///
    /// `cur_view`: the view the camera shows now. Within each tier (on screen, strip, the fill) an item of that view
    /// goes first, so the camera changes view only when a tier has nothing left for it (owner 12-10 run 14).
    pub fn next(&self, body: u64, gender: u8, order: Order, cur_view: Option<Code>, visible: &[u32], strip: &[u32], skip: &dyn Fn(u32) -> bool) -> Option<Job> {
        let ok = |i: usize| self.eligible(i, body, gender, skip);
        let same = |i: usize| cur_view.is_some_and(|v| self.jobs[i].view == v);
        let pick = |i: usize| Some(self.jobs[i].clone());
        // the first eligible of `it`, one of the current view if there is one
        let first = |it: &mut dyn Iterator<Item = usize>| -> Option<usize> {
            let mut any = None;
            for i in it {
                if ok(i) {
                    if same(i) {
                        return Some(i);
                    }
                    any = any.or(Some(i));
                }
            }
            any
        };
        if order == Order::Demand {
            for tier in [visible, strip] {
                if let Some(i) = first(&mut tier.iter().filter_map(|it| self.by_item.get(it).copied())) {
                    return pick(i);
                }
            }
            return first(&mut self.by_view.iter().copied()).and_then(pick);
        }
        first(&mut (0..self.jobs.len())).and_then(pick)
    }

    /// New view codes from `f` (the parlor plan: `parlor_code`), the view grouping sorted again. Returns how many
    /// changed.
    pub fn retag(&mut self, f: &dyn Fn(&Job) -> Code) -> usize {
        let mut n = 0;
        for j in &mut self.jobs {
            let c = f(j);
            if c != j.view {
                j.view = c;
                n += 1;
            }
        }
        self.reindex();
        n
    }

    /// Jobs still to do for this body (for the log); `skip` items (unwearable, hidden) are not counted, as `next` does not offer them.
    pub fn remaining(&self, body: u64, gender: u8, skip: &dyn Fn(u32) -> bool) -> usize {
        (0..self.jobs.len()).filter(|&i| self.eligible(i, body, gender, skip)).count()
    }

    /// Some job with `PARLOR_BIT` (a tattoo card) is still to do for this body: the Mandy parlor copy is made only then
    /// (owner 12-11 run 37: Mandy for tattoo card captures only).
    /// `never`: items the capture will not take (the title refused or dropped them): not left, so the parlor copy is let
    /// go once only those remain (12-13: 142 such jobs kept her copy and its holds for the whole session).
    pub fn tattoos_left(&self, body: u64, gender: u8, never: &dyn Fn(u32) -> bool) -> bool {
        (0..self.jobs.len()).any(|i| self.jobs[i].view & PARLOR_BIT != 0 && self.eligible(i, body, gender, never))
    }
}

// ------------------------------------------------------------------------------------------------------ driver

/// What the takeover shows on the preview copy, as published by the title thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TkState {
    /// Nothing of the menu's on the copy (its base outfit), or base pieces being put back.
    Idle,
    Requesting(u32),
    Showing(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tk {
    pub state: TkState,
    /// When the state, the item or the copy's worn list last changed (driver clock, ms).
    pub since: u64,
    /// When the state, the item or the copy last changed, the worn list left out (`card_capture_fast`: the takeover
    /// reads the worn list back one 500 ms tick after it showed the item; the picture does not wait for that).
    pub shown: u64,
    /// The capture guard (owner 12-11: cards saved without the item on the copy): whether the copy's worn list, read
    /// the same tick, holds the shown item (Some(true) also for a whole look, which is no worn item). None = unread.
    pub worn: Option<bool>,
}

/// The capture guard: how long after the item showed the worn list may still lack it (the title's dress job lands a
/// tick later; live 12-10/11: 19 % of first readbacks lacked a good item) before the dress is retried once.
pub const NOT_WORN_GRACE_MS: u64 = 800;

/// A frame copy, converted and shrunk to card size by the worker (None = the copy failed).
#[derive(Clone, Debug, PartialEq)]
pub struct Grab {
    pub seq: u32,
    pub img: Option<Small>,
    /// `[x, y, w, h]` of the box in backbuffer pixels.
    pub crop: [u32; 4],
    /// The same picture at `HD_W` x `HD_H`, the size a saved card is stored at (the checks use `img`).
    pub hd: Option<Small>,
    /// The box at full backbuffer size, kept beside the cards until the card pack is approved (owner 12-16).
    pub full: Option<std::sync::Arc<Small>>,
}

pub struct Inputs<'a> {
    pub now: u64,
    pub menu_open: bool,
    /// Input this tick, or a takeover pick the driver did not write (the owner hovered or kept something).
    pub owner_active: bool,
    /// Identity of the preview copy when it stands, is the takeover's target and the takeover runs (no model change).
    pub copy: Option<u64>,
    /// The copy's model key.
    pub body: Option<u64>,
    /// 0 unknown, 1 male, 2 female.
    pub gender: u8,
    pub section_active: bool,
    /// Since when the section camera's framing has stood still (driver clock; None = moving or not drawing).
    pub cam_still_since: Option<u64>,
    pub tk: Tk,
    /// Items the takeover gave up on since the last tick (skip, misfit).
    pub failed: &'a [u32],
    pub grab: Option<Grab>,
    pub visible: &'a [u32],
    pub strip: &'a [u32],
    pub skip: &'a dyn Fn(u32) -> bool,
    /// The copy holds the pose the current view code asks for (the nail pose for `NAILS_BIT`); always true otherwise.
    pub pose_ready: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Capture {
    pub job: Job,
    pub body: u64,
    pub img: Small,
    pub full: Option<std::sync::Arc<Small>>,
    pub crop: [u32; 4],
    /// None = ok, else the suspect reason.
    pub qc: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Show this item on the copy (written as a takeover pick).
    Pick(u32),
    /// Take the current pick off the copy. `only_ours`: only when the latest pick is still the driver's.
    Clear { only_ours: bool },
    /// Section camera view override (None = the owner's section again).
    View(Option<Code>),
    /// The owner's camera turn and zoom back to none (canonical framing).
    ResetOrbit,
    /// The held framing is taken again from where the copy stands now (once per card, just before its shot), so an
    /// idle sway between cards does not move the face in the picture (owner 12-16).
    Reaim,
    /// Copy the box of the next presented frame (sequence number).
    Grab(u32),
    /// Load this item's look ahead (the next card), while the current one is photographed (`card_capture_prefetch`).
    Prefetch(u32),
    Save(Capture),
    Log(String),
    /// The title's time scale for the pictures of the current view: Some(x) slow, None = back to the configured one.
    /// Always None again when the view is given back (view change, pause, stop).
    TimeScale(Option<f32>),
    /// The title would not keep this item on the copy for this body (`MAX_TRIES` attempts, each `item_not_worn` or
    /// `takeover_refused`): remembered across runs so later runs skip it (owner 12-13: failed cards left the copy
    /// half dressed on screen every run). The browser still shows the item.
    Unwearable { item: u32, body: u64 },
}

/// A final failure that means the title does not draw the item on this body (dropped, refused, or worn but invisible), not a picture problem.
pub fn means_unwearable(why: &str) -> bool {
    matches!(why, "item_not_worn" | "takeover_refused" | "not_visible")
}

#[derive(Clone, Debug, PartialEq)]
enum Target {
    /// The copy in its base outfit, for this view: what each item is compared with.
    Base(Code),
    Item(Job),
}

#[derive(PartialEq)]
enum Ph {
    Wait,
    Expo { since: u64, last: Option<f32>, streak: u8 },
    Shot { first: Option<Small>, pairs: u8, best: Option<PairDiff>, run: u8 },
}

struct Attempt {
    t: Target,
    at: u64,
    seq: u32,
    ph: Ph,
    retakes: u8,
    redressed: bool,
    reshot: bool,
    aimed: bool,
}

impl Attempt {
    fn ask(&mut self, at: u64) {
        self.seq = 0;
        self.at = at;
    }
}

enum Frame<'g> {
    Waiting,
    Lost,
    Stopped,
    Got(&'g Grab),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub saved: u32,
    pub suspect: u32,
    pub failed: u32,
    pub bases: u32,
    /// Pictures taken again (black or dark).
    pub retakes: u32,
}

#[derive(Default)]
pub struct Driver {
    pub cfg: Config,
    pub queue: Queue,
    att: Option<Attempt>,
    last_active: u64,
    view: Option<Code>,
    view_at: u64,
    seq: u32,
    have_pick: bool,
    bases: HashMap<(u64, Code), Small>,
    ident: (Option<u64>, Option<u64>),
    gate: Option<&'static str>,
    grab_timeouts: u32,
    base_fails: u32,
    stopped: Option<&'static str>,
    empty_logged: bool,
    /// The view whose exposure settled since the last view change or release.
    expo_view: Option<Code>,
    /// A last gate set from outside: the photo session (photo_spot.rs) is not at its spot yet.
    hold: Option<&'static str>,
    /// Every gate but `hold` is open and something is left to capture for this body.
    held_work: bool,
    /// The item whose next item was last handed out for prefetch.
    prefetch_for: Option<u32>,
    /// The last saved card per view (item, picture).
    last_card: HashMap<Code, (u32, Small)>,
    /// The time scale last asked for (`Action::TimeScale`).
    slow: Option<f32>,
    /// (body, view) pairs where a picture failed as unstable once: slowed from then on (`needs_slow`).
    escalated: HashSet<(u64, Code)>,
    pub stats: Stats,
}

impl Driver {
    pub fn new(cfg: Config, queue: Queue) -> Driver {
        Driver { cfg, queue, gate: Some("starting"), ..Driver::default() }
    }

    /// The section view the driver wants now (None = the owner's).
    pub fn view_override(&self) -> Option<Code> {
        self.view
    }

    /// Holds the driver behind one more gate (None: open). The photo session sets it until the player and the copy
    /// stand at the photo spot.
    pub fn set_hold(&mut self, why: Option<&'static str>) {
        self.hold = why;
    }

    /// The driver would capture now but for `hold` (and something is left to capture for this body).
    pub fn waits_for_hold(&self) -> bool {
        self.hold.is_some() && self.gate == self.hold && self.held_work
    }

    /// The driver is capturing: every gate open and something left to capture (the world freeze holds the world
    /// while this is true).
    pub fn capturing(&self) -> bool {
        self.gate.is_none() && !self.empty_logged
    }

    pub fn awaited(&self) -> Option<u32> {
        self.att.as_ref().filter(|a| a.seq != 0 && a.ph != Ph::Wait).map(|a| a.seq)
    }

    /// Everything back to the owner: no state, no camera override, our pick off the copy.
    fn release(&mut self, out: &mut Vec<Action>) {
        self.att = None;
        self.expo_view = None;
        if self.view.take().is_some() {
            out.push(Action::View(None));
        }
        if std::mem::take(&mut self.have_pick) {
            out.push(Action::Clear { only_ours: true });
        }
        // nothing is loaded ahead for the owner (Prefetch 0 clears it)
        if self.prefetch_for.take().is_some() {
            out.push(Action::Prefetch(0));
        }
        // the owner may have kept something: every base is taken again
        self.bases.clear();
    }

    fn shows(t: &Target, tk: &Tk) -> bool {
        match t {
            Target::Base(_) => tk.state == TkState::Idle,
            Target::Item(j) => tk.state == TkState::Showing(j.item) || cac_core::fur::twin(j.item).is_some_and(|twin| tk.state == TkState::Showing(twin)),
        }
    }

    /// Shown AND (for an item) worn: the capture guard; a picture is only ever taken of an item the copy wears.
    fn ready(t: &Target, tk: &Tk) -> bool {
        Self::shows(t, tk) && (matches!(t, Target::Base(_)) || tk.worn == Some(true))
    }

    fn fail(&mut self, t: Target, body: u64, why: &str, out: &mut Vec<Action>) -> Option<Attempt> {
        if why.starts_with("unstable") {
            let v = match &t {
                Target::Base(v) => *v,
                Target::Item(j) => j.view,
            };
            if self.escalated.insert((body, v)) && needs_slow(v, true, self.cfg.slow_pct).is_some() {
                out.push(Action::Log(format!("card_capture: view {} unstable, its pictures are taken in slow time from now on", view_token(v))));
            }
        }
        match t {
            Target::Base(v) => {
                self.base_fails += 1;
                out.push(Action::Log(format!("card_capture: base {} failed ({why}), {} in a row", view_token(v), self.base_fails)));
                if self.base_fails >= MAX_BASE_FAILS {
                    self.base_fails = 0;
                    let n = self.queue.give_up_view(body, v);
                    out.push(Action::Log(format!("card_capture: view {} given up for this body (base never settles), {n} of {MAX_VIEWS_GIVEN_UP}", view_token(v))));
                    if n >= MAX_VIEWS_GIVEN_UP {
                        self.stop("base_never_settles", out);
                    }
                }
            }
            Target::Item(j) => {
                let n = self.queue.fail(j.key(body));
                self.stats.failed += 1;
                out.push(Action::Log(format!("card_capture: {:08x} failed ({why}), attempt {n} of {MAX_TRIES}", j.item)));
                if n >= MAX_TRIES && means_unwearable(why) {
                    out.push(Action::Unwearable { item: j.item, body });
                }
            }
        }
        None
    }

    fn name(t: &Target) -> String {
        match t {
            Target::Base(v) => format!("base {}", view_token(*v)),
            Target::Item(j) => format!("{:08x}", j.item),
        }
    }

    fn stop(&mut self, why: &'static str, out: &mut Vec<Action>) {
        self.stopped = Some(why);
        out.push(Action::Log(format!("card_capture: switched off for this session ({why})")));
        self.release(out);
    }

    fn grab(&mut self, out: &mut Vec<Action>) -> u32 {
        self.seq = self.seq.wrapping_add(1).max(1);
        out.push(Action::Grab(self.seq));
        self.seq
    }

    fn shoot(&mut self, mut a: Attempt, now: u64, out: &mut Vec<Action>) -> Option<Attempt> {
        a.ph = Ph::Shot { first: None, pairs: 0, best: None, run: 0 };
        a.seq = self.grab(out);
        a.at = now;
        Some(a)
    }

    fn frame<'g>(&mut self, a: &mut Attempt, now: u64, grab: Option<&'g Grab>, out: &mut Vec<Action>) -> Frame<'g> {
        if a.seq == 0 {
            if now >= a.at {
                a.seq = self.grab(out);
                a.at = now;
            }
            return Frame::Waiting;
        }
        match grab.filter(|g| g.seq == a.seq) {
            Some(g) => {
                self.grab_timeouts = 0;
                Frame::Got(g)
            }
            None if now > a.at + GRAB_TIMEOUT_MS => {
                self.grab_timeouts += 1;
                if self.grab_timeouts < MAX_GRAB_TIMEOUTS {
                    return Frame::Lost;
                }
                self.stop("frame_copies_never_complete", out);
                Frame::Stopped
            }
            None => Frame::Waiting,
        }
    }

    fn next(&self, i: &Inputs, skip: &dyn Fn(u32) -> bool) -> Option<Job> {
        self.queue.next(i.body.unwrap_or(0), i.gender, self.cfg.order, self.view, i.visible, i.strip, skip)
    }

    fn prefetch(&mut self, item: u32, i: &Inputs, out: &mut Vec<Action>) {
        if !self.cfg.prefetch || self.prefetch_for == Some(item) {
            return;
        }
        self.prefetch_for = Some(item);
        if let Some(n) = self.next(i, &|x| x == item || (i.skip)(x)) {
            out.push(Action::Prefetch(n.item));
        }
    }

    /// One driver step, then the time scale the open view needs (`needs_slow`), asked only when it changed. Every
    /// release (view change, gate, stop) clears the view first, so the scale always goes back with it.
    pub fn step(&mut self, i: &Inputs) -> Vec<Action> {
        let mut out = Vec::new();
        self.advance(i, &mut out);
        let want = match (self.view, self.gate.is_none() && self.stopped.is_none()) {
            (Some(v), true) => needs_slow(v, self.escalated.contains(&(i.body.unwrap_or(0), v)), self.cfg.slow_pct),
            _ => None,
        };
        if want != self.slow {
            self.slow = want;
            out.push(Action::TimeScale(want));
        }
        out
    }

    fn advance(&mut self, i: &Inputs, out: &mut Vec<Action>) {
        if i.owner_active {
            self.last_active = i.now;
        }
        // another copy (respawned) or another body: whatever was under way is void, never counted as a failure
        if (i.copy, i.body) != self.ident {
            self.ident = (i.copy, i.body);
            self.att = None;
            self.bases.clear();
            self.last_card.clear();
            self.expo_view = None;
        }
        let gate = if self.stopped.is_some() {
            self.stopped
        } else if !self.cfg.on {
            Some("off")
        } else if !i.menu_open {
            Some("menu_closed")
        } else if i.owner_active || i.now < self.last_active + self.cfg.idle_ms {
            Some("owner_active")
        } else if i.copy.is_none() {
            Some("no_preview_copy")
        } else if i.body.is_none() {
            Some("body_unknown")
        } else if !i.section_active {
            Some("no_section_camera")
        } else {
            self.hold
        };
        self.held_work = gate.is_some() && gate == self.hold && self.next(i, i.skip).is_some();
        if gate != self.gate {
            self.empty_logged = false;
            out.push(Action::Log(match gate {
                Some(g) => format!("card_capture: paused ({g})"),
                None => format!("card_capture: running ({} of {} items left for this body)", self.queue.remaining(i.body.unwrap_or(0), i.gender, i.skip), self.queue.len()),
            }));
            self.gate = gate;
        }
        if gate.is_some() && gate == self.hold && !self.held_work && !self.empty_logged {
            // every other gate is open and the hold waits on a session nobody asks for (it starts only for work)
            self.empty_logged = true;
            out.push(Action::Log(format!("card_capture: nothing to capture for this body, so the hold ({}) is not waited on ({:?})", gate.unwrap_or(""), self.stats)));
        }
        if gate.is_some() {
            return self.release(out);
        }
        let Some(mut a) = self.att.take() else { return self.begin(i, out) };
        if a.ph != Ph::Wait && !Self::ready(&a.t, &i.tk) {
            // the copy changed under the shot: wait and settle again
            a.ph = Ph::Wait;
            a.at = i.now;
            self.att = Some(a);
            return;
        }
        self.att = match a.ph {
            Ph::Wait => self.wait(a, i, out),
            Ph::Expo { .. } => self.expo(a, i, out),
            Ph::Shot { .. } => self.shot(a, i, out),
        };
    }

    fn begin(&mut self, i: &Inputs, out: &mut Vec<Action>) {
        let Some(job) = self.next(i, i.skip) else {
            if !self.empty_logged {
                self.empty_logged = true;
                out.push(Action::Log(format!("card_capture: nothing left to capture for this body ({:?})", self.stats)));
            }
            return self.release(out);
        };
        // work again after "nothing left" (a block that waited, e.g. the tattoos while the parlor copy came)
        self.empty_logged = false;
        if self.view != Some(job.view) {
            if self.view.is_none() {
                out.push(Action::ResetOrbit);
            }
            self.view = Some(job.view);
            self.expo_view = None;
            self.view_at = i.now;
            out.push(Action::View(Some(job.view)));
        }
        self.have_pick = self.bases.contains_key(&(i.body.unwrap_or(0), job.view));
        let t = if self.have_pick {
            out.push(Action::Pick(job.item));
            self.prefetch(job.item, i, out);
            Target::Item(job)
        } else {
            // the base first: our pick (or the owner's last preview) off, the copy in its own outfit
            out.push(Action::Clear { only_ours: false });
            Target::Base(job.view)
        };
        self.att = Some(Attempt { t, at: i.now, seq: 0, ph: Ph::Wait, retakes: 0, redressed: false, reshot: false, aimed: false });
    }

    fn wait(&mut self, mut a: Attempt, i: &Inputs, out: &mut Vec<Action>) -> Option<Attempt> {
        let (now, body) = (i.now, i.body.unwrap_or(0));
        let item = if let Target::Item(j) = &a.t { Some(j.item) } else { None };
        if item.is_some_and(|it| i.failed.contains(&it)) {
            return self.fail(a.t, body, "takeover_refused", out);
        }
        let shown = Self::shows(&a.t, &i.tk);
        if let (Some(it), true) = (item, shown) {
            self.prefetch(it, i, out);
        }
        let cam_still = i.cam_still_since.is_some_and(|s| now >= s + CAM_STILL_MS);
        if now > a.at + WAIT_TIMEOUT_MS {
            return self.fail(a.t, body, if shown && !cam_still { "camera_never_still" } else { "not_shown" }, out);
        }
        // a posed view (Nails) waits for the pose to hold before anything settles
        if self.view.is_some_and(|v| v & NAILS_BIT != 0) && !i.pose_ready {
            return Some(a);
        }
        // the capture guard: shown but not worn (yet): wait the grace, then dress it once more, then fail it
        if let (Some(it), true, false) = (item, shown, Self::ready(&a.t, &i.tk)) {
            if now < i.tk.shown.max(a.at) + NOT_WORN_GRACE_MS {
                return Some(a);
            }
            if std::mem::replace(&mut a.redressed, true) {
                // only a read worn list without the item counts towards `Unwearable` (an unread list is no proof)
                return self.fail(a.t, body, if i.tk.worn.is_none() { "worn_list_unread" } else { "item_not_worn" }, out);
            }
            out.push(Action::Log(format!("card_capture: {it:08x} shown but not worn ({}); dressed again", if i.tk.worn.is_none() { "worn list unread" } else { "not in the worn list" })));
            out.push(Action::Pick(it));
            a.at = now;
            return Some(a);
        }
        let from = if self.cfg.fast { i.tk.shown } else { i.tk.since };
        if !(shown && cam_still && now >= from.max(a.at) + self.cfg.settle_ms && now >= self.view_at + VIEW_SETTLE_MS) {
            return Some(a);
        }
        // once per attempt, the framing is taken again on the copy as it stands now; the shot waits for the
        // camera to stand still again (view settle + `CAM_STILL_MS`). Not for the parlor or nails cameras.
        if self.view.is_some_and(|v| v & (PARLOR_BIT | NAILS_BIT) == 0) && !std::mem::replace(&mut a.aimed, true) {
            self.view_at = now;
            out.push(Action::Reaim);
            return Some(a);
        }
        if self.expo_view == self.view {
            return self.shoot(a, now, out);
        }
        // a new view (or a fresh start, the world just held): the exposure settles first
        a.ph = Ph::Expo { since: now, last: None, streak: 0 };
        a.ask(now);
        Some(a)
    }

    fn expo(&mut self, mut a: Attempt, i: &Inputs, out: &mut Vec<Action>) -> Option<Attempt> {
        let Ph::Expo { since, last, streak } = a.ph else { return Some(a) };
        let now = i.now;
        if streak >= EXPO_STABLE_N || now >= since + EXPO_MAX_MS {
            let v = view_token(self.view.unwrap_or(0));
            out.push(Action::Log(if streak < EXPO_STABLE_N {
                format!("card_capture: exposure of view {v} not settled after {EXPO_MAX_MS} ms (last luma {}); shooting anyway", last.map_or("none".into(), |l| format!("{l:.1}")))
            } else {
                format!("card_capture: exposure of view {v} settled after {} ms (luma {:.1})", now - since, last.unwrap_or(f32::NAN))
            }));
            self.expo_view = self.view;
            return self.shoot(a, now, out);
        }
        match self.frame(&mut a, now, i.grab.as_ref(), out) {
            Frame::Waiting => {}
            Frame::Lost => a.ask(now),
            Frame::Stopped => return None,
            Frame::Got(g) => {
                let luma = g.img.as_ref().map_or(f32::NAN, mean_luma);
                a.ph = Ph::Expo { since, last: luma.is_finite().then_some(luma).or(last), streak: expo_step(streak, last, luma) };
                a.ask(now + EXPO_GAP_MS);
            }
        }
        Some(a)
    }

    fn shot(&mut self, mut a: Attempt, i: &Inputs, out: &mut Vec<Action>) -> Option<Attempt> {
        let (now, body) = (i.now, i.body.unwrap_or(0));
        let g = match self.frame(&mut a, now, i.grab.as_ref(), out) {
            Frame::Waiting => return Some(a),
            Frame::Stopped => return None,
            Frame::Lost => {
                a.ph = Ph::Wait;
                a.at = now;
                return Some(a);
            }
            Frame::Got(g) => g,
        };
        let Ph::Shot { first, pairs, best, run } = std::mem::replace(&mut a.ph, Ph::Wait) else { return Some(a) };
        let Some(img) = g.img.clone() else { return self.fail(a.t, body, "frame_copy_failed", out) };
        let Some(first) = first else {
            a.ph = Ph::Shot { first: Some(img), pairs, best, run };
            a.ask(now + PAIR_GAP_MS);
            return Some(a);
        };
        let d = pair_diff(&first, &img);
        let best = Some(best.map_or(d, |b| b.better(d)));
        let settled = d.stable() || (self.view.is_some_and(close_up) && d.stable_close());
        let sharp = self.cfg.stream_check && sharpening(&first, &img);
        let run = if settled && !sharp { run + 1 } else { 0 };
        // 12-13: five tattoo cards failed "unstable" with a settled best pair; each pair logged to see why
        out.push(Action::Log(format!(
            "card_capture: {} pair {} full {:.1} low {:.1} low_changed {:.1}% settled {settled} sharpening {sharp} run {run}",
            Self::name(&a.t), pairs + 1, d.full, d.low, d.low_changed * 100.0
        )));
        let need = self.cfg.stable_run.max(1);
        if run >= need {
            return self.finish(a, body, now, img, g, out);
        }
        if pairs + 1 < MAX_PAIRS + need - 1 {
            // the next pair starts from this frame: a picture still easing in settles later
            a.ph = Ph::Shot { first: Some(img), pairs: pairs + 1, best, run };
            a.ask(now + PAIR_GAP_MS);
            return Some(a);
        }
        let b = best.unwrap_or(d);
        let why = format!("unstable: best of {MAX_PAIRS} pairs full {:.1} low {:.1} low_changed {:.1}%", b.full, b.low, b.low_changed * 100.0);
        self.fail(a.t, body, &why, out)
    }

    fn finish(&mut self, mut a: Attempt, body: u64, now: u64, img: Small, g: &Grab, out: &mut Vec<Action>) -> Option<Attempt> {
        let base = match &a.t {
            Target::Item(j) => self.bases.get(&(body, j.view)),
            Target::Base(_) => None,
        };
        if let Some(why) = retake_reason(&img, base) {
            if a.retakes < MAX_RETAKES {
                a.retakes += 1;
                self.stats.retakes += 1;
                // the light settles again before the next picture (Modmee: the view had not taken the light yet)
                self.expo_view = None;
                out.push(Action::Log(format!("card_capture: {} picture {why}, taken again ({} of {MAX_RETAKES})", Self::name(&a.t), a.retakes)));
                a.at = now;
                return Some(a);
            }
            if why == "black" {
                return self.fail(a.t, body, "black after retakes", out);
            }
        }
        let job = match &a.t {
            Target::Base(v) => {
                self.base_fails = 0;
                self.stats.bases += 1;
                self.bases.insert((body, *v), img);
                return None;
            }
            Target::Item(job) => job,
        };
        // the capture guard's after-check: the same picture as the last card of this view, for another item,
        // means the item most likely did not show (owner 12-11: tops saved showing the base top): taken once
        // more, then saved as suspect
        let same_as_last = self.last_card.get(&job.view).is_some_and(|(it, prev)| *it != job.item && pair_diff(prev, &img).stable() && changed_frac(prev, &img, CHANGE_THR) < same_prev_frac(job.view));
        if same_as_last && !a.reshot {
            self.stats.retakes += 1;
            out.push(Action::Log(format!("card_capture: {:08x} picture same as the previous card of view {}, taken again", job.item, view_token(job.view))));
            out.push(Action::Pick(job.item));
            a.reshot = true;
            a.at = now;
            return Some(a);
        }
        let Target::Item(job) = a.t else { return None };
        self.last_card.insert(job.view, (job.item, img.clone()));
        let qc = item_verdict_for(job.item, job.view, &img, self.bases.get(&(body, job.view))).or(same_as_last.then_some("same_as_previous"));
        if job.view & PARLOR_BIT != 0 {
            // 12-13 calibration: the tattoo's mark against this aim's base (no base: none)
            let line = match self.bases.get(&(body, job.view)) {
                Some(b) => {
                    let (over, max, n) = ink_blocks(&img, b);
                    format!("over {over} of {n} max {max:.1} changed {:.2}%", changed_frac(b, &img, CHANGE_THR) * 100.0)
                }
                None => "no base".into(),
            };
            out.push(Action::Log(format!("card_capture: {:08x} ink {line} view {} code {:#x}", job.item, view_token(job.view), job.view)));
        }
        let key = job.key(body);
        self.queue.mark_done(key);
        self.stats.saved += 1;
        if qc.is_some() {
            self.stats.suspect += 1;
        }
        out.push(Action::Log(format!("card_capture: {:08x} {} view {} saved{}", job.item, job.category, view_token(job.view), qc.map_or(String::new(), |q| format!(" as suspect ({q})")))));
        out.push(Action::Save(Capture { job, body: key.2, img: g.hd.clone().unwrap_or(img), full: g.full.clone(), crop: g.crop, qc }));
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDLE: Tk = Tk { state: TkState::Idle, since: 0, shown: 0, worn: None };

    fn never(_: u32) -> bool {
        false
    }

    fn inputs(now: u64) -> Inputs<'static> {
        Inputs { now, menu_open: true, owner_active: false, copy: Some(1), body: Some(7), gender: 0, section_active: true, cam_still_since: Some(0), tk: IDLE, failed: &[], grab: None, visible: &[], strip: &[], skip: &never, pose_ready: true }
    }

    fn drain(q: &mut Queue, gender: u8, visible: &[u32]) -> Vec<Job> {
        let (mut out, mut cur) = (Vec::new(), None);
        while let Some(j) = q.next(7, gender, Order::Demand, cur, visible, &[], &never) {
            cur = Some(j.view);
            q.mark_done((j.item, 0, 7));
            out.push(j);
        }
        out
    }

    #[test]
    fn only_wear_failures_mark_an_item_unwearable() {
        assert!(means_unwearable("item_not_worn"));
        assert!(means_unwearable("takeover_refused"));
        assert!(!means_unwearable("picture_black"));
        assert!(means_unwearable("not_visible"), "worn but drawing nothing is what the menu hides");
        assert!(!means_unwearable("worn_list_unread"));
        assert!(!means_unwearable("no_section_camera"));
    }

    #[test]
    fn config_keys_and_warnings() {
        let d = Config::default();
        assert_eq!((d.on, d.order, d.idle_ms), (false, Order::Demand, 60_000));
        let fast = Config { fast: true, settle_ms: FAST_SETTLE_MS, stream_check: true, stable_run: FAST_STABLE_RUN, prefetch: true, ..d.clone() };
        let cases = [
            ("", d.clone(), 0),
            ("card_capture = on # yes\ncard_capture_order = Catalog\nprobe_takeover = on\n", Config { on: true, order: Order::Catalog, ..d.clone() }, 0),
            ("card_capture = maybe\ncard_capture_order = random\n", d.clone(), 2),
            ("card_capture_idle_s = 6\n", Config { idle_ms: 6_000, ..d.clone() }, 0),
            ("card_capture_idle_s = 0", d.clone(), 1),
            ("card_capture_idle_s = -1", d.clone(), 1),
            ("card_capture_idle_s = soon", d.clone(), 1),
            ("card_capture_idle_s = 99999", d.clone(), 1),
            ("card_capture_settle_ms = 650\ncard_capture_stream_check = on\n", Config { settle_ms: 650, stream_check: true, ..d.clone() }, 0),
            ("card_capture_settle_ms = 10", d.clone(), 1),
            ("card_capture_settle_ms = 99999", d.clone(), 1),
            ("card_capture_settle_ms = x", d.clone(), 1),
            ("card_capture_stream_check = maybe", d.clone(), 1),
            ("card_capture_fast = on\n", fast.clone(), 0),
            ("card_capture_fast = on\ncard_capture_settle_ms = 500\ncard_capture_stream_check = off\n", Config { settle_ms: 500, stream_check: false, ..fast.clone() }, 0),
            ("card_capture_fast = on\ncard_capture_prefetch = off\n", Config { prefetch: false, ..fast }, 0),
            ("card_capture_fast = sometimes", d.clone(), 1),
            ("card_capture_slow_time_scale = 0.35\n", Config { slow_pct: 35, ..d.clone() }, 0),
            ("card_capture_slow_time_scale = 1.0\n", Config { slow_pct: 100, ..d.clone() }, 0),
            ("card_capture_slow_time_scale = 0\n", d, 1),
        ];
        for (text, want, warnings) in cases {
            let (c, w) = Config::parse(text);
            assert_eq!((c, w.len()), (want, warnings), "{text:?}");
        }
    }

    #[test]
    fn idle_threshold_comes_from_the_config() {
        for (idle_s, at, runs) in [(60u64, 59_000u64, false), (60, 60_000, true), (6, 6_000, true), (6, 5_900, false)] {
            let mut d = Driver::new(Config { on: true, idle_ms: idle_s * 1000, ..Config::default() }, queue());
            d.step(&Inputs { owner_active: true, ..inputs(1_000) });
            d.step(&inputs(1_000 + at));
            assert_eq!(d.capturing(), runs, "idle {idle_s} s, {at} ms after input");
        }
    }

    #[test]
    fn hold_gate_waits_for_the_photo_session() {
        let mut d = Driver::new(Config { on: true, idle_ms: 1_000, ..Config::default() }, queue());
        d.set_hold(Some("photo_session"));
        d.step(&Inputs { owner_active: true, ..inputs(0) });
        assert!(!d.waits_for_hold(), "owner active: not yet");
        d.step(&inputs(2_000));
        assert!(d.waits_for_hold() && !d.capturing());
        d.set_hold(None);
        let a = d.step(&inputs(2_050));
        assert!(d.capturing() && !d.waits_for_hold());
        assert!(a.iter().any(|x| matches!(x, Action::View(Some(_)))));
    }

    #[test]
    fn only_eligible_work_waits_for_the_photo_session() {
        // only female items, male body (gender 1): nothing eligible
        let mut d = Driver::new(Config { on: true, idle_ms: 1_000, ..Config::default() }, Queue::new(vec![job(1, aim_code(0, 0), "Bags", 2)]));
        let i = |now: u64, gender: u8| Inputs { gender, ..inputs(now) };
        d.set_hold(Some("photo_session"));
        d.step(&i(0, 1));
        d.step(&i(2_000, 1));
        assert!(!d.waits_for_hold());
        // no gender filter (0): the female-only job is wanted
        d.step(&i(2_200, 0));
        assert!(d.waits_for_hold());
    }

    #[test]
    fn queue_keeps_the_current_view_within_each_tier() {
        let q = queue();
        // on screen: shoes (view 3) first in drawing order, but the camera shows view 1 and a shirt is on screen too
        assert_eq!(q.next(7, 0, Order::Demand, Some(1), &[5, 1, 4], &[], &never).unwrap().item, 1);
        // no on-screen item of the current view: drawing order
        assert_eq!(q.next(7, 0, Order::Demand, Some(9), &[5, 1, 4], &[], &never).unwrap().item, 5);
        // the tiers still come first: an on-screen item of another view before a strip item of this view
        assert_eq!(q.next(7, 0, Order::Demand, Some(1), &[4], &[1], &never).unwrap().item, 4);
        // the fill continues the current view before going back to the view order
        assert_eq!(q.next(7, 0, Order::Demand, Some(3), &[], &[], &never).unwrap().item, 2);
        assert_eq!(q.next(7, 0, Order::Catalog, Some(4), &[], &[], &never).unwrap().item, 4);
        // a whole mixed run changes view once per view
        let mut views: Vec<Code> = drain(&mut queue(), 0, &[4, 2, 1, 5, 3]).iter().map(|j| j.view).collect();
        views.dedup();
        assert_eq!(views, vec![4, 3, 1]);
    }

    #[test]
    fn exposure_check() {
        assert!((mean_luma(&Small { w: 2, h: 1, px: vec![100, 100, 100, 255, 100, 100, 100, 0] }) - 100.0).abs() < 1e-3);
        assert!(mean_luma(&Small { w: 0, h: 0, px: vec![] }).is_nan());
        assert_eq!(expo_step(0, None, 50.0), 0);
        assert_eq!(expo_step(0, Some(50.0), 50.5), 1);
        assert_eq!(expo_step(1, Some(50.5), 50.9), 2);
        assert_eq!(expo_step(2, Some(50.9), 53.0), 0, "a jump starts over");
        assert_eq!(expo_step(1, Some(50.0), f32::NAN), 0);
    }

    #[test]
    fn crop_box_follows_the_side_shift() {
        // 2560x1440, lens 32, side 0.22 (upper body): target at 0.5 - 0.22/(2*0.2867*1.778) = 0.284 of the width
        let b = crop_box(2560, 1440, 0.22, 32.0).unwrap();
        let (cw, ch) = (b[2] - b[0], b[3] - b[1]);
        assert_eq!((cw, ch), (968, 1210));
        assert_eq!(b[1], (1440 - 1210) / 2);
        let cx = (b[0] + b[2]) as f32 / 2.0 / 2560.0;
        assert!((cx - 0.284).abs() < 0.01, "{cx}");
        // no side: centred; a huge side is clamped inside the frame
        let c = crop_box(2560, 1440, 0.0, 32.0).unwrap();
        assert_eq!((c[0] + c[2]) / 2, 1280);
        let d = crop_box(2560, 1440, 5.0, 32.0).unwrap();
        assert_eq!(d[0], 0);
        // a portrait frame narrower than 4:5 of 84%: width-bound
        let e = crop_box(600, 1400, 0.0, 32.0).unwrap();
        assert!(e[2] - e[0] <= 600 && e[3] - e[1] <= 1400);
        assert!(crop_box(2560, 1440, f32::NAN, 32.0).is_none());
        assert!(crop_box(2560, 1440, 0.2, 120.0).is_none());
        assert!(crop_box(32, 1440, 0.2, 32.0).is_none());
    }

    #[test]
    fn downscale_is_an_area_average() {
        // 2x2 blocks of 0 and 200 average to 100; a flat image stays flat at any ratio
        let src: Vec<u8> = (0..4 * 4).flat_map(|i| if (i % 4 + i / 4) % 2 == 0 { [0, 0, 0, 255] } else { [200, 200, 200, 255] }).collect();
        let d = downscale(&src, 4, 4, 2, 2).unwrap();
        assert!(d.chunks_exact(4).all(|p| p == [100, 100, 100, 255]));
        let flat = vec![77u8; 968 * 1210 * 4];
        let d = downscale(&flat, 968, 1210, CARD_W, CARD_H).unwrap();
        assert_eq!(d.len(), (CARD_W * CARD_H * 4) as usize);
        assert!(d.iter().all(|&v| v == 77));
        assert!(downscale(&flat, 0, 1210, 96, 120).is_none());
    }

    fn small(v: u8) -> Small {
        Small { w: CARD_W, h: CARD_H, px: (0..CARD_W * CARD_H).flat_map(|i| [v.wrapping_add((i % 7) as u8 * 9), v, v, 255]).collect() }
    }

    #[test]
    fn the_items_left_count_leaves_out_skipped_items() {
        let q = Queue::new(vec![job(1, 0, "Shirts", 0), job(2, 0, "Shirts", 0)]);
        assert_eq!(q.remaining(5, 0, &|_| false), 2);
        assert_eq!(q.remaining(5, 0, &|i| i == 2), 1);
    }

    fn job(item: u32, view: Code, cat: &str, gender: u8) -> Job {
        Job { item, view, category: cat.into(), variation: None, gender, body_override: None }
    }

    #[test]
    fn female_clothing_skips_jason_but_female_hair_does_not() {
        let mut q = Queue::new(vec![job(1, 3, "Shoes", 2), job(2, 5, "Hairstyles", 2), job(3, 5, "Facial Hair", 1), job(4, 3, "Shoes", 0), job(5, 5, "Hair Color", 2)]);
        let mut got: Vec<u32> = drain(&mut q, 1, &[]).iter().map(|j| j.item).collect();
        got.sort();
        assert_eq!(got, vec![2, 3, 4, 5], "Jason (1): female shoe out, female hair and hair colour in");
        assert_eq!(q.remaining(8, 2, &never), 5, "Lucia (2): male beard still in (hair), the rest hers or unisex");
    }

    fn queue() -> Queue {
        Queue::new(vec![job(1, 1, "Shirts", 0), job(2, 3, "Shoes", 1), job(3, 1, "Shirts", 2), job(4, 4, "Hats", 0), job(5, 3, "Shoes", 0), job(1, 9, "dup", 0)])
    }

    #[test]
    fn queue_order_demand_then_strip_then_fill_by_view() {
        let mut q = queue();
        assert_eq!(q.len(), 5, "repeated item kept once");
        let b = 7u64;
        // visible first (drawing order), skipping what does not fit the body
        assert_eq!(q.next(b, 1, Order::Demand, None, &[3, 4, 2], &[5], &never).unwrap().item, 4, "3 is female-only on a male body");
        // strip after visible
        q.mark_done((4, 0, b));
        q.mark_done((2, 0, b));
        assert_eq!(q.next(b, 1, Order::Demand, None, &[4, 2], &[5, 1], &never).unwrap().item, 5);
        // fill grouped by view: view 1 (item 1) before view 3 (item 5) before view 4
        let q2 = queue();
        let fill: Vec<u32> = drain(&mut queue(), 0, &[]).iter().map(|j| j.item).collect();
        assert_eq!(fill, vec![1, 3, 2, 5, 4]);
        // catalog order ignores demand
        assert_eq!(q2.next(b, 0, Order::Catalog, None, &[4], &[5], &never).unwrap().item, 1);
        // refused by the title, failed twice, done for this body only
        let refused = |i: u32| i == 1;
        assert_eq!(q2.next(b, 0, Order::Catalog, None, &[], &[], &refused).unwrap().item, 2);
        let mut q3 = queue();
        q3.fail((1, 0, b));
        assert_eq!(q3.next(b, 0, Order::Catalog, None, &[], &[], &never).unwrap().item, 1, "one failure: tried again");
        q3.fail((1, 0, b));
        assert_eq!(q3.next(b, 0, Order::Catalog, None, &[], &[], &never).unwrap().item, 2);
        q3.mark_done((2, 0, b));
        assert_eq!(q3.next(99, 0, Order::Catalog, None, &[], &[], &never).unwrap().item, 1, "another body has its own keys");
        assert_eq!(q3.next(b, 0, Order::Catalog, None, &[], &[], &never).unwrap().item, 3);
        assert!(q3.next(b, 0, Order::Demand, None, &[0xdead], &[], &never).is_some(), "unknown items ignored");
    }

    fn hash(x: i32, y: i32, seed: u32) -> u32 {
        let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77) ^ seed.wrapping_mul(0xC2B2_AE3D);
        h ^= h >> 15;
        h = h.wrapping_mul(0x2C1B_3C6D);
        h ^ (h >> 13)
    }

    /// A head shot at card size: a background of 8 px blocks (scenery) seen through a camera panned by `pan` px, a
    /// head (disc, hair-dark with a lighter face half) at `head_dx` px from the middle, plus per-pixel noise of up to
    /// `noise` (TAA shimmer) and an optional bright patch (an item still streaming in).
    fn scene(pan: i32, head_dx: i32, noise: u8, seed: u32, patch: bool) -> Small {
        let mut px = Vec::with_capacity((CARD_W * CARD_H * 4) as usize);
        for y in 0..CARD_H as i32 {
            for x in 0..CARD_W as i32 {
                let bx = (x + pan).div_euclid(8);
                let by = y.div_euclid(8);
                let v = 40 + (hash(bx, by, 1) % 160) as i32;
                let mut c = [v, (v * 3 / 4) + 20, 200 - v / 2];
                let (dx, dy) = (x - (48 + head_dx), y - 50);
                if dx * dx + dy * dy < 26 * 26 {
                    c = if dy > 0 { [205, 160, 130] } else { [35, 25, 20] };
                }
                if patch && (60..76).contains(&x) && (70..86).contains(&y) {
                    c = [250, 250, 250];
                }
                let n = if noise == 0 { 0 } else { (hash(x, y, seed) % (2 * noise as u32 + 1)) as i32 - noise as i32 };
                px.extend(c.iter().map(|&k| (k + n).clamp(0, 255) as u8));
                px.push(255);
            }
        }
        Small { w: CARD_W, h: CARD_H, px }
    }

    #[test]
    fn settle_check_takes_a_breathing_subject_and_noise_but_not_a_moving_picture() {
        let a = scene(0, 0, 0, 0, false);
        assert!(pair_diff(&a, &a).stable());
        // TAA shimmer: every pixel off by up to 8 between frames; the card-size mean alone would refuse it
        let n = pair_diff(&scene(0, 0, 8, 1, false), &scene(0, 0, 8, 2, false));
        assert!(n.full >= STABLE_MEAN && n.stable(), "{n:?}");
        // the copy breathes: the head moves 1 card px with the camera held still (plus shimmer)
        let b = pair_diff(&scene(0, 0, 6, 3, false), &scene(0, 1, 6, 4, false));
        assert!(b.stable(), "{b:?}");
        // run 12: the camera followed the head bone, the whole picture slid by several card px
        for pan in [3, 6] {
            let m = pair_diff(&scene(0, 0, 0, 0, false), &scene(pan, pan, 0, 0, false));
            assert!(!m.stable(), "pan {pan}: {m:?}");
        }
        // a camera still easing in by a little each frame, picture and head with it
        let e = pair_diff(&scene(0, 0, 4, 5, false), &scene(2, 2, 4, 6, false));
        assert!(!e.stable(), "{e:?}");
        // an item or texture still streaming in (a 16 x 16 card px patch)
        let s = pair_diff(&a, &scene(0, 0, 0, 0, true));
        assert!(!s.stable(), "{s:?}");
        // pictures that do not match in size are never stable
        let tiny = Small { w: 2, h: 2, px: vec![0; 16] };
        assert!(!pair_diff(&a, &tiny).stable());
    }

    /// A little world: the takeover follows picks with a delay, the overlay answers grabs the next tick.
    struct World {
        now: u64,
        tk: Tk,
        pick: Option<u32>,
        pending_grab: Option<u32>,
        log: Vec<Action>,
        frame: Small,
        /// Items the copy never wears (the capture guard's tests).
        not_worn: Vec<u32>,
        /// Every item draws the same picture.
        flat: bool,
    }

    impl World {
        fn new() -> World {
            World { now: 100_000, tk: IDLE, pick: None, pending_grab: None, log: Vec::new(), frame: small(60), not_worn: Vec::new(), flat: false }
        }
        fn run(&mut self, d: &mut Driver, ms: u64, owner: bool, copy: Option<u64>) {
            let end = self.now + ms;
            while self.now < end {
                self.now += 100;
                let grab = self.pending_grab.take().map(|seq| Grab { seq, img: Some(self.frame.clone()), crop: [1, 2, 968, 1210], hd: None, full: None });
                let i = Inputs { owner_active: owner, copy, gender: 1, tk: self.tk, grab, ..inputs(self.now) };
                for a in d.step(&i) {
                    match &a {
                        Action::Pick(it) => self.pick = Some(*it),
                        Action::Clear { .. } => self.pick = None,
                        Action::Grab(s) => self.pending_grab = Some(*s),
                        _ => {}
                    }
                    self.log.push(a);
                }
                // the takeover: the asked state shows 600 ms later; the frame shows the item
                let want = match self.pick {
                    Some(it) => TkState::Showing(it),
                    None => TkState::Idle,
                };
                if self.tk.state != want && self.now % 600 == 0 {
                    self.tk = Tk { state: want, since: self.now, shown: self.now, worn: Some(!matches!(want, TkState::Showing(it) if self.not_worn.contains(&it))) };
                    self.frame = match want {
                        TkState::Showing(_) if self.flat => small(120),
                        TkState::Showing(it) => small(60 + it as u8 * 40),
                        _ => small(60),
                    };
                }
            }
        }
        fn saves(&self) -> Vec<(u32, Option<&'static str>)> {
            self.log.iter().filter_map(|a| if let Action::Save(c) = a { Some((c.job.item, c.qc)) } else { None }).collect()
        }
    }

    #[test]
    fn shot_waits_for_the_exposure_to_settle_and_the_wait_is_bounded() {
        let first_pick = |steady_after: u64| {
            let mut driver = Driver::new(cfg_on(), Queue::new(vec![job(1, 1, "Shirts", 0)]));
            let mut w = World::new();
            let start = w.now;
            let mut luma = 60;
            while w.now < start + 10_000 && w.pick.is_none() {
                if w.pending_grab.is_some() && w.now < start + steady_after {
                    luma += 2;
                    w.frame = small(luma);
                }
                w.run(&mut driver, 100, false, Some(1));
            }
            assert_eq!(w.pick, Some(1));
            w.now - start
        };
        let [steady, ramp, changing] = [0, 4_000, 10_000].map(first_pick);
        assert!(steady < ramp && ramp < changing, "{steady}, {ramp}, {changing}");
        assert!(ramp >= 4_000 && changing < 7_000, "{ramp}, {changing}");
    }

    #[test]
    fn the_capture_guard_never_saves_an_item_the_copy_does_not_wear() {
        let mut d = driver();
        let mut w = World::new();
        w.not_worn = vec![2];
        w.run(&mut d, 60_000, false, Some(9));
        let saved: Vec<u32> = w.saves().iter().map(|s| s.0).collect();
        assert!(!saved.contains(&2), "item 2 was never on the copy: {saved:?}");
        assert!(saved.contains(&1) && saved.contains(&3), "the others are saved: {saved:?}");
    }

    #[test]
    fn a_card_the_same_as_the_previous_one_is_retaken_once_then_suspect() {
        let mut d = driver();
        let mut w = World::new();
        // every item draws the same picture (the item never showed): item 2's card equals item 1's (same view)
        w.flat = true;
        w.run(&mut d, 60_000, false, Some(9));
        let saves = w.saves();
        assert!(saves.contains(&(1, None)), "{saves:?}");
        assert!(saves.contains(&(2, Some("same_as_previous"))), "{saves:?}");
    }

    fn driver() -> Driver {
        Driver::new(Config { on: true, order: Order::Demand, ..Config::default() }, Queue::new(vec![job(1, 1, "Shirts", 0), job(2, 1, "Shirts", 0), job(3, 3, "Shoes", 0)]))
    }

    #[test]
    fn driver_takes_a_base_per_view_then_each_item_and_gives_everything_back() {
        let mut d = driver();
        let mut w = World::new();
        w.run(&mut d, 2_000, true, Some(1));
        assert!(w.log.iter().all(|a| !matches!(a, Action::Pick(_) | Action::Grab(_))), "nothing while the owner is active");
        w.run(&mut d, IDLE_MS + 60_000, false, Some(1));
        assert_eq!(w.saves(), vec![(1, None), (2, None), (3, None)]);
        assert_eq!(d.stats.bases, 2, "one base for view 1, one for view 3");
        // done: the camera and the copy are the owner's again
        assert_eq!(d.view_override(), None);
        assert!(w.pick.is_none());
    }

    #[test]
    fn invisible_item_is_saved_as_suspect_and_refused_item_fails() {
        let mut d = Driver::new(Config { on: true, order: Order::Catalog, ..Config::default() }, Queue::new(vec![job(1, 1, "Shirts", 0)]));
        let mut w = World::new();
        // the item shows but the frame never changes (occluded): suspect not_visible
        let mut steps = 0;
        while w.saves().is_empty() && steps < 600 {
            w.run(&mut d, 100, false, Some(1));
            if matches!(w.tk.state, TkState::Showing(_)) {
                w.frame = small(60);
            }
            steps += 1;
        }
        assert_eq!(w.saves(), vec![(1, Some("not_visible"))]);
        let mut d = Driver::new(cfg_on(), Queue::new(vec![job(9, 1, "Shirts", 0)]));
        let mut picks = 0;
        for now in (100_000..300_000).step_by(100) {
            let grab = Grab { seq: d.seq, img: Some(small(1)), crop: [0, 0, 1, 1], hd: None, full: None };
            let actions = d.step(&Inputs { failed: &[9], grab: Some(grab), ..inputs(now) });
            picks += actions.iter().filter(|a| matches!(a, Action::Pick(9))).count();
        }
        assert_eq!(picks, 2);
    }

    #[test]
    fn closed_menu_and_missing_camera_pause() {
        let mut d = driver();
        for (open, cam, body) in [(false, true, Some(7)), (true, false, Some(7)), (true, true, None)] {
            let out = d.step(&Inputs { menu_open: open, body, section_active: cam, ..inputs(100_000) });
            assert!(!out.iter().any(|a| matches!(a, Action::Pick(_) | Action::Grab(_))));
        }
        let mut off = Driver::new(Config::default(), queue());
        assert!(!off.step(&inputs(100_000)).iter().any(|a| matches!(a, Action::Pick(_) | Action::Clear { .. } | Action::Grab(_))));
    }

    // ---- ported from Modmee (KLVS, Z-ROX): black retake, readiness floor; our dark retake and streaming check

    fn flat(v: u8) -> Small {
        Small { w: CARD_W, h: CARD_H, px: (0..CARD_W * CARD_H).flat_map(|_| [v, v, v, 255]).collect() }
    }

    #[test]
    fn black_dark_and_sharpening_checks() {
        assert!(is_black(&flat(0)) && is_black(&flat(2)));
        assert!(!is_black(&flat(3)) && !is_black(&small(60)));
        assert_eq!(retake_reason(&flat(0), None), Some("black"));
        assert_eq!(retake_reason(&flat(80), None), Some("black"), "no luma spread at all is a blank frame");
        assert_eq!(retake_reason(&small(60), None), None);
        assert_eq!(retake_reason(&small(20), Some(&small(160))), Some("dark"));
        assert_eq!(retake_reason(&small(140), Some(&small(160))), None);
        // a blurred picture then the same picture sharp: still streaming; the same frame twice: settled
        let sharp = Small { w: CARD_W, h: CARD_H, px: (0..CARD_W * CARD_H).flat_map(|i| { let v = if (i % CARD_W / 2 + i / CARD_W / 2) % 2 == 0 { 40 } else { 200 }; [v, v, v, 255] }).collect() };
        let soft = Small { w: CARD_W, h: CARD_H, px: sharp.px.chunks_exact(4).map(|p| (p[0] as u32 + 3 * 120) / 4).flat_map(|v| [v as u8, v as u8, v as u8, 255]).collect() };
        assert!(detail(&sharp) > detail(&soft) * 2.0);
        assert!(sharpening(&soft, &sharp));
        assert!(!sharpening(&sharp, &sharp) && !sharpening(&sharp, &soft));
        assert_eq!(detail(&Small { w: 1, h: 1, px: vec![0; 4] }), 0.0);
    }

    /// Runs one item (view 1) to its end; `frame_of(n)` is the frame after the item showed, for the n-th time it
    /// showed (the copy may be re-dressed by a retake? no: it stays; n counts grabs of item frames).
    fn run_one(cfg: Config, item_frame: &dyn Fn(u32) -> Small) -> (Driver, World, u64) {
        let mut d = Driver::new(cfg, Queue::new(vec![job(1, 1, "Shirts", 0)]));
        let mut w = World::new();
        let start = w.now;
        let mut grabs = 0u32;
        let mut done_at = 0;
        for _ in 0..3000 {
            let asked = w.pending_grab;
            w.run(&mut d, 100, false, Some(1));
            if asked.is_some() && matches!(w.tk.state, TkState::Showing(_)) {
                grabs += 1;
            }
            if matches!(w.tk.state, TkState::Showing(_)) {
                w.frame = item_frame(grabs);
                // the takeover reads the worn list back one tick (about 1 s, run r17w 12-11) after it showed the item
                if w.now == w.tk.shown + 1_000 {
                    w.tk.since = w.now;
                }
            }
            if done_at == 0 && (!w.saves().is_empty() || d.stats.failed > 0) {
                done_at = w.now - start;
            }
        }
        (d, w, done_at)
    }

    fn cfg_on() -> Config {
        Config { on: true, order: Order::Catalog, idle_ms: 1_000, ..Config::default() }
    }

    #[test]
    fn a_black_picture_is_taken_again_then_kept() {
        // black for the first 3 item frames (one stability pair and a bit), then the real picture
        let (d, w, _) = run_one(cfg_on(), &|n| if n < 3 { flat(0) } else { small(140) });
        assert_eq!(w.saves(), vec![(1, None)]);
        assert!(d.stats.retakes >= 1 && d.stats.failed == 0, "{:?}", d.stats);
    }

    #[test]
    fn a_picture_black_every_time_fails_after_two_retakes() {
        let (d, w, _) = run_one(cfg_on(), &|_| flat(0));
        assert!(w.saves().is_empty());
        assert_eq!(d.stats.retakes, u32::from(MAX_RETAKES) * u32::from(MAX_TRIES), "{:?}", d.stats);
        assert_eq!(d.stats.failed, u32::from(MAX_TRIES));
    }

    #[test]
    fn a_dark_picture_is_retaken_and_then_saved_all_the_same() {
        // a black mask: far darker than the base (luma 60 +) every time; kept after the retakes
        let (d, w, _) = run_one(cfg_on(), &|_| small(8));
        assert_eq!(w.saves().len(), 1);
        assert_eq!(d.stats.retakes, u32::from(MAX_RETAKES));
        assert_eq!(d.stats.failed, 0);
    }

    #[test]
    fn a_shorter_settle_takes_the_picture_sooner() {
        let (_, w1, slow) = run_one(cfg_on(), &|_| small(140));
        let (_, w2, fast) = run_one(Config { settle_ms: 650, ..cfg_on() }, &|_| small(140));
        assert_eq!((w1.saves(), w2.saves()), (vec![(1, None)], vec![(1, None)]));
        assert!(fast + 1_500 <= slow, "fast {fast} ms, slow {slow} ms");
    }

    #[test]
    fn fast_mode_does_not_wait_for_the_worn_readback() {
        let fast_cfg = Config::parse("card_capture = on\ncard_capture_order = catalog\ncard_capture_idle_s = 1\ncard_capture_fast = on\n").0;
        let (_, w1, slow) = run_one(cfg_on(), &|_| small(140));
        let (d2, w2, fast) = run_one(fast_cfg, &|_| small(140));
        assert_eq!((w1.saves(), w2.saves()), (vec![(1, None)], vec![(1, None)]));
        // the item frame per item: default waits readback + 2.5 s; fast takes 0.3 s after showing plus two pairs
        assert!(fast + 2_500 <= slow, "fast {fast} ms, slow {slow} ms");
        assert_eq!(d2.stats.failed, 0);
    }

    #[test]
    fn fast_mode_waits_while_the_picture_still_sharpens() {
        let fast_cfg = Config { fast: true, settle_ms: FAST_SETTLE_MS, stream_check: true, stable_run: FAST_STABLE_RUN, ..cfg_on() };
        // the item's texture sharpens over its first three frames (mips streaming in), then holds
        let pic = |n: u32| {
            let k = n.min(3) as u16;
            Small { w: CARD_W, h: CARD_H, px: (0..CARD_W * CARD_H).flat_map(|i| { let hi = (i % CARD_W / 2 + i / CARD_W / 2) % 2 == 0; let v = (120 + if hi { k * 15 } else { 0 }) as u8; let v = if hi { v } else { 120 - (k * 15) as u8 }; [v, v, v, 255] }).collect() }
        };
        let (_, w, _) = run_one(fast_cfg, &pic);
        let saved: Vec<&Capture> = w.log.iter().filter_map(|a| if let Action::Save(c) = a { Some(c) } else { None }).collect();
        assert_eq!(saved.len(), 1);
        assert_eq!(detail(&saved[0].img), detail(&pic(9)), "kept only once fully sharp");
    }

    #[test]
    fn prefetch_names_the_next_item_once_per_item() {
        let mut d = Driver::new(Config { prefetch: true, ..cfg_on() }, Queue::new(vec![job(1, 1, "Shirts", 0), job(2, 1, "Shirts", 0), job(3, 1, "Shirts", 0)]));
        let mut w = World::new();
        w.run(&mut d, 60_000, false, Some(1));
        let pre: Vec<u32> = w.log.iter().filter_map(|a| if let Action::Prefetch(x) = a { Some(*x) } else { None }).collect();
        assert_eq!(pre, vec![2, 3, 0], "item 1 shows: 2 loads ahead; item 2: 3; item 3: nothing left; then cleared at the end");
        assert_eq!(w.saves().len(), 3);
        // off: none
        let mut d = Driver::new(cfg_on(), Queue::new(vec![job(1, 1, "Shirts", 0), job(2, 1, "Shirts", 0)]));
        let mut w = World::new();
        w.run(&mut d, 60_000, false, Some(1));
        assert!(!w.log.iter().any(|a| matches!(a, Action::Prefetch(_))));
    }

    #[test]
    fn one_job_per_card_lead_only() {
        let jobs: Vec<Job> = (1..=7).map(|i| job(i, 1, "Shirts", 0)).collect();
        // card A: plain 1 with colour swatches 2, 3; card B: 4 alone; card C: print 6 shown as its own card lead, 5 a
        // swatch on it; item 7 is on no card (folded away by the browser)
        let l3 = vec![String::new(), "Red".to_string(), "Blue".to_string()];
        let l1 = vec![String::new()];
        let l2 = vec!["Print".to_string(), "Red".to_string()];
        let cards: [(&[u32], &[String]); 3] = [(&[1, 2, 3], &l3), (&[4], &l1), (&[6, 5], &l2)];
        let kept: Vec<u32> = lead_jobs(jobs, &cards).iter().map(|j| j.item).collect();
        assert_eq!(kept, vec![1, 4, 6]);
        // demand order still works on the kept jobs: an on-screen card goes first
        let q = Queue::new(lead_jobs((1..=7).map(|i| job(i, 1, "Shirts", 0)).collect(), &cards));
        // a tattoo card in outline / shaded / colored: the colored one is its picture, whatever the lead
        let lab = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<String>>();
        assert_eq!(card_lead(&[10, 11, 12], &lab(&["Outline", "Shaded", "Colored"])), Some(12));
        assert_eq!(card_lead(&[10, 11, 12], &lab(&["Black Outline", "Shaded", "Full Colour"])), Some(12));
        assert_eq!(card_lead(&[10, 11], &lab(&["Color", "Outline"])), Some(10));
        assert_eq!(card_lead(&[10, 11], &lab(&["Red", "Blue"])), Some(10), "no outline / shaded: the lead");
        assert_eq!(card_lead(&[10, 11], &lab(&["Outline", "Shaded"])), Some(10), "no colored one: the lead");
        assert_eq!(card_lead(&[], &[]), None);
        assert_eq!(q.len(), 3);
        assert_eq!(q.next(7, 0, Order::Demand, None, &[6], &[], &|_| false).map(|j| j.item), Some(6));
        assert_eq!(q.next(7, 0, Order::Demand, None, &[], &[2, 3], &|_| false).map(|j| j.item), Some(1), "swatches are no jobs");
    }

    #[test]
    fn tattoos_are_aimed_by_their_place_then_their_area() {
        let a = |src: &str, cat: &str| {
            let c = tattoo_aim(Some(src), cat);
            (view_token(c), code_quadrant(c))
        };
        // the neck: its side, its back, its front (owner: "side of her neck ... pictures head-on")
        assert_eq!(a("tattoonecklt", "Neck Tattoos"), ("neck", 1));
        assert_eq!(a("tattooneckrt", "Neck Tattoos"), ("neck", 3));
        assert_eq!(a("tattooneckbck", "Neck Tattoos"), ("neck", 2));
        assert_eq!(a("tattooneckctr", "Neck Tattoos"), ("neck", 0));
        // arms: outer from the arm's side, back of the arm from behind, front from the front
        assert_eq!(a("tattooarmuprltout", "Left Arm Tattoos"), ("upper", 1));
        assert_eq!(a("tattooarmuprrtbck", "Right Arm Tattoos"), ("upper", 2));
        assert_eq!(a("tattooarmuprltfrt", "Left Arm Tattoos"), ("upper", 0));
        assert_eq!(a("tattoowristltbck", "Left Arm Tattoos"), ("wrist", 2));
        assert_eq!(a("tattoohandfingersrt", "Right Arm Tattoos"), ("hand", 3));
        // torso: front, ribs and torso side from the side, back from behind (lower back at the hips)
        assert_eq!(a("tattoochestlt", "Torso Tattoos"), ("upper", 0));
        assert_eq!(a("tattooribsrt", "Torso Tattoos"), ("upper", 3));
        assert_eq!(a("tattootorsofrt", "Torso Tattoos"), ("upper", 0), "frt is the front, not the right");
        assert_eq!(a("tattoobackupr", "Back Tattoos"), ("upper", 2));
        assert_eq!(a("tattoobacklwrctr", "Back Tattoos"), ("hips", 2));
        // legs: front, back, outer side; ankles and feet at the feet
        assert_eq!(a("tattooleguprltfrt", "Left Leg Tattoos"), ("legs", 0));
        assert_eq!(a("tattooleglwrrtbck", "Back of Right Leg Tattoos"), ("legs", 2));
        assert_eq!(a("tattooleguprrtout", "Right Leg Tattoos"), ("legs", 3));
        assert_eq!(a("tattooankleltout", "Left Leg Tattoos"), ("feet", 1));
        // ears from their side, the face from the front
        assert_eq!(a("tattoofaceearltlwr", "Face Tattoos"), ("ear", 1));
        assert_eq!(a("tattoofacebrowlt", "Face Tattoos"), ("face", 0));
        // no place known: the area, as the menu's hover; nothing known: the whole body from the front
        assert_eq!(tattoo_aim(None, "Back Tattoos"), aim_code(1, 2) | PARLOR_BIT);
        assert_eq!(tattoo_aim(None, "Right Arm Tattoos"), aim_code(1, 3) | PARLOR_BIT);
        assert_eq!(tattoo_aim(Some("tattoozzz"), "Neck Tattoos"), aim_code(6, 0) | PARLOR_BIT);
        assert_eq!(tattoo_aim(None, "Tattoos"), aim_code(0, 0) | PARLOR_BIT);
        assert!(tattoo_aim(Some("tattoonecklt"), "Neck Tattoos") & PARLOR_BIT != 0);
        // codes keep the cache's view token and the side as a turn
        assert_eq!((code_view(aim_code(6, 3)), code_quadrant(aim_code(6, 3))), (6, 3));
        assert_eq!(quadrant_facing(2), std::f32::consts::PI);
        assert_eq!(view_token(aim_code(9, 2)), "hand");
    }

    #[test]
    fn tattoos_of_one_place_are_taken_together() {
        // catalog order mixes the sides; the queue's view grouping keeps each aim's tattoos in a row
        let c = |v: u8, q: u8| aim_code(v, q) | PARLOR_BIT;
        // a shirt (upper view, no parlor) between them in the catalog: all tattoos still come as one block after it
        let jobs = vec![job(1, c(6, 1), "Neck Tattoos", 0), job(9, 1, "Shirts", 0), job(2, c(6, 3), "Neck Tattoos", 0), job(3, c(6, 1), "Neck Tattoos", 0), job(4, c(6, 3), "Neck Tattoos", 0)];
        let order: Vec<u32> = drain(&mut Queue::new(jobs), 0, &[]).iter().map(|j| j.item).collect();
        assert_eq!(order, vec![9, 1, 3, 2, 4]);
    }

    #[test]
    fn nails_are_one_posed_block_and_close_ups_settle_looser() {
        let n = nails_code();
        assert_eq!((view_token(n), code_quadrant(n)), ("hand", 0));
        assert!(n & NAILS_BIT != 0 && n != 255);
        assert!(close_up(n) && close_up(aim_code(7, 1)) && close_up(8) && !close_up(1) && !close_up(aim_code(6, 1)));
        // nails come after tattoos and everything else, together
        let jobs = vec![job(1, n, "Nails", 2), job(2, 9, "Rings", 0), job(3, tattoo_aim(None, "Back Tattoos"), "Back Tattoos", 0), job(4, n, "Nails", 2)];
        let order: Vec<u32> = drain(&mut Queue::new(jobs), 0, &[]).iter().map(|j| j.item).collect();
        assert_eq!(order, vec![2, 3, 1, 4]);
        // a pair a close-up accepts but a normal view does not
        let d = PairDiff { full: 6.0, low: 4.0, low_changed: 0.04 };
        assert!(!d.stable() && d.stable_close());
        // an even brightness drift (the overnight neck refusals) is still; real motion is not
        assert!(PairDiff { full: 8.9, low: 4.8, low_changed: 0.0 }.stable());
        assert!(PairDiff { full: 10.9, low: 5.1, low_changed: 0.001 }.stable());
        assert!(!PairDiff { full: 10.8, low: 8.1, low_changed: 0.068 }.stable());
        assert!(!PairDiff { full: 10.0, low: 5.0, low_changed: 0.03 }.stable());
        assert!(!PairDiff { full: 9.0, low: 7.0, low_changed: 0.2 }.stable_close());
    }

    #[test]
    fn staging_dir_is_a_plain_folder_name() {
        assert_eq!(staging_dir(Some(" villain-wear-captures-staging ")).as_deref(), Some("villain-wear-captures-staging"));
        for bad in [None, Some(""), Some(".."), Some("../x"), Some("/tmp/x"), Some("a/b"), Some(".hidden"), Some("a b")] {
            assert_eq!(staging_dir(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn tattoo_aim_bones_zoom_to_the_place() {
        // the names hash to the ids cam_frame already uses
        assert_eq!(bone_id("skel_l_forearm"), 0x052E_A8FA);
        assert_eq!(bone_id("earrig_l_lobe"), 0xD72E_561E);
        assert_eq!(bone_id("skel_l_foot"), 0x3EC3_BB37);
        assert_eq!(bone_id("skel_r_foot"), 0xAFCE_3373);
        let aim = |src: &str, cat: &str| code_aim(tattoo_aim(Some(src), cat)).map(|(b, _)| b);
        let preset = |src: &str, cat: &str| code_preset(tattoo_aim(Some(src), cat));
        let p = |x: P| Some(PARLOR_PRESETS[x as usize]);
        assert_eq!(aim("tattooleguprltfrt", "Left Leg Tattoos"), Some(bone_id("skel_l_thigh")));
        assert_eq!(aim("tattooleglwrrtbck", "Back of Right Leg Tattoos"), Some(bone_id("skel_r_calf")));
        assert_eq!(aim("tattoofaceearrtlwr", "Face Tattoos"), Some(bone_id("earrig_r_lobe")));
        assert_eq!(aim("tattoohandlt", "Left Arm Tattoos"), Some(bone_id("skel_l_hand")));
        assert_eq!(aim("tattooarmlwrrtout", "Right Arm Tattoos"), Some(bone_id("skel_r_forearm")));
        assert_eq!(aim("tattooarmuprltout", "Left Arm Tattoos"), Some(bone_id("skel_l_upperarm")));
        assert_eq!(aim("tattooarmshoulderlt", "Tattoos"), Some(bone_id("skel_l_upperarm")));
        assert_eq!(aim("tattooarmshoulderrt", "Right Arm Tattoos"), Some(bone_id("skel_r_upperarm")));
        let c = tattoo_aim(Some("tattooarmsleevelt"), "Tattoos");
        assert_eq!((view_token(c), code_quadrant(c), code_preset(c)), ("upper", 1, p(P::ArmSleeveL)));
        let c = tattoo_aim(Some("tattooarmsleevert"), "Tattoos");
        assert_eq!((view_token(c), code_quadrant(c), code_preset(c)), ("upper", 3, p(P::ArmSleeveR)));
        assert_eq!(preset("tattoonecklt", "Neck Tattoos"), p(P::NeckSideL));
        assert_eq!(preset("tattooneckrt", "Neck Tattoos"), p(P::NeckSideR));
        assert_eq!(preset("tattooneckctr", "Neck Tattoos"), p(P::NeckFront));
        assert_eq!(preset("tattoofacetemplert", "Face Tattoos"), p(P::FaceSideR));
        assert_eq!(preset("tattooarmuprltbck", "Left Arm Tattoos"), p(P::BackUpperArmL));
        assert_eq!(preset("tattooarmuprrtbck", "Right Arm Tattoos"), p(P::BackUpperArmR));
        assert_eq!(preset("tattooleglwrrtinn", "Right Leg Tattoos"), p(P::CalfInnerR));
        assert_eq!(preset("tattoofaceearltbck", "Face Tattoos"), p(P::EarBackL));
        assert_eq!(preset("tattoofaceearrtfrt", "Face Tattoos"), p(P::EarR));
        assert_eq!(preset("tattooarmelbowltbck", "Left Arm Tattoos"), p(P::ElbowBackL));
        assert_eq!(preset("tattoohandfingerslt", "Left Arm Tattoos"), p(P::HandL));
        assert_eq!(aim("tattoolegsleevelt", "Left Leg Tattoos"), None, "a whole-leg sleeve: the legs view");
        assert_eq!(code_aim(tattoo_aim(None, "Left Leg Tattoos")), None);
        // 12-13 places from Menyoo's slots: an inner wrist / forearm is seen from the front at its forearm
        let c = tattoo_aim(Some("tattoowristltinn"), "Left Arm Tattoos");
        assert_eq!((view_token(c), code_quadrant(c), code_preset(c)), ("wrist", 0, p(P::WristInnerL)));
        // ribs side, lower leg back, knee, ankle: each gets its own view / aim
        let c = tattoo_aim(Some("tattooribslt"), "Torso Tattoos");
        assert_eq!((view_token(c), code_quadrant(c), code_preset(c)), ("upper", 1, p(P::ObliqueL)));
        let c = tattoo_aim(Some("tattooleglwrltbck"), "Back of Left Leg Tattoos");
        assert_eq!((view_token(c), code_quadrant(c), code_aim(c).map(|(b, _)| b)), ("legs", 2, Some(bone_id("skel_l_calf"))));
        let c = tattoo_aim(Some("tattoolegkneert"), "Right Leg Tattoos");
        assert_eq!((view_token(c), code_aim(c).map(|(b, _)| b)), ("legs", Some(bone_id("skel_r_calf"))));
        assert!(code_preset(c).is_some_and(|p| p.raw_bone), "knee aims directly at knee joint");
        // Dual-leg (`rtlt`) places must frame both legs (no single-thigh zoom)
        let both_front = tattoo_aim(Some("tattooleguprrtlt"), "Tattoos");
        assert_eq!((view_token(both_front), code_quadrant(both_front), code_preset(both_front)), ("legs", 0, None));
        let both_back = tattoo_aim(Some("tattooleguprrtltbck"), "Tattoos");
        assert_eq!((view_token(both_back), code_quadrant(both_back), code_preset(both_back)), ("legs", 2, None));
        // Chest / BackUpper / BackLower raise target vertically above mid-torso / buttocks
        assert!(code_preset(tattoo_aim(Some("tattoochestlt"), "Torso Tattoos")).is_some_and(|p| p.dz > 0.05));
        assert!(code_preset(tattoo_aim(Some("tattoobackuprlt"), "Back Tattoos")).is_some_and(|p| p.dz > 0.10));
        assert!(code_preset(tattoo_aim(Some("tattoobacklwr"), "Back Tattoos")).is_some_and(|p| p.dz > 0.05));
        assert_eq!(code_preset(tattoo_aim(Some("tattoobuttrt"), "Tattoos")).map(|p| p.dz), Some(0.0));
        // Unnamed metaped grp= fallbacks: hand/knuckle + upper-back + leg; 0xb3a9_19f8 scoped to Back Tattoos only
        assert_eq!(unnamed_tattoo_place(0x1527_e13c, "Left Arm Tattoos"), Some("tattoohandfingerslt"));
        assert_eq!(unnamed_tattoo_place(0xa478_2c36, "Right Arm Tattoos"), Some("tattoohandfingersrt"));
        assert_eq!(unnamed_tattoo_place(0xb3a9_19f8, "Back Tattoos"), Some("tattoobackuprlt"));
        assert_eq!(unnamed_tattoo_place(0xb3a9_19f8, "Right Leg Tattoos"), None);
        assert_eq!(unnamed_tattoo_place(0xaef4_908b, "Tattoos"), Some("tattooleguprrtlt"));
        // Tied-up hair applies to Earrings, Ear/Neck/BackUpper tattoos, never Face/Arm/Chest/Leg
        assert!(code_needs_updo(aim_code(V_EAR, 0)));
        assert!(code_needs_updo(tattoo_aim(Some("tattoofaceearltlwr"), "Face Tattoos")));
        assert!(code_needs_updo(tattoo_aim(Some("tattooneckbck"), "Neck Tattoos")));
        assert!(code_needs_updo(tattoo_aim(Some("tattoobackuprctr"), "Back Tattoos")));
        assert!(!code_needs_updo(aim_code(V_FACE, 0)));
        assert!(!code_needs_updo(tattoo_aim(Some("tattooarmuprltout"), "Left Arm Tattoos")));
        assert!(!code_needs_updo(tattoo_aim(Some("tattoochestlt"), "Torso Tattoos")));
        let c = tattoo_aim(Some("tattooanklertinn"), "Right Leg Tattoos");
        assert_eq!((view_token(c), code_quadrant(c), code_preset(c)), ("feet", 0, p(P::AnkleInnerR)));
        let c = tattoo_aim(Some("tattooarmlwrltinn"), "Left Arm Tattoos");
        assert_eq!((view_token(c), code_quadrant(c), code_aim(c).map(|(b, _)| b)), ("upper", 0, Some(bone_id("skel_l_forearm"))));
        assert_eq!(view_token(tattoo_aim(Some("tattoobuttrt"), "Tattoos")), "hips");
        assert_eq!(code_quadrant(tattoo_aim(Some("tattooarmlwrart"), "Right Arm Tattoos")), 3);
        assert_eq!(view_token(tattoo_aim(Some("tattoofacecheekbonelt"), "Face Tattoos")), "face");
    }

    #[test]
    fn partner_diag_files_cards_under_the_copys_own_body() {
        let (lucia, jason) = (0x6b13_b6b4_3f95_9856u64, 0xfbf1_dae4_1545_b75du64);
        assert_eq!(capture_body(Some(lucia), jason, true, false, true), Some(jason));
        assert_eq!(capture_body(Some(lucia), jason, true, false, false), Some(lucia), "no diagnostic: unchanged");
        assert_eq!(capture_body(Some(lucia), jason, true, true, true), Some(lucia), "parlor copy keeps the player's key");
        assert_eq!(capture_body(Some(lucia), 0, true, false, true), Some(lucia));
        assert_eq!(capture_body(Some(lucia), jason, false, false, true), Some(lucia), "no copy of ours");
        assert_eq!(capture_body(None, jason, true, false, true), Some(jason));
    }

    #[test]
    fn skip_list() {
        let s = parse_skip("card_capture = on\ncard_capture_skip = Tattoos, Nails ,,Bras & Bikini Tops\n");
        assert_eq!(s, vec!["tattoos", "nails", "bras & bikini tops"]);
        assert!(skipped("Back of Left Leg Tattoos", &s) && skipped("Tattoos", &s) && skipped("Nails", &s) && skipped("Bras & Bikini Tops", &s));
        assert!(!skipped("Shirts", &s) && !skipped("Underwear", &s));
        assert!(parse_skip("").is_empty() && !skipped("Nails", &[]));
    }

    #[test]
    fn parlor_plan_retags_tattoo_jobs_into_a_lucia_group() {
        let c = |v: u8, q: u8| aim_code(v, q) | PARLOR_BIT;
        let jobs = vec![job(1, c(6, 1), "Neck Tattoos", 0), job(9, 1, "Shirts", 0), job(2, c(6, 1), "Neck Tattoos", 0), job(3, c(1, 0), "Torso Tattoos", 0)];
        let mut q = Queue::new(jobs);
        // Mandy refused item 1: it goes on Lucia, in its own group after the Mandy ones
        let refused = [1u32];
        assert_eq!(q.retag(&|j| parlor_code(j.view, refused.contains(&j.item))), 1);
        assert_eq!(q.retag(&|j| parlor_code(j.view, refused.contains(&j.item))), 0, "the same plan again changes nothing");
        let order: Vec<(u32, bool)> = drain(&mut q, 0, &[]).iter().map(|j| (j.item, j.view & LUCIA_BIT != 0)).collect();
        assert_eq!(order, vec![(9, false), (3, false), (2, false), (1, true)]);
        assert_eq!(parlor_code(1, true), 1, "not a tattoo job: unchanged");
        assert_eq!(parlor_code(c(6, 1) | LUCIA_BIT, false), c(6, 1));
        // the view, side and aim survive the bit
        let a = tattoo_aim(Some("tattooleglwrrtbck"), "Back of Right Leg Tattoos");
        let l = parlor_code(a, true);
        assert_eq!((code_view(l), code_quadrant(l), code_aim(l)), (code_view(a), code_quadrant(a), code_aim(a)));
    }

    #[test]
    fn cards_shown_on_mandy_are_marked_in_the_variation_column() {
        assert_eq!(shown_on(None, "Mandy").as_deref(), Some("shown on Mandy"));
        assert_eq!(shown_on(Some("Colored".into()), "Mandy").as_deref(), Some("Colored (shown on Mandy)"));
        let long = shown_on(Some("x".repeat(80)), "Mandy").unwrap();
        assert!(long.len() <= 64 && long.ends_with("(shown on Mandy)"), "{long}");
        let e = shown_on(Some("é".repeat(40)), "Mandy").unwrap();
        assert!(e.len() <= 64 && e.ends_with("(shown on Mandy)"));
    }

    #[test]
    fn a_block_that_waited_is_captured_after_nothing_was_left() {
        let mut d = Driver::new(Config { on: true, ..Config::default() }, Queue::new(vec![job(1, aim_code(6, 1) | PARLOR_BIT, "Neck Tattoos", 0)]));
        fn wait(_: u32) -> bool {
            true
        }
        d.step(&Inputs { skip: &wait, ..inputs(100_000) });
        assert!(!d.capturing());
        let out = d.step(&inputs(100_000));
        assert!(d.capturing(), "the waiting block runs as a capture (world held, camera centred)");
        assert!(out.contains(&Action::View(Some(aim_code(6, 1) | PARLOR_BIT))));
    }

    #[test]
    fn parlor_copy_wanted_only_while_tattoo_cards_are_left() {
        // owner 12-11 run 37: Mandy only for tattoo card captures; no tattoo card left, no parlor copy
        let mut q = Queue::new(vec![job(1, 1, "Shirts", 0), job(2, 6 | PARLOR_BIT, "Left Arm Tattoos", 0), job(3, 6 | PARLOR_BIT, "Back Tattoos", 1)]);
        assert!(q.tattoos_left(7, 2, &never));
        q.mark_done((2, 0, 7));
        assert!(!q.tattoos_left(7, 2, &never), "the man's tattoo is not for her body");
        assert!(q.tattoos_left(7, 1, &never));
        q.mark_done((3, 0, 7));
        assert!(!q.tattoos_left(7, 0, &never), "only the shirt left");
        assert!(q.tattoos_left(8, 0, &never), "another body's cards are its own");
        assert!(!Queue::new(vec![job(1, 1, "Shirts", 0)]).tattoos_left(7, 2, &never));
        // only tattoos the capture will never take (refused / dropped by the title) left: not wanted any more
        let q = Queue::new(vec![job(2, 6 | PARLOR_BIT, "Left Arm Tattoos", 0), job(3, 6 | PARLOR_BIT, "Back Tattoos", 0)]);
        assert!(q.tattoos_left(7, 2, &|i| i == 2), "item 3 still to take");
        assert!(!q.tattoos_left(7, 2, &|i| i == 2 || i == 3), "both never taken");
    }
    #[test]
    fn facing_quadrant_inverts_quadrant_facing() {
        for q in 0..4u8 {
            assert_eq!(facing_quadrant(quadrant_facing(q)), q);
        }
        assert_eq!(facing_quadrant(-std::f32::consts::PI), 2);
    }

    /// 12-14 overnight: a head tattoo's Face base never settled and switched the whole capture off, every batch.
    #[test]
    fn a_view_whose_base_never_settles_is_given_up_and_the_rest_goes_on() {
        let mut d = Driver::new(Config { on: true, order: Order::Catalog, ..Config::default() }, Queue::new(vec![job(1, 5, "Tattoos", 0), job(2, 1, "T-Shirts & Tops", 0)]));
        let mut out = Vec::new();
        for _ in 0..MAX_BASE_FAILS {
            d.fail(Target::Base(5), 7, "unstable", &mut out);
        }
        assert!(d.stopped.is_none(), "{out:?}");
        assert_eq!(d.queue.next(7, 0, Order::Catalog, None, &[], &[], &|_| false).map(|j| j.item), Some(2));
        // another body still gets the view
        assert_eq!(d.queue.next(8, 0, Order::Catalog, None, &[], &[], &|_| false).map(|j| j.item), Some(1));
        // a scene where view after view fails: the capture stops as before
        for v in [1, 2] {
            for _ in 0..MAX_BASE_FAILS {
                d.fail(Target::Base(v), 7, "unstable", &mut out);
            }
        }
        assert_eq!(d.stopped, Some("base_never_settles"));
    }

    fn scales(w: &World) -> Vec<Option<f32>> {
        w.log.iter().filter_map(|a| if let Action::TimeScale(x) = a { Some(*x) } else { None }).collect()
    }

    #[test]
    fn slow_time_is_for_face_neck_ear_and_escalated_views_only() {
        for v in [5u8, 6, 7] {
            assert_eq!(needs_slow(aim_code(v, 1), false, SLOW_PCT), Some(0.2), "view {v}");
        }
        for v in [0u8, 1, 2, 3, 4, 8, 9, 10] {
            assert_eq!(needs_slow(aim_code(v, 0), false, SLOW_PCT), None, "view {v}");
            assert_eq!(needs_slow(aim_code(v, 0), true, SLOW_PCT), Some(0.2), "escalated view {v}");
        }
        assert_eq!(needs_slow(aim_code(5, 0), true, 100), None, "1.0 = off");
    }

    #[test]
    fn the_scale_is_slow_on_a_face_view_and_back_to_normal_when_the_view_changes() {
        let mut d = Driver::new(Config { on: true, order: Order::Catalog, ..Config::default() }, Queue::new(vec![job(1, 5, "Hair", 0), job(2, 1, "Shirts", 0)]));
        let mut w = World::new();
        w.run(&mut d, 80_000, false, Some(9));
        let ix = |p: &dyn Fn(&Action) -> bool| w.log.iter().position(|a| p(a)).unwrap();
        let slow = ix(&|a| *a == Action::TimeScale(Some(0.2)));
        let face = ix(&|a| *a == Action::View(Some(5)));
        let upper = ix(&|a| *a == Action::View(Some(1)));
        let back = ix(&|a| *a == Action::TimeScale(None));
        assert!(face < slow && slow < upper && upper < back, "{:?}", scales(&w));
        // the upper view is stable: no slow time again; nothing left slowed at the end
        assert_eq!(scales(&w), vec![Some(0.2), None]);
    }

    #[test]
    fn an_unstable_base_slows_the_retry_of_a_normally_fast_view() {
        let mut fresh = Driver::new(Config { on: true, order: Order::Catalog, ..Config::default() }, Queue::new(vec![job(1, 1, "Shirts", 0)]));
        let mut w = World::new();
        w.run(&mut fresh, 30_000, false, Some(9));
        assert!(scales(&w).is_empty(), "{:?}", scales(&w));
        let mut d = Driver::new(Config { on: true, order: Order::Catalog, ..Config::default() }, Queue::new(vec![job(1, 1, "Shirts", 0)]));
        let mut out = Vec::new();
        d.fail(Target::Base(1), 7, "unstable: best of 6 pairs", &mut out);
        let mut w = World::new();
        w.run(&mut d, 30_000, false, Some(9));
        assert_eq!(scales(&w).first(), Some(&Some(0.2)), "{:?}", scales(&w));
        assert_eq!(scales(&w).last(), Some(&None));
        // another failure kind does not escalate
        let mut d = Driver::new(Config { on: true, order: Order::Catalog, ..Config::default() }, Queue::new(vec![job(1, 1, "Shirts", 0)]));
        d.fail(Target::Base(1), 7, "black after retakes", &mut out);
        let mut w = World::new();
        w.run(&mut d, 30_000, false, Some(9));
        assert!(scales(&w).is_empty());
    }

    #[test]
    fn the_scale_goes_back_on_owner_input_menu_close_and_stop() {
        let faces = || Driver::new(Config { on: true, order: Order::Catalog, ..Config::default() }, Queue::new(vec![job(1, 5, "Hair", 0), job(2, 5, "Hair", 0), job(3, 5, "Hair", 0)]));
        // owner input
        let mut d = faces();
        let mut w = World::new();
        w.run(&mut d, 12_000, false, Some(9));
        assert_eq!(scales(&w), vec![Some(0.2)]);
        w.run(&mut d, 100, true, Some(9));
        assert_eq!(scales(&w), vec![Some(0.2), None]);
        // the pause (photo session hold): held means paused too
        let mut d = faces();
        let mut w = World::new();
        w.run(&mut d, 12_000, false, Some(9));
        d.set_hold(Some("photo_spot"));
        w.run(&mut d, 100, false, Some(9));
        assert_eq!(scales(&w), vec![Some(0.2), None]);
        // stopped
        let mut d = faces();
        let mut w = World::new();
        w.run(&mut d, 12_000, false, Some(9));
        let mut out = Vec::new();
        d.stop("test", &mut out);
        w.run(&mut d, 100, false, Some(9));
        assert_eq!(scales(&w), vec![Some(0.2), None]);
        // the copy gone (respawn): the view is given back
        let mut d = faces();
        let mut w = World::new();
        w.run(&mut d, 12_000, false, Some(9));
        w.run(&mut d, 500, false, None);
        assert_eq!(scales(&w), vec![Some(0.2), None]);
    }
}
