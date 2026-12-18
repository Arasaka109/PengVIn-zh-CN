//! Clothes Fit (cm), Garment-Coupled Jiggle, and Standing Hip-Lift pure logic.
//!
//! Adapted from:
//! - Modmee Character Editor v0.37.1 (`fit.inc`, `jiggle.inc`, GPL-3.0-or-later,
//!   <https://github.com/Modmee/modmee-character-editor>)
//! - Kerosene v0.13.0 (`src/bodyshape.cpp`, MIT, <https://github.com/ACDevkit/Kerosene>)
//! Villain Wear — Copyright (c) 2026 Villain (Villain-GH), GPL-3.0-or-later.

use std::sync::{Mutex, MutexGuard};

use crate::face::pose_base;
use crate::jiggle::to_local;

#[derive(Clone, Copy, Debug)]
pub struct FitCtl {
    pub key: &'static str,
    pub label: &'static str,
    pub lo: f32,
}

pub const FIT_LO: f32 = -6.0;
pub const FIT_HI: f32 = 10.0;
/// Groups from `AXIAL_START` onward stretch along the bone's own axis rather than radially outward.
pub const AXIAL_START: usize = 6;

pub const FIT_CTLS: [FitCtl; 8] = [
    FitCtl { key: "chest", label: "Clothes at the chest", lo: -6.0 },
    FitCtl { key: "waist", label: "Clothes at the waist", lo: -6.0 },
    FitCtl { key: "hips", label: "Clothes at the hips", lo: -6.0 },
    FitCtl { key: "legs", label: "Clothes at the legs", lo: -6.0 },
    FitCtl { key: "shoulders", label: "Clothes at the shoulders and neck", lo: -6.0 },
    FitCtl { key: "bust", label: "Bust of the clothes", lo: -6.0 },
    FitCtl { key: "shoulderw", label: "Shoulder width (each side)", lo: 0.0 },
    FitCtl { key: "arms", label: "Arm length", lo: 0.0 },
];

pub const N: usize = FIT_CTLS.len();

