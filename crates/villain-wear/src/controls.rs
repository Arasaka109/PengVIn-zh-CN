//! The studio's look controls over the ported Vicky code: the settings statics (and their file `vicky-swap.ini`),
//! the saved outfit (`vicky-outfit.txt`) and the bookkeeping `wears` keeps. Nothing here calls into the game
//! except `put_on_now`, which only raises the request the frame work acts on, and only when that work is on.

use cac_core::outfits::look_id;
use cac_ui::backend::{CommitInfo, Controls, ControlsApi, FrameWork, HookState, WardrobeMode};

use crate::pswap::settings::Wardrobe as PsWardrobe;
use crate::settings;
use crate::wears::{self, HookStatus};

pub struct DllControls;

/// The look controls persist their value in files beside the DLL (`vicky-swap.ini`, `vicky-outfit.txt`) and only
/// have an effect through the character hooks. With `character_hooks` off (the default, and Experiment 4) every
/// change is therefore refused here: the studio can read these values but cannot write anything.
fn writable() -> bool {
    wears::hooks_enabled()
}

const READ_ONLY: &str = "the look controls are read-only while character_hooks is off (nothing is written)";

fn mode_of(w: PsWardrobe) -> WardrobeMode {
    match w {
        PsWardrobe::Off => WardrobeMode::Off,
        PsWardrobe::Auto => WardrobeMode::Auto,
        PsWardrobe::On => WardrobeMode::On,
    }
}

fn wardrobe_of(m: WardrobeMode) -> PsWardrobe {
    match m {
        WardrobeMode::Off => PsWardrobe::Off,
        WardrobeMode::Auto => PsWardrobe::Auto,
        WardrobeMode::On => PsWardrobe::On,
    }
}

fn active_lead() -> usize {
    if let Some(s) = crate::outfits_logic::swap() {
        return s.lead;
    }
    if crate::coll_dress::PLAYER_MODEL.load(std::sync::atomic::Ordering::Relaxed) == crate::probe_logic::JASON_KEY {
        1
    } else {
        0
    }
}

fn active_lead_gender() -> cac_core::Gender {
    if let Some(g) = crate::probe_logic::edited_body() {
        return g;
    }
    if active_lead() == 1 {
        cac_core::Gender::Male
    } else {
        cac_core::Gender::Female
    }
}

fn current_look(lead: usize, count: usize) -> usize {
    let cap = count.max(1);
    if crate::outfits_logic::swap().is_some() {
        return crate::pswap::settings::look(lead).min(cap - 1);
    }
    if let Some(base) = crate::player_wear::published_base() {
        if let Some(idx) = crate::outfits_logic::worn_look_index(&base) {
            return idx.min(cap - 1);
        }
    }
    0
}

impl ControlsApi for DllControls {
    fn read(&self) -> Controls {
        let lead = active_lead();
        let look_count = crate::outfits_logic::look_count();
        let hooks_on = wears::hooks_enabled();
        Controls {
            mod_on: !settings::restore(),
            look: current_look(lead, look_count),
            look_count,
            // the game wardrobe of the built-in Protagonist Swap (protagonist-swap.ini `wardrobe`), owner 12-12
            wardrobe: mode_of(crate::pswap::settings::wardrobe(lead)),
            saved_pieces: if hooks_on {
                wears::saved_count()
            } else {
                crate::saved_looks::quick_outfit_count(active_lead_gender())
            },
            commit: wears::last_commit().map(|t| CommitInfo {
                pieces: t.pieces,
                body_added: t.body_added,
                left_out: t.left_out,
                acted: t.acted,
                left_alone: t.left_alone,
            }),
            hooks: match wears::hook_status() {
                HookStatus::Disabled => HookState::Disabled,
                HookStatus::NotPlaced => HookState::NotPlaced,
                HookStatus::Degraded { stuck } => HookState::Degraded { stuck },
                HookStatus::Unsafe { reason } => HookState::Unsafe { reason },
                HookStatus::Placed => HookState::Placed,
                HookStatus::Refused { reason, other_tool } => HookState::Refused { reason, other_tool },
            },
            frame_work: if hooks_on { wears::frame_work() } else { FrameWork::On },
        }
    }

    fn set_mod_on(&mut self, on: bool) {
        if !writable() {
            return;
        }
        settings::set_restore(!on);
    }

    fn set_look(&mut self, look: usize) {
        // Correlates to the chosen model's outfits (not gated by legacy character_hooks).
        let count = crate::outfits_logic::look_count();
        let idx = if count > 0 { look.min(count - 1) } else { look };
        if let Some(s) = crate::outfits_logic::swap() {
            let same = crate::pswap::settings::look(s.lead) == idx;
            crate::pswap::settings::set_look(s.lead, idx);
            if same {
                crate::pswap::wears::redress(s.lead);
            }
            crate::probe_logic::push_takeover_cmd(crate::probe_logic::TakeoverCmd::Rebase);
            return;
        }
        if let Some(id) = look_id(idx).filter(|id| crate::outfits_logic::has_ready_outfit(*id)) {
            crate::probe_logic::set_takeover_pick(id);
            crate::probe_logic::push_takeover_cmd(crate::probe_logic::TakeoverCmd::Keep(id));
        }
    }

    fn set_wardrobe(&mut self, mode: WardrobeMode) {
        // Protagonist Swap's setting, not the Vicky look's: not gated by character_hooks (owner 12-12 "we should
        // be able to change it")
        crate::pswap::settings::set_wardrobe(active_lead(), wardrobe_of(mode));
    }

    fn save_outfit(&mut self) -> Result<usize, String> {
        if writable() {
            return wears::save_outfit();
        }
        let Some(pieces) = crate::player_wear::published_pairs().filter(|p| !p.is_empty()) else {
            return Err("character look is not ready yet".into());
        };
        let lead = active_lead_gender();
        let cw = crate::saved_looks::current_colourways();
        let mat = crate::saved_looks::current_mat_overrides();
        let look = crate::saved_looks::capture_live_appearance(lead, &pieces, &cw, &mat);
        crate::saved_looks::save_quick_outfit(lead, &look)
    }

    fn clear_outfit(&mut self) {
        if writable() {
            wears::clear_outfit();
        } else {
            crate::saved_looks::clear_quick_outfit(active_lead_gender());
        }
    }

    fn put_on_now(&mut self) -> Result<(), String> {
        if !writable() {
            let lead = active_lead_gender();
            let Some(look) = crate::saved_looks::load_quick_outfit(lead) else {
                return Err("no outfit is saved yet".into());
            };
            let (items, vars) = crate::saved_looks::split_look_pieces(&look);
            if items.is_empty() {
                return Err("saved outfit has no pieces".into());
            }
            let needs_bump = crate::saved_looks::apply_live_extras_headless(lead, &look);
            crate::pack_hold::note_look(items.iter().copied());
            crate::probe_logic::push_apply_look(items.clone(), vars.clone());
            if needs_bump {
                crate::probe_logic::bump_takeover_pick();
            }
            crate::player_wear::publish_base_and_vars(&items, &vars);
            crate::player_wear::request();
            return Ok(());
        }
        match wears::frame_work() {
            FrameWork::On => {}
            FrameWork::Off => return Err("putting an outfit on while the game runs is switched off (frame_work = off in villain-wear-render.txt); it is put on at the next load".into()),
            FrameWork::Faulted => return Err("the live dressing failed once in this session and is stopped; it is put on at the next load".into()),
        }
        if wears::saved_count() == 0 {
            return Err("no outfit is saved yet".into());
        }
        wears::request_live();
        Ok(())
    }
}
