//! Audit of `villain-wear-render.txt`: every key the code reads (`KNOWN_KEYS`), a typo finder over them
//! (`unknown_keys`, logged at start), and tests that the shipped release defaults (`../release-render.txt`, copied
//! by tools/release-pengvin.sh) carry no dev / diagnostic behaviour and that a missing, empty or garbled file
//! falls back to the code defaults. Villain Wear never writes this file (it is the owner's hand-edited config, and
//! `install-data.sh` keeps an existing one), so there is no save path that could drop comments or unknown lines.
//! Std only. Keep `KNOWN_KEYS` in step with the readers when a key is added.

/// Every key of villain-wear-render.txt that some reader in this crate (or cac-core / cac-body-pure) looks up.
pub const KNOWN_KEYS: &[&str] = &[
    "add_items", "anim_unfreeze", "anim_wheel", "anim_wheel_key", "anim_wheel_mode", "anim_wheel_pad", "anims_file",
    "appearance", "auto_hide", "body_shape", "card_capture", "card_capture_all_variations", "card_capture_dir", "card_capture_facing_turn_deg",
    "card_capture_fast", "card_capture_idle_s", "card_capture_ignore_input", "card_capture_only", "card_capture_order",
    "card_capture_prefetch", "card_capture_retake", "card_capture_retake_since", "card_capture_salon", "card_capture_session",
    "card_capture_settle_ms", "card_capture_skip", "card_capture_slow_time_scale", "card_capture_stream_check",
    "card_capture_target", "character_hooks", "eye_tint_scope", "face_sculpt", "frame_hook", "frame_work",
    "fur_capture", "furry_aggro", "furry_aggro_radius_m", "furry_aggro_source", "furry_aggro_task", "furry_hostility",
    "furry_hostility_armed", "furry_hostility_npc", "furry_hostility_npc_radius_m", "furry_hostility_police",
    "furry_hostility_police_radius_m", "furry_hostility_star", "furry_hostility_unverified", "gate_feed",
    "hair_colour", "hold_exposure", "jiggle", "look_swap", "mask_vignette", "mask_vignette_mesh",
    "mask_vignette_strength", "menu_block_calls", "menu_block_notifications", "menu_calm", "menu_do_not_disturb",
    "mesh_patch", "mesh_patch_clamp_mm", "mesh_patch_header", "mesh_patch_strands", "minimap_zoom", "mode",
    "model_swap", "nails_pose", "native_trace", "native_trace_rate", "native_trace_set", "noon", "noon_hour", "npc_items",
    "pack_hold", "parlor_model", "phone_diag", "photo_fade", "photo_heading", "photo_spot", "photo_stream_ms",
    "photo_weather", "preview_copy", "preview_copy_keep", "preview_dress", "preview_dress_single", "probe",
    "probe_capture", "probe_capture_dir", "probe_e0", "probe_e0_items", "probe_force_save", "probe_hat", "probe_hat_alt_item",
    "probe_hat_alt_model", "probe_hat_hold", "probe_hat_item", "probe_hat_lod", "probe_hat_model", "probe_hat_pack",
    "probe_hat_request_flag", "probe_scene", "probe_takeover", "protag_swap", "recolor_fur", "recolor_fur_hold_ms",
    "recolor_fur_index", "recolor_fur_items", "recolor_fur_zones", "recolor_item", "recolor_test", "script_host",
    "script_host_skip", "section_cam", "shop_cam_log", "skin_tone", "strand_zones", "studio_adapter", "studio_ui",
    "takeover_cycle_s", "takeover_items", "texture_override", "tint_test", "tint_test_value", "tint_test_view",
    "world_freeze", "world_freeze_time_scale",
];