/// Garment ring (`gm_*`) and axial build bones: `(bone_name, group_index)`.
pub const FIT_BONES: &[(&str, usize)] = &[
    // Bust (5)
    ("gm_bra_c_spine4_c", 5),
    ("gm_bra_l_breast01_c", 5), ("gm_bra_l_breast02_c", 5), ("gm_bra_l_breast02_i", 5), ("gm_bra_l_breast02_o", 5),
    ("gm_bra_l_breast03_c", 5), ("gm_bra_l_breast03_i", 5), ("gm_bra_l_breast03_o", 5),
    ("gm_bra_l_breast04_c", 5), ("gm_bra_l_breast04_i", 5), ("gm_bra_l_strap01_c", 5),
    ("gm_bra_r_breast01_c", 5), ("gm_bra_r_breast02_c", 5), ("gm_bra_r_breast02_i", 5), ("gm_bra_r_breast02_o", 5),
    ("gm_bra_r_breast03_c", 5), ("gm_bra_r_breast03_i", 5), ("gm_bra_r_breast03_o", 5),
    ("gm_bra_r_breast04_c", 5), ("gm_bra_r_breast04_i", 5), ("gm_bra_r_strap01_c", 5),
    // Hips / pelvis lower (2)
    ("gm_l01_c_pelvis_cb", 2), ("gm_l01_c_pelvis_cf", 2), ("gm_l01_c_pelvis_cm", 2),
    ("gm_l01_c_pelvis_l", 2), ("gm_l01_c_pelvis_lb", 2), ("gm_l01_c_pelvis_lf", 2),
    ("gm_l01_c_pelvis_r", 2), ("gm_l01_c_pelvis_rb", 2), ("gm_l01_c_pelvis_rf", 2),
    ("gm_l01_l_thighbutt_cb", 2), ("gm_l01_r_thighbutt_cb", 2),
    // Waist lower (1)
    ("gm_l01_c_spine0_cb", 1), ("gm_l01_c_spine0_cf", 1), ("gm_l01_c_spine0_l", 1), ("gm_l01_c_spine0_lb", 1),
    ("gm_l01_c_spine0_lf", 1), ("gm_l01_c_spine0_r", 1), ("gm_l01_c_spine0_rb", 1), ("gm_l01_c_spine0_rf", 1),
    ("gm_l01_c_spine1_cb", 1), ("gm_l01_c_spine1_cf", 1), ("gm_l01_c_spine1_l", 1), ("gm_l01_c_spine1_lb", 1),
    ("gm_l01_c_spine1_lf", 1), ("gm_l01_c_spine1_r", 1), ("gm_l01_c_spine1_rb", 1), ("gm_l01_c_spine1_rf", 1),
    // Legs lower (3)
    ("gm_l01_l_knee_cb", 3), ("gm_l01_l_knee_cf", 3), ("gm_l01_l_knee_i", 3), ("gm_l01_l_knee_o", 3),
    ("gm_l01_l_thigh01_cb", 3), ("gm_l01_l_thigh01_cf", 3), ("gm_l01_l_thigh01_i", 3), ("gm_l01_l_thigh01_o", 3),
    ("gm_l01_l_thigh02_cb", 3), ("gm_l01_l_thigh02_cf", 3), ("gm_l01_l_thigh02_i", 3), ("gm_l01_l_thigh02_o", 3),
    ("gm_l01_r_knee_cb", 3), ("gm_l01_r_knee_cf", 3), ("gm_l01_r_knee_i", 3), ("gm_l01_r_knee_o", 3),
    ("gm_l01_r_thigh01_cb", 3), ("gm_l01_r_thigh01_cf", 3), ("gm_l01_r_thigh01_i", 3), ("gm_l01_r_thigh01_o", 3),
    ("gm_l01_r_thigh02_cb", 3), ("gm_l01_r_thigh02_cf", 3), ("gm_l01_r_thigh02_i", 3), ("gm_l01_r_thigh02_o", 3),
    // Shoulders & neck upper (4)
    ("gm_u01_c_neck1_cb", 4), ("gm_u01_c_neck1_cf", 4), ("gm_u01_c_neck1_lb", 4), ("gm_u01_c_neck1_lf", 4),
    ("gm_u01_c_neck1_rb", 4), ("gm_u01_c_neck1_rf", 4), ("gm_u01_c_trap", 4),
    ("gm_u01_l_delt_b", 4), ("gm_u01_l_delt_f", 4), ("gm_u01_l_delt_o", 4), ("gm_u01_l_trap", 4),
    ("gm_u01_r_delt_b", 4), ("gm_u01_r_delt_f", 4), ("gm_u01_r_delt_o", 4), ("gm_u01_r_trap", 4),
    // Hips upper (2)
    ("gm_u01_c_pelvis_cb", 2), ("gm_u01_c_pelvis_cf", 2), ("gm_u01_c_pelvis_l", 2), ("gm_u01_c_pelvis_lb", 2),
    ("gm_u01_c_pelvis_lf", 2), ("gm_u01_c_pelvis_r", 2), ("gm_u01_c_pelvis_rb", 2), ("gm_u01_c_pelvis_rf", 2),
    // Waist upper (1)
    ("gm_u01_c_spine0_cb", 1), ("gm_u01_c_spine0_cf", 1), ("gm_u01_c_spine0_l", 1), ("gm_u01_c_spine0_lb", 1),
    ("gm_u01_c_spine0_lf", 1), ("gm_u01_c_spine0_r", 1), ("gm_u01_c_spine0_rb", 1), ("gm_u01_c_spine0_rf", 1),
    ("gm_u01_c_spine1_cb", 1), ("gm_u01_c_spine1_cf", 1), ("gm_u01_c_spine1_l", 1), ("gm_u01_c_spine1_lb", 1),
    ("gm_u01_c_spine1_lf", 1), ("gm_u01_c_spine1_r", 1), ("gm_u01_c_spine1_rb", 1), ("gm_u01_c_spine1_rf", 1),
    // Chest upper (0)
    ("gm_u01_c_spine3_cb", 0), ("gm_u01_c_spine3_cf", 0), ("gm_u01_c_spine3_l", 0), ("gm_u01_c_spine3_lb", 0),
    ("gm_u01_c_spine3_lf", 0), ("gm_u01_c_spine3_r", 0), ("gm_u01_c_spine3_rb", 0), ("gm_u01_c_spine3_rf", 0),
    ("gm_u01_c_spine4_cb", 0), ("gm_u01_c_spine4_cf", 0), ("gm_u01_c_spine4_lb", 0), ("gm_u01_c_spine4_lf", 0),
    ("gm_u01_c_spine4_rb", 0), ("gm_u01_c_spine4_rf", 0),
    ("gm_u01_c_spine5_cb", 0), ("gm_u01_c_spine5_cf", 0), ("gm_u01_c_spine5_lb", 0), ("gm_u01_c_spine5_lf", 0),
    ("gm_u01_c_spine5_rb", 0), ("gm_u01_c_spine5_rf", 0),
    ("gm_u01_l_armpit", 0), ("gm_u01_r_armpit", 0),
    // Legs upper (3)
    ("gm_u01_c_thigh01_cb", 3), ("gm_u01_c_thigh01_cf", 3),
    ("gm_u01_l_thigh01_cb", 3), ("gm_u01_l_thigh01_cf", 3), ("gm_u01_l_thigh01_o", 3),
    ("gm_u01_r_thigh01_cb", 3), ("gm_u01_r_thigh01_cf", 3), ("gm_u01_r_thigh01_o", 3),
    // Axial build (6 = shoulder width, 7 = arm length)
    ("skel_l_upperarm", 6), ("skel_r_upperarm", 6),
    ("skel_l_forearm", 7), ("skel_r_forearm", 7),
    ("skel_l_hand", 7), ("skel_r_hand", 7),
];

