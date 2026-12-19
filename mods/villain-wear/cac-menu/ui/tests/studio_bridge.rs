mod common;
use common::*;

use cac_core::{Environment, GateInfo, StudioSample};
use cac_ui::environment::EntryRefusal;
use cac_ui::studio_bridge::*;
use cac_ui::world_status::*;

const HERE: Environment = Environment::CurrentLocation;

fn facet_of(v: &WorldStatusView, f: FacetName) -> &FacetStatusView {
    v.facets.iter().find(|x| x.facet == f).unwrap_or_else(|| panic!("{f:?} missing in {:?}", v.facets))
}

fn gate_with(f: impl FnOnce(&mut GateInfo)) -> GateInfo {
    let mut g = calm();
    f(&mut g);
    g
}

#[test]
fn unsafe_vs_unverified_from_real_gate_info() {
    // vehicle: known unsafe, flows through verbatim
    let g = gate_with(|g| {
        g.in_vehicle = Some(true);
        g.wanted_stars = Some(2);
    });
    let blocked = |g: &GateInfo| check_entry(Some(g), HERE).unwrap_err().button_reason();
    assert_eq!(blocked(&g), "Get out of the vehicle first");
    assert_eq!(blocked(&GateInfo::default()), "player not verified (and 11 more)");
    assert_eq!(blocked(&gate_with(|g| g.mission = None)), "mission not verified");
    assert_eq!(blocked(&gate_with(|g| { g.phone_open = None; g.paused = None; })), "pause not verified (and 1 more)");
    assert_eq!(blocked(&gate_with(|g| { g.player_present = None; g.paused = Some(true); })), "The title is paused");
    let g = gate_with(|g| { g.cutscene = None; g.ragdoll = None; });
    let Err(EntryRefusal::Unverified(signals)) = check_entry(Some(&g), HERE) else { panic!() };
    assert_eq!(signals.iter().map(|s| s.name).collect::<Vec<_>>(), ["cutscene", "ragdoll"]);
    assert_eq!(check_entry(None, HERE).unwrap_err().button_reason(), "game state not verified");
    assert_eq!(check_entry(Some(&calm()), Environment::DogIsland).unwrap_err().headline(), "Its location and loading have not been verified in this build");
}

#[test]
fn clock_readings_do_not_claim_unsupported_controls() {
    let sample = StudioSample { gate: calm(), clock_readable: true };
    let v = panel_status(Some(&sample), HERE);
    assert!(matches!(facet_of(&v, FacetName::Weather).availability, FacetAvail::Unsupported(_)));
    assert!(matches!(facet_of(&v, FacetName::Camera).availability, FacetAvail::Unsupported(_)));
    assert!(matches!(&facet_of(&v, FacetName::Clock).availability, FacetAvail::Unverified(reason) if reason.starts_with("Readable")));
    let unreadable = panel_status(Some(&StudioSample { clock_readable: false, ..sample }), HERE);
    assert!(matches!(&facet_of(&unreadable, FacetName::Clock).availability, FacetAvail::Unverified(reason) if !reason.starts_with("Readable")));
}
