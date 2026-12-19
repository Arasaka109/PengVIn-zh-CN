use cac_core::{check_gate_info, GateInfo, UNVERIFIED_HEADLINE};

pub fn calm() -> GateInfo {
    GateInfo {
        player_present: Some(true),
        paused: Some(false),
        in_vehicle: Some(false),
        wanted_stars: Some(0),
        health_fraction: Some(1.0),
        loading: Some(false),
        cutscene: Some(false),
        mission: Some(false),
        interior_transition: Some(false),
        phone_open: Some(false),
        swimming: Some(false),
        ragdoll: Some(false),
    }
}

type Set = fn(&mut GateInfo);

fn cells() -> Vec<(&'static str, Set, Set)> {
    vec![
        ("player", |g| g.player_present = Some(false), |g| g.player_present = None),
        ("loading", |g| g.loading = Some(true), |g| g.loading = None),
        ("pause", |g| g.paused = Some(true), |g| g.paused = None),
        ("cutscene", |g| g.cutscene = Some(true), |g| g.cutscene = None),
        ("mission", |g| g.mission = Some(true), |g| g.mission = None),
        ("interior transition", |g| g.interior_transition = Some(true), |g| g.interior_transition = None),
        ("vehicle", |g| g.in_vehicle = Some(true), |g| g.in_vehicle = None),
        ("wanted level", |g| g.wanted_stars = Some(1), |g| g.wanted_stars = None),
        ("health", |g| g.health_fraction = Some(0.0), |g| g.health_fraction = None),
        ("phone", |g| g.phone_open = Some(true), |g| g.phone_open = None),
        ("swimming", |g| g.swimming = Some(true), |g| g.swimming = None),
        ("ragdoll", |g| g.ragdoll = Some(true), |g| g.ragdoll = None),
    ]
}

#[test]
fn known_safe_proceeds_up_to_the_health_boundary() {
    for h in [0.25f32, 0.2500001, 0.5, 1.0] {
        let mut g = calm();
        g.health_fraction = Some(h);
        assert!(check_gate_info(&g).is_ok(), "health {h}");
    }
}

#[test]
fn each_known_unsafe_signal_refuses_by_its_own_name() {
    let extremes: [(&str, Set); 3] = [
        ("wanted level", |g| g.wanted_stars = Some(u32::MAX)),
        ("health", |g| g.health_fraction = Some(0.2499)),
        ("health", |g| g.health_fraction = Some(-1.0)),
    ];
    for (name, set) in cells().into_iter().map(|c| (c.0, c.1)).chain(extremes) {
        let mut g = calm();
        set(&mut g);
        assert_eq!(check_gate_info(&g).unwrap_err().gate, name);
    }
}

#[test]
fn known_unsafe_wins_over_unknown() {
    let mut g = GateInfo::default();
    g.in_vehicle = Some(true);
    assert_eq!(check_gate_info(&g).unwrap_err().gate, "vehicle");
}

#[test]
fn a_single_unknown_gate_is_the_only_blocking_entry() {
    for (name, _, set_unknown) in cells() {
        let mut g = calm();
        set_unknown(&mut g);
        let r = check_gate_info(&g).unwrap_err();
        assert_eq!((r.gate, r.blocking.into_iter().map(|g| g.name).collect::<Vec<_>>()), ("unverified", vec![name]));
    }
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut g = calm();
        g.health_fraction = Some(bad);
        let r = check_gate_info(&g).unwrap_err();
        assert_eq!((r.gate, r.blocking.into_iter().map(|g| g.name).collect::<Vec<_>>()), ("unverified", vec!["health"]), "{bad}");
    }
}

#[test]
fn nothing_known_lists_every_gate_in_table_order() {
    let r = check_gate_info(&GateInfo::default()).unwrap_err();
    assert_eq!(r.reason, UNVERIFIED_HEADLINE);
    assert_eq!(r.blocking.iter().map(|g| g.name).collect::<Vec<_>>(), cells().iter().map(|c| c.0).collect::<Vec<_>>());
}
