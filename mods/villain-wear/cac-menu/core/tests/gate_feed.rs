use cac_core::{decode_position, GateFeed, GateSignals, RawSignals, LOAD_QUIET_MS};

pub const P: [f32; 3] = [-3800.0, 2400.0, 20.0];

pub fn raw(pause: u8, veh: u64, ped: u64, pos: [f32; 3]) -> RawSignals {
    RawSignals { pause_byte: Some(pause), vehicle_ptr: Some(veh), ped_ptr: Some(ped), position: Some(pos) }
}

#[test]
fn each_reader_decodes_to_known_safe_known_unsafe_or_unknown() {
    for (b, paused, loading) in [(0u8, false, false), (1, true, false), (2, true, true), (3, true, false), (127, true, false), (255, true, false)] {
        let o = GateSignals::new().observe(raw(b, 0, 5, P));
        assert_eq!((o.gate.paused, o.gate.loading, o.cause.transition_byte), (Some(paused), Some(loading), loading), "byte {b}");
    }
    for (v, in_vehicle) in [(0u64, false), (1, true), (0xdead_beef, true), (u64::MAX, true)] {
        assert_eq!(GateSignals::new().observe(raw(0, v, 5, P)).gate.in_vehicle, Some(in_vehicle), "vehicle {v:#x}");
    }
    for (ped, present) in [(0u64, false), (9, true), (u64::MAX, true)] {
        assert_eq!(GateSignals::new().observe(raw(0, 0, ped, P)).gate.player_present, Some(present), "ped {ped:#x}");
    }
    let o = GateSignals::new().observe(RawSignals::default());
    assert_eq!((o.gate.paused, o.gate.in_vehicle, o.gate.player_present, o.gate.loading), (None, None, None, None));
    assert!(!o.cause.any(), "an unreadable pause byte is not a load");
}

#[test]
fn a_position_jump_is_a_load_past_the_threshold() {
    let at = |d: [f32; 3]| {
        let mut s = GateSignals::new();
        s.observe(raw(0, 0, 5, P));
        let o = s.observe(raw(0, 0, 5, [P[0] + d[0], P[1] + d[1], P[2] + d[2]]));
        assert_eq!(o.gate.loading, Some(o.cause.position_jump));
        o.cause.position_jump
    };
    assert!(!at([200.0, 0.0, 0.0]), "exactly the threshold is not a jump");
    assert!(at([200.01, 0.0, 0.0]));
    assert!(!at([199.99, 0.0, 0.0]));
    assert!(at([0.0, 0.0, 200.5]), "vertical jump counts");
    assert!(at([120.0, 120.0, 120.0]), "3D distance 207");
    assert!(!at([115.0, 115.0, 0.0]), "3D distance 162");
    assert!(at([-1.0e30, 1.0e30, 0.0]), "squares overflow to infinity: still a jump");
}

#[test]
fn an_unusable_position_never_hides_the_next_jump() {
    let mut s = GateSignals::new();
    s.observe(raw(0, 0, 5, P));
    for _ in 0..5 {
        assert!(!s.observe(RawSignals { position: None, ..raw(0, 0, 5, P) }).cause.any());
    }
    assert!(s.observe(raw(0, 0, 5, [P[0] + 5000.0, P[1], P[2]])).cause.position_jump);
    let mut s = GateSignals::new();
    s.observe(raw(0, 0, 5, P));
    let flagged_now = s.observe(raw(0, 0, 5, [f32::NAN, 0.0, 0.0])).cause.any();
    let o = s.observe(raw(0, 0, 5, [P[0] + 5000.0, P[1], P[2]]));
    assert!(flagged_now || o.cause.position_jump, "neither the NaN sample nor the 5000-unit teleport after it was noticed");
    let mut s = GateSignals::new();
    s.observe(raw(0, 0, 5, P));
    assert!(s.observe(raw(0, 0, 5, [f32::INFINITY, 0.0, 0.0])).cause.position_jump);
    let o = s.observe(raw(0, 0, 5, P));
    assert!(!o.cause.position_jump || o.edge.is_none(), "the return from the same glitch is not a second load");
}

#[test]
fn decode_position_is_local_plus_sector_times_32_and_rejects_non_finite() {
    let mk = |x: f32, y: f32, z: f32, sx: i16, sy: i16| {
        let mut b = [0u8; 16];
        b[0..4].copy_from_slice(&x.to_le_bytes());
        b[4..8].copy_from_slice(&y.to_le_bytes());
        b[8..12].copy_from_slice(&z.to_le_bytes());
        b[12..14].copy_from_slice(&sx.to_le_bytes());
        b[14..16].copy_from_slice(&sy.to_le_bytes());
        b
    };
    assert_eq!(decode_position(&mk(1.5, -2.0, 20.0, -120, 75)), Some([1.5 - 3840.0, -2.0 + 2400.0, 20.0]));
    assert!(decode_position(&mk(0.0, 0.0, 0.0, i16::MIN, i16::MAX)).is_some());
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(decode_position(&mk(bad, 0.0, 0.0, 0, 0)), None);
        assert_eq!(decode_position(&mk(0.0, bad, 0.0, 0, 0)), None);
        assert_eq!(decode_position(&mk(0.0, 0.0, bad, 0, 0)), None);
    }
}

#[test]
fn the_feed_alone_refuses_entry_because_deferred_gates_have_no_signal() {
    let mut feed = GateFeed::new();
    feed.pump(raw(0, 0, 5, P), 1000);
    let e = feed.entry_check().unwrap_err();
    assert_eq!(e.gate, "unverified");
}

#[test]
fn a_load_keeps_the_clock_stale_until_the_quiet_window_ends() {
    let mut feed = GateFeed::new();
    let mut now = 1_000;
    feed.pump(raw(0, 0, 5, P), now);
    now += 100;
    feed.pump(raw(2, 0, 5, P), now);
    assert!(feed.clock_stale());
    now += LOAD_QUIET_MS - 1;
    feed.pump(raw(0, 0, 5, P), now);
    assert!(feed.clock_stale() && feed.loading());
    now += 1;
    feed.pump(raw(0, 0, 5, P), now);
    assert!(!feed.clock_stale() && !feed.loading());
}

#[test]
fn clock_stepping_backwards_does_not_wedge_loading() {
    let mut feed = GateFeed::new();
    let mut now = 1_000_000;
    feed.pump(raw(2, 0, 5, P), now);
    for i in 0..10u64 {
        now = 10_000 + i * 1_000;
        feed.pump(raw(0, 0, 5, P), now);
    }
    assert!(!feed.loading(), "still 'loading' 9 s of monotonic quiet after the clock stepped back");
}