/// Maps an overlying garment bone to the jiggle spring index `(spring_idx, weight)`:
/// 0 = left breast, 1 = right breast, 2 = left butt, 3 = right butt.
pub fn follow_spring(name: &str) -> Option<(usize, f32)> {
    if name.contains("gm_bra_l_") {
        return Some((0, 1.0));
    }
    if name.contains("gm_bra_r_") {
        return Some((1, 1.0));
    }
    if name.contains("thighbutt") {
        return Some((if name.contains("_l_thighbutt") { 2 } else { 3 }, 1.0));
    }
    if name.contains("spine4_lf") || name.contains("spine5_lf") {
        return Some((0, 0.6));
    }
    if name.contains("spine4_rf") || name.contains("spine5_rf") {
        return Some((1, 0.6));
    }
    if name.contains("pelvis_lb") || name.contains("gm_u01_l_thigh01_cb") || name.contains("gm_l01_l_thigh01_cb") {
        return Some((2, 0.6));
    }
    if name.contains("pelvis_rb") || name.contains("gm_u01_r_thigh01_cb") || name.contains("gm_l01_r_thigh01_cb") {
        return Some((3, 0.6));
    }
    None
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FitEnt {
    pub bone: i32,
    pub parent: i32,
    pub slot: usize,
    pub pslot: usize,
    pub grp: usize,
    /// Coupled jiggle spring index (0..=3), or `None`.
    pub fol: Option<(usize, f32)>,
    pub base: [f32; 3],
    pub last: [f32; 3],
    pub seen: bool,
}

/// Applies one pose pass of clothes fit (cm -> metres) + coupled breast/butt jiggle swing to a
/// garment ring or axial bone slot `d`.
pub fn pose_fit_bone(
    e: &mut FitEnt,
    d: &mut [f32; 12],
    parent_obj: Option<&[f32; 12]>,
    off_m: f32,
    jg_out: &[[f32; 3]; 4],
) -> bool {
    if !pose_base(e.seen, &d[4..7], &e.last, &mut e.base) {
        return false;
    }
    if e.grp >= AXIAL_START {
        let al = (e.base[0] * e.base[0] + e.base[1] * e.base[1] + e.base[2] * e.base[2]).sqrt();
        if !al.is_finite() || al < 0.01 {
            return false;
        }
        let ao = off_m.max(0.0) * if e.grp == AXIAL_START + 1 { 0.5 } else { 1.0 };
        let k = 1.0 + ao / al;
        let nt = [e.base[0] * k, e.base[1] * k, e.base[2] * k];
        if !(nt[0] + nt[1] + nt[2]).is_finite() {
            return false;
        }
        d[4..7].copy_from_slice(&nt);
        e.last = nt;
        e.seen = true;
        return true;
    }

    let mut jl = [0.0f32; 3];
    if let (Some((fol, fw)), Some(p)) = (e.fol, parent_obj) {
        let wo = [jg_out[fol][0] * fw, jg_out[fol][1] * fw, jg_out[fol][2] * fw];
        let loc = to_local(wo, p);
        if (loc[0] + loc[1] + loc[2]).is_finite() {
            jl = loc;
        }
    }

    let len = (e.base[1] * e.base[1] + e.base[2] * e.base[2]).sqrt();
    if !len.is_finite() {
        return false;
    }
    let mut o = if len < 0.01 { 0.0 } else { off_m };
    if o < -len * 0.8 {
        o = -len * 0.8;
    }
    let ul = if len < 0.01 { 1.0 } else { len };
    let nt = [
        e.base[0] + jl[0],
        e.base[1] + (e.base[1] / ul) * o + jl[1],
        e.base[2] + (e.base[2] / ul) * o + jl[2],
    ];
    if !(nt[0] + nt[1] + nt[2]).is_finite() {
        return false;
    }
    d[4..7].copy_from_slice(&nt);
    e.last = nt;
    e.seen = true;
    true
}

// ----------------------------------------------------------------------------------------------- Standing Hip-Lift

/// Computes standing hip-lift in metres for a ped scaled to `body_size` (Modmee v0.37.1 / Kerosene v0.13.0).
/// - `body_size`: whole-body scale (e.g. 1.0 = own height, 1.15 = 15% taller).
/// - `hip_to_ankle_m`: standing hip-to-ankle vertical distance in skeleton space (~0.90..1.05 m).
/// - `leg_slack_m`: remaining vertical reach before legs lock straight.
/// - `seated`: true while in/on a vehicle (seat carries the body -> 0 lift).
pub fn standing_hip_lift_m(body_size: f32, hip_to_ankle_m: f32, leg_slack_m: f32, seated: bool) -> f32 {
    if seated || !body_size.is_finite() || !hip_to_ankle_m.is_finite() || !leg_slack_m.is_finite() {
        return 0.0;
    }
    if body_size <= 1.001 || hip_to_ankle_m <= 0.2 || leg_slack_m <= 0.0 {
        return 0.0;
    }
    let want = (body_size - 1.0) * hip_to_ankle_m;
    want.clamp(0.0, leg_slack_m.min(0.28))
}

// ----------------------------------------------------------------------------------------------- values, file, shared

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Values(pub [f32; N]);

impl Values {
    pub fn any(&self) -> bool {
        self.0.iter().any(|&v| v != 0.0)
    }

    pub fn set(&mut self, i: usize, v: f32) -> bool {
        let Some(c) = FIT_CTLS.get(i) else { return false };
        if !v.is_finite() {
            return false;
        }
        let cl = v.clamp(c.lo, FIT_HI);
        let changed = self.0[i] != cl;
        self.0[i] = cl;
        changed
    }

    pub fn metres(&self, i: usize) -> f32 {
        self.0.get(i).copied().unwrap_or(0.0) * 0.01
    }
}

pub fn find(key: &str) -> Option<usize> {
    FIT_CTLS.iter().position(|c| c.key == key)
}

pub fn file_name(model: u64) -> String {
    format!("villain-wear-fit-{model:016x}.txt")
}

pub fn to_text(v: &Values) -> String {
    let mut s = String::from("# Villain Wear clothes fit (cm) (Modmee v0.37.1, GPL-3.0)\n");
    for (i, c) in FIT_CTLS.iter().enumerate() {
        if v.0[i] != 0.0 {
            s.push_str(&format!("fit {} {:.2}\n", c.key, v.0[i]));
        }
    }
    s
}

pub fn from_text(text: &str) -> (Values, usize) {
    let mut v = Values::default();
    let mut bad = 0;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() == 3 && parts[0] == "fit" {
            if let (Some(i), Ok(val)) = (find(parts[1]), parts[2].parse::<f32>()) {
                if v.set(i, val) || val == 0.0 {
                    continue;
                }
            }
        }
        bad += 1;
    }
    (v, bad)
}