/// The `key = value` lines (comments stripped, `#` starts one) whose key no reader knows: typos or keys of an older
/// build. Each is (1-based line number, key as written). Case-insensitive like the readers.
pub fn unknown_keys(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("");
        let Some((k, _)) = line.split_once('=') else { continue };
        let k = k.trim();
        if !k.is_empty() && !KNOWN_KEYS.iter().any(|n| n.eq_ignore_ascii_case(k)) {
            out.push((i + 1, k.to_string()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{card_capture_logic as cc, photo_spot_logic as ps, probe_logic::ProbeConfig, world_freeze_logic as wf};

    const RELEASE: &str = include_str!("../release-render.txt");

    #[test]
    fn known_keys_sorted_unique() {
        let mut v: Vec<&str> = KNOWN_KEYS.to_vec();
        v.sort_unstable();
        v.dedup();
        assert_eq!(v.len(), KNOWN_KEYS.len(), "duplicate key");
        assert_eq!(v, KNOWN_KEYS, "keep the list sorted");
    }

    #[test]
    fn release_file_has_only_known_keys_each_once() {
        assert!(unknown_keys(RELEASE).is_empty(), "{:?}", unknown_keys(RELEASE));
        let mut seen = std::collections::HashSet::new();
        for line in RELEASE.lines() {
            if let Some((k, _)) = line.split('#').next().unwrap_or("").split_once('=') {
                assert!(seen.insert(k.trim().to_ascii_lowercase()), "key {} twice", k.trim());
            }
        }
    }

    #[test]
    fn unknown_keys_finds_typos_and_ignores_comments() {
        let t = "# card_captur = on\nCard_Capture = off\ncard_captur = on # typo\nnoon=off\nno equals here\nprotag_swap = off\nlegacy_swap = off\n";
        assert_eq!(unknown_keys(t), vec![(3, "card_captur".to_string()), (7, "legacy_swap".to_string())]);
    }

    #[test]
    fn release_defaults_ship_no_dev_behaviour() {
        let (p, w) = ProbeConfig::parse(RELEASE);
        assert!(w.is_empty(), "{w:?}");
        assert!(!p.capture && !p.noon && !p.e0 && !p.hat && !p.force_save, "probe/diag switches");
        assert!(p.auto_hide && p.scene && p.takeover && p.preview_copy && p.model_swap && p.section_cam);
        let (c, w) = cc::Config::parse(RELEASE);
        assert!(w.is_empty(), "{w:?}");
        assert!(!c.on && !c.fast, "card capture off");
        assert!(cc::parse_skip(RELEASE).is_empty());
        let (s, w) = ps::Config::parse(RELEASE);
        assert!(w.is_empty(), "{w:?}");
        assert!(!s.session, "photo session off");
        let (f, w) = wf::Config::parse(RELEASE);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(f.mode, wf::Mode::Capture, "freeze only while capturing");
        assert!(!f.hold_exposure);
        assert_eq!(f.time_scale, 1.0);
        for k in ["character_hooks", "frame_work", "studio_ui", "studio_adapter", "probe", "gate_feed", "fur_capture", "native_trace", "shop_cam_log", "recolor_test", "tint_test", "recolor_fur", "card_capture_only", "card_capture_target", "card_capture_retake"] {
            assert!(!crate::wears_logic::parse_flag(RELEASE, k), "{k} must not be on in the release");
        }
        assert_eq!(crate::wears_logic::parse_value(RELEASE, "tint_test"), None);
        assert_eq!(crate::appearance_logic::parse_config(RELEASE).0, crate::appearance_logic::Config::default(), "no forced look");
        assert_eq!(crate::wears_logic::parse_value(RELEASE, "mode").as_deref(), Some("canvas"));
    }

    fn all_defaults(text: &str) {
        let (p, _) = ProbeConfig::parse(text);
        let d = ProbeConfig::default();
        assert_eq!(p, d, "probe config for {text:?}");
        assert!(!p.capture && !p.noon && !p.auto_hide && !p.model_swap && !p.scene && !p.takeover);
        let (c, _) = cc::Config::parse(text);
        assert!(!c.on);
        assert_eq!(wf::Config::parse(text).0.mode, wf::Mode::Off);
        assert!(!ps::Config::parse(text).0.session);
        assert!(!crate::wears_logic::parse_flag(text, "frame_hook"));
        assert!(!crate::wears_logic::parse_flag(text, "character_hooks"));
        assert!(!matches!(crate::wears_logic::parse_value(text, "mode").as_deref(), Some("observe" | "rect" | "canvas")), "overlay stays off");
        assert!(unknown_keys(text).len() <= text.lines().count());
    }

    #[test]
    fn missing_empty_or_garbled_config_falls_back_to_defaults() {
        // missing file reads as empty text (lib.rs: unwrap_or_default); a non-UTF-8 file fails read_to_string the same way
        for t in ["", "\n\n", "# only comments\n   # more", "=", "= on", "mode", "mode =", "card_capture = ??? on", "\u{0}\u{1}\u{2}=\u{ff}", "a = b = c", &"x".repeat(100_000), &"card_capture =\n".repeat(5000)] {
            all_defaults(t);
        }
    }

    #[test]
    fn bad_values_keep_defaults_and_warn() {
        let t = "card_capture = maybe\nworld_freeze = sometimes\nworld_freeze_time_scale = fast\ncard_capture_idle_s = -4\nphoto_spot = nowhere\ntakeover_items = zz,1\nprobe_hat_hold = 0\n";
        let (c, w) = cc::Config::parse(t);
        assert!(!c.on && !w.is_empty());
        let (f, w) = wf::Config::parse(t);
        assert!(!w.is_empty());
        assert!(f.time_scale.is_finite() && f.time_scale >= wf::MIN_SCALE);
        let (p, w) = ProbeConfig::parse(t);
        assert!(!w.is_empty());
        assert_eq!(p.takeover_items, ProbeConfig::default().takeover_items);
        let (s, w) = ps::Config::parse(t);
        assert!(!w.is_empty());
        assert_eq!(s.spot, ps::Config::default().spot);
    }

    #[test]
    fn last_line_wins_and_case_and_comments() {
        let t = "Card_Capture = on\ncard_capture = off # no\n";
        assert!(!cc::Config::parse(t).0.on);
        assert!(cc::Config::parse("CARD_CAPTURE=ON").0.on);
        assert!(!cc::Config::parse("# card_capture = on").0.on);
    }
}