#[derive(Clone, Debug, Default)]
pub struct FitShared {
    pub enabled: bool,
    pub values: Values,
    pub hip_lift_enabled: bool,
    pub rev: u64,
}

static FIT: Mutex<FitShared> = Mutex::new(FitShared {
    enabled: false,
    values: Values([0.0; N]),
    hip_lift_enabled: true,
    rev: 0,
});

pub fn lock() -> MutexGuard<'static, FitShared> {
    FIT.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follow_spring_maps_bra_and_butt_garment_bones() {
        assert_eq!(follow_spring("gm_bra_l_breast02_c"), Some((0, 1.0)));
        assert_eq!(follow_spring("gm_bra_r_breast03_o"), Some((1, 1.0)));
        assert_eq!(follow_spring("gm_l01_l_thighbutt_cb"), Some((2, 1.0)));
        assert_eq!(follow_spring("gm_l01_r_thighbutt_cb"), Some((3, 1.0)));
        assert_eq!(follow_spring("gm_u01_c_spine4_lf"), Some((0, 0.6)));
        assert_eq!(follow_spring("gm_l01_c_pelvis_rb"), Some((3, 0.6)));
        assert_eq!(follow_spring("gm_l01_l_knee_cf"), None);
    }

    #[test]
    fn pose_fit_bone_radial_clamp_axial_and_coupled_jiggle() {
        let mut e = FitEnt { grp: 0, fol: Some((0, 1.0)), ..FitEnt::default() };
        let mut d = [0.0f32; 12];
        d[4..7].copy_from_slice(&[0.0, 0.05, 0.0]);
        let mut p = [0.0f32; 12];
        p[3] = 1.0; // identity quat
        p[8..11].copy_from_slice(&[1.0, 1.0, 1.0]);
        let jg = [[0.0, 0.0, 0.01], [0.0; 3], [0.0; 3], [0.0; 3]];
        // Outward +2 cm along Y plus +1 cm Z jiggle coupling
        assert!(pose_fit_bone(&mut e, &mut d, Some(&p), 0.02, &jg));
        assert!((d[5] - 0.07).abs() < 1e-6);
        assert!((d[6] - 0.01).abs() < 1e-6);

        // Inward clamp: -0.10 m on a 0.05 m radius clamps at -0.8 * 0.05 = -0.04 -> 0.01 m
        assert!(pose_fit_bone(&mut e, &mut d, None, -0.10, &[[0.0; 3]; 4]));
        assert!((d[5] - 0.01).abs() < 1e-6);

        // Axial arm length (grp 7 splits 0.5 between forearm and hand)
        let mut arm = FitEnt { grp: 7, ..FitEnt::default() };
        let mut da = [0.0f32; 12];
        da[4..7].copy_from_slice(&[0.20, 0.0, 0.0]);
        assert!(pose_fit_bone(&mut arm, &mut da, None, 0.04, &[[0.0; 3]; 4]));
        assert!((da[4] - 0.22).abs() < 1e-6);
    }

    #[test]
    fn standing_hip_lift_scales_and_clamps() {
        assert_eq!(standing_hip_lift_m(1.0, 0.95, 0.20, false), 0.0);
        assert_eq!(standing_hip_lift_m(0.9, 0.95, 0.20, false), 0.0);
        assert_eq!(standing_hip_lift_m(1.2, 0.95, 0.20, true), 0.0);
        let lift = standing_hip_lift_m(1.10, 1.0, 0.20, false);
        assert!((lift - 0.10).abs() < 1e-5);
        // Clamped to leg slack
        assert!((standing_hip_lift_m(1.25, 1.0, 0.12, false) - 0.12).abs() < 1e-5);
    }

    #[test]
    fn file_round_trip() {
        let mut v = Values::default();
        v.set(find("chest").unwrap(), 3.5);
        v.set(find("arms").unwrap(), 2.0);
        let txt = to_text(&v);
        let (back, bad) = from_text(&txt);
        assert_eq!(bad, 0);
        assert_eq!(back, v);
    }

    fn slot(t: [f32; 3]) -> [f32; 12] {
        let mut d = [0.0f32; 12];
        d[4..7].copy_from_slice(&t);
        d
    }

    #[test]
    fn fit_bone_table_covers_every_group_once_per_bone() {
        let mut names = std::collections::HashSet::new();
        let mut groups = [0usize; N];
        for &(name, grp) in FIT_BONES {
            assert!(grp < N, "{name} has group {grp}");
            assert!(names.insert(name), "{name} listed twice");
            groups[grp] += 1;
            assert_eq!(name.starts_with("skel_"), grp >= AXIAL_START, "{name}: axial groups are skeleton bones");
        }
        assert!(groups.iter().all(|&n| n > 0), "every slider drives at least one bone: {groups:?}");
    }

    #[test]
    fn follow_spring_picks_the_correct_side_and_weight() {
        let cases = [
            ("gm_bra_l_strap01_c", Some((0, 1.0))),
            ("gm_bra_r_strap01_c", Some((1, 1.0))),
            ("gm_u01_c_spine5_rf", Some((1, 0.6))),
            ("gm_u01_c_spine5_lf", Some((0, 0.6))),
            ("gm_u01_l_thigh01_cb", Some((2, 0.6))),
            ("gm_u01_r_thigh01_cb", Some((3, 0.6))),
            ("gm_l01_l_thigh01_cb", Some((2, 0.6))),
            ("gm_l01_c_pelvis_lb", Some((2, 0.6))),
            ("gm_u01_c_spine4_cf", None),
            ("skel_l_hand", None),
            ("", None),
        ];
        for (name, want) in cases {
            assert_eq!(follow_spring(name), want, "{name}");
        }
    }

    #[test]
    fn radial_fit_pushes_outward_and_leaves_a_short_bone_in_place() {
        let none = [[0.0; 3]; 4];
        // Outward +2 cm on a 5 cm radius, x untouched.
        let mut e = FitEnt::default();
        let mut d = slot([0.3, 0.03, 0.04]);
        assert!(pose_fit_bone(&mut e, &mut d, None, 0.02, &none));
        assert!((d[4] - 0.3).abs() < 1e-6);
        assert!((d[5] - 0.03 * 1.4).abs() < 1e-6 && (d[6] - 0.04 * 1.4).abs() < 1e-6, "{d:?}");
        // A bone on the axis (radius under 1 cm) has no outward direction: no push.
        let mut near = FitEnt::default();
        let mut dn = slot([0.0, 0.002, 0.002]);
        assert!(pose_fit_bone(&mut near, &mut dn, None, 0.05, &none));
        assert_eq!(&dn[4..7], &[0.0, 0.002, 0.002]);
    }

    #[test]
    fn repeated_poses_do_not_compound_and_follow_a_new_game_value() {
        let none = [[0.0; 3]; 4];
        let mut e = FitEnt::default();
        let mut d = slot([0.0, 0.05, 0.0]);
        assert!(pose_fit_bone(&mut e, &mut d, None, 0.02, &none));
        let first = d;
        // The title leaves our output in the slot (no new animation write): same result again.
        assert!(pose_fit_bone(&mut e, &mut d, None, 0.02, &none));
        assert_eq!(d, first, "idempotent per pass");
        // The title writes a new y: the offset applies on top of that value.
        d[5] = 0.10;
        assert!(pose_fit_bone(&mut e, &mut d, None, 0.02, &none));
        assert!((d[5] - 0.12).abs() < 1e-6);
    }

    #[test]
    fn axial_fit_extends_along_the_bone_and_never_shortens_it() {
        let none = [[0.0; 3]; 4];
        let cases = [
            ("shoulder width full", AXIAL_START, 0.04, 0.20, 0.24),
            ("arm length half to the forearm", AXIAL_START + 1, 0.04, 0.20, 0.22),
            ("negative offset keeps length", AXIAL_START, -0.05, 0.20, 0.20),
        ];
        for (name, grp, off, len, want) in cases {
            let mut e = FitEnt { grp, ..FitEnt::default() };
            let mut d = slot([len, 0.0, 0.0]);
            assert!(pose_fit_bone(&mut e, &mut d, None, off, &none), "{name}");
            assert!((d[4] - want).abs() < 1e-6, "{name}: {}", d[4]);
        }
        let mut tiny = FitEnt { grp: AXIAL_START, ..FitEnt::default() };
        let mut d = slot([0.001, 0.0, 0.0]);
        assert!(!pose_fit_bone(&mut tiny, &mut d, None, 0.04, &none), "no axis to stretch along");
    }

    #[test]
    fn pose_fit_bone_refuses_non_finite_input_and_leaves_the_slot() {
        let none = [[0.0; 3]; 4];
        for grp in [0, AXIAL_START] {
            let mut e = FitEnt { grp, ..FitEnt::default() };
            let mut d = slot([f32::NAN, 0.05, 0.0]);
            let before = d;
            assert!(!pose_fit_bone(&mut e, &mut d, None, 0.02, &none), "grp {grp}");
            assert_eq!(d[4].to_bits(), before[4].to_bits());
            assert_eq!(&d[5..7], &before[5..7]);
            assert!(!e.seen);
        }
        let mut e = FitEnt::default();
        let mut d = slot([0.0, 0.05, 0.0]);
        assert!(!pose_fit_bone(&mut e, &mut d, None, f32::INFINITY, &none));
        assert_eq!(&d[4..7], &[0.0, 0.05, 0.0]);
    }

    #[test]
    fn coupled_jiggle_needs_both_a_spring_and_a_parent_slot() {
        let jg = [[0.0, 0.0, 0.01], [0.0; 3], [0.0; 3], [0.0; 3]];
        let mut p = [0.0f32; 12];
        p[3] = 1.0;
        p[8..11].copy_from_slice(&[2.0, 2.0, 2.0]);
        let run = |fol: Option<(usize, f32)>, parent: Option<&[f32; 12]>| {
            let mut e = FitEnt { fol, ..FitEnt::default() };
            let mut d = slot([0.0, 0.05, 0.0]);
            assert!(pose_fit_bone(&mut e, &mut d, parent, 0.0, &jg));
            d[6]
        };
        assert!((run(Some((0, 1.0)), Some(&p)) - 0.005).abs() < 1e-6, "parent scale 2 halves the local swing");
        assert!((run(Some((0, 0.6)), Some(&p)) - 0.003).abs() < 1e-6, "weight scales the swing");
        assert_eq!(run(None, Some(&p)), 0.0);
        assert_eq!(run(Some((0, 1.0)), None), 0.0);
        assert_eq!(run(Some((1, 1.0)), Some(&p)), 0.0, "other spring is still");
    }

    #[test]
    fn standing_hip_lift_boundaries() {
        let cases = [
            ("exactly 1.001 is not lifted", standing_hip_lift_m(1.001, 1.0, 0.2, false), 0.0),
            ("just over 1.001", standing_hip_lift_m(1.01, 1.0, 0.2, false), 0.01),
            ("short hip-to-ankle", standing_hip_lift_m(1.2, 0.2, 0.2, false), 0.0),
            ("no leg slack", standing_hip_lift_m(1.2, 1.0, 0.0, false), 0.0),
            ("negative slack", standing_hip_lift_m(1.2, 1.0, -0.1, false), 0.0),
            ("capped at 28 cm", standing_hip_lift_m(2.0, 1.0, 5.0, false), 0.28),
            ("NaN size", standing_hip_lift_m(f32::NAN, 1.0, 0.2, false), 0.0),
            ("NaN leg", standing_hip_lift_m(1.2, f32::NAN, 0.2, false), 0.0),
            ("infinite slack", standing_hip_lift_m(1.2, 1.0, f32::INFINITY, false), 0.0),
        ];
        for (name, got, want) in cases {
            assert!((got - want).abs() < 1e-5, "{name}: {got}");
        }
    }

    #[test]
    fn values_clamp_per_control_and_reject_non_finite() {
        let mut v = Values::default();
        let chest = find("chest").unwrap();
        let arms = find("arms").unwrap();
        assert!(v.set(chest, 50.0));
        assert_eq!(v.0[chest], FIT_HI);
        assert!(v.set(chest, -50.0));
        assert_eq!(v.0[chest], FIT_LO);
        assert!(!v.set(chest, -50.0), "same clamped value is not a change");
        assert!(!v.set(arms, -3.0), "length sliders cannot go below zero");
        assert_eq!(v.0[arms], 0.0);
        assert!(!v.set(chest, f32::NAN));
        assert_eq!(v.0[chest], FIT_LO);
        assert!(!v.set(N, 1.0), "out-of-range index");
        assert!(v.any());
        assert!((v.metres(chest) - -0.06).abs() < 1e-6);
        assert_eq!(v.metres(N), 0.0);
        assert!(!Values::default().any());
    }

    #[test]
    fn fit_file_parse_clamps_skips_comments_and_counts_bad_lines() {
        let text = "# header\n\nfit chest 3.5 # trailing\nfit waist 99\nfit nope 1\nfit hips abc\nfit hips\nbogus chest 1\nfit legs 0\n";
        let (v, bad) = from_text(text);
        assert_eq!(v.0[find("chest").unwrap()], 3.5);
        assert_eq!(v.0[find("waist").unwrap()], FIT_HI);
        assert_eq!(v.0[find("hips").unwrap()], 0.0);
        assert_eq!(v.0[find("legs").unwrap()], 0.0);
        assert_eq!(bad, 4, "unknown key, bad number, short line, wrong tag");
        let (empty, bad) = from_text("");
        assert_eq!((empty, bad), (Values::default(), 0));
    }

    #[test]
    fn fit_file_writes_only_non_zero_sliders_under_the_model_name() {
        let mut v = Values::default();
        v.set(find("bust").unwrap(), -2.25);
        let txt = to_text(&v);
        let lines: Vec<&str> = txt.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(lines, ["fit bust -2.25"]);
        assert_eq!(from_text(&txt).0, v);
        assert_ne!(file_name(1), file_name(2));
    }
}
