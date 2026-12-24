use super::{Checks, Ruling, pursue, settled};

#[test]
fn the_car_is_given_the_routes_velocity_plus_what_takes_it_back() {
    let cases = [
        ("on the route", [0., 0.], [3., -40.], [3., -40.]),
        ("1 m behind: 3 m/s more", [0., -1.], [0., -40.], [0., -43.]),
        ("1 m beside: 3 m/s across", [1., 0.], [0., -40.], [3., -40.]),
        (
            "2.5 m off, as far as it gets without a long frame",
            [1.5, -2.],
            [0., -30.],
            [4.5, -36.],
        ),
        (
            "13 m behind at 250 km/h: 20 m/s more",
            [0., -13.],
            [0., -70.],
            [0., -90.],
        ),
        (
            "13 m off across a slow corner: 20 m/s",
            [13., 0.],
            [0., -10.],
            [20., -10.],
        ),
        (
            "13 m behind at 310 km/h: up to 100 m/s",
            [0., -13.],
            [0., -86.],
            [0., -100.],
        ),
        (
            "13 m behind at the route's fastest: the 8 m/s it always had",
            [0., -13.],
            [0., -94.],
            [0., -102.],
        ),
    ];
    for (name, off, velocity, want) in cases {
        let got = pursue(off, velocity);
        assert!(
            (got[0] - want[0]).abs() < 1e-3 && (got[1] - want[1]).abs() < 1e-3,
            "case {name}: {got:?}"
        );
    }
}

#[test]
fn a_car_thrown_back_by_a_long_frame_is_within_the_check_again_in_a_fifth_of_a_second() {
    // 134.1 s: the route goes 70 m/s and a 190 to 220 ms frame left the car 10.5 to 13 m behind. The check a second
    // apart allows 10 m.
    let (mut gap, mut seconds) = (13f32, 0f32);
    let mut least = gap;
    while seconds < 2. {
        let [_, vy] = pursue([0., -gap], [0., -70.]);
        gap -= (-vy - 70.) / 60.;
        seconds += 1. / 60.;
        least = least.min(gap);
        if gap > 10. {
            assert!(seconds < 0.2, "still {gap} m behind after {seconds} s");
        }
    }
    assert!(gap < 0.1, "the car is back on the route: {gap} m");
    assert!(
        least >= 0.,
        "the car does not run past its place: {least} m"
    );
}

#[test]
fn a_verdict_waits_half_a_second_after_a_long_frame_and_0_9_s_at_most() {
    let cases = [
        (
            "no long frame: when the check falls due",
            134.0,
            None,
            134.0,
            true,
        ),
        (
            "no long frame: not before it falls due",
            134.0,
            None,
            133.98,
            false,
        ),
        (
            "the frame ended 0.72 s before, as at 138.0 s",
            138.0,
            Some(137.28),
            138.0,
            true,
        ),
        (
            "the frame ended 0.02 s before, as at 134.1 s",
            134.06,
            Some(134.04),
            134.06,
            false,
        ),
        (
            "0.3 s after that frame",
            134.06,
            Some(134.04),
            134.34,
            false,
        ),
        (
            "half a second after that frame",
            134.06,
            Some(134.04),
            134.55,
            true,
        ),
        (
            "another long frame while it waits",
            134.06,
            Some(134.4),
            134.6,
            false,
        ),
        (
            "half a second after the second frame",
            134.06,
            Some(134.4),
            134.92,
            true,
        ),
        (
            "long frames without end: not yet at 0.85 s",
            134.06,
            Some(134.9),
            134.91,
            false,
        ),
        (
            "long frames without end: 0.9 s after it fell due",
            134.06,
            Some(134.95),
            134.97,
            true,
        ),
    ];
    for (name, due, long_frame_ended, t, want) in cases {
        assert_eq!(settled(due, long_frame_ended, t), want, "case {name}");
    }
}

/// The gameplay is on the route, or off it.
const ON: bool = false;
const OFF: bool = true;

/// A tick of the checks: the time, when the last long frame ended, whether the route is over, and whether the
/// gameplay is off the route.
type Tick = (f32, Option<f32>, bool, bool);

/// Whether a tick takes the second's look, and its ruling when it has something to judge.
type Told = (bool, Option<Ruling>);

fn rulings(next: f32, ticks: &[Tick]) -> Vec<Told> {
    let mut checks = Checks { next, owed: None };
    ticks
        .iter()
        .map(|&(t, long_frame_ended, over, left)| {
            let turn = checks.turn(t, long_frame_ended, over);
            let ruling = turn
                .judges()
                .then(|| checks.rule(&turn, t, long_frame_ended, left));
            (turn.look, ruling)
        })
        .collect()
}

fn passed(waited: Option<f32>, look: Option<f32>) -> Option<Ruling> {
    Some(Ruling::Passed([waited, look]))
}

#[test]
fn the_runs_that_ended_at_134_s_fail_their_look_and_pass_half_a_second_after_the_frame() {
    // Two runs: a frame of 190 and of 220 ms ended 20 and 30 ms before the look, which found the car 10.6 and
    // 12.7 m behind a route that goes 68 m/s there. The check allows 10 m, and the car then caught up 8 m/s.
    for (behind, before_the_look) in [(10.6f32, 0.02f32), (12.7, 0.03)] {
        let look = 134.01;
        let frame_ended = look - before_the_look;
        let mut gap = behind + 8. * before_the_look;
        let mut checks = Checks {
            next: 134.,
            owed: None,
        };
        let mut told = vec![];
        let (mut t, mut step) = (frame_ended, before_the_look);
        while t < 134.9 {
            let [_, vy] = pursue([0., -gap], [0., -68.]);
            gap -= (-vy - 68.) * step;
            t += step;
            step = 1. / 60.;
            let turn = checks.turn(t, Some(frame_ended), false);
            if turn.judges() {
                told.push((t, gap, checks.rule(&turn, t, Some(frame_ended), gap > 10.)));
            }
        }
        let [
            (at, off, Ruling::Waits),
            (then, back, Ruling::Passed([Some(due), None])),
        ] = told[..]
        else {
            panic!("{told:?}");
        };
        assert!((at - look).abs() < 0.001 && due == at, "the look at {at} s");
        assert!(off > 10., "{off} m behind at the look");
        assert!(back < 5., "{back} m behind at the verdict");
        assert!(
            (0.5..0.52).contains(&(then - frame_ended)),
            "the verdict came at {then} s"
        );
    }
}

#[test]
fn a_look_has_its_verdict_at_once_and_waits_only_when_it_fails_after_a_long_frame() {
    let frame = Some(134.04);
    let second = Some(134.48);
    let cases: [(&str, f32, &[Tick], &[Told]); 15] = [
        (
            "no long frame: look and verdict together, once a second",
            134.,
            &[
                (133.98, None, false, ON),
                (134.01, None, false, ON),
                (134.03, None, false, ON),
                (135.0, None, false, ON),
            ],
            &[
                (false, None),
                (true, passed(None, Some(134.01))),
                (false, None),
                (true, passed(None, Some(135.0))),
            ],
        ),
        (
            "on the route just after a long frame: the verdict at once",
            134.,
            &[
                (134.06, frame, false, ON),
                (134.3, frame, false, ON),
                (134.56, frame, false, ON),
                (135.01, frame, false, ON),
            ],
            &[
                (true, passed(None, Some(134.06))),
                (false, None),
                (false, None),
                (true, passed(None, Some(135.01))),
            ],
        ),
        (
            "off the route with no long frame: the run ends",
            134.,
            &[(134.01, None, false, OFF)],
            &[(true, Some(Ruling::Left))],
        ),
        (
            "off the route 0.72 s after a long frame, as at 138.0 s: the run ends",
            138.,
            &[(138.0, Some(137.28), false, OFF)],
            &[(true, Some(Ruling::Left))],
        ),
        (
            "off the route just after a long frame: the verdict half a second after the frame",
            134.,
            &[
                (134.06, frame, false, OFF),
                (134.3, frame, false, OFF),
                (134.56, frame, false, ON),
                (135.01, frame, false, ON),
            ],
            &[
                (true, Some(Ruling::Waits)),
                (false, None),
                (false, passed(Some(134.06), None)),
                (true, passed(None, Some(135.01))),
            ],
        ),
        (
            "still off the route half a second after the frame: the run ends",
            134.,
            &[(134.06, frame, false, OFF), (134.56, frame, false, OFF)],
            &[(true, Some(Ruling::Waits)), (false, Some(Ruling::Left))],
        ),
        (
            "a second long frame while the verdict waits: 0.9 s after the look",
            134.,
            &[
                (134.06, frame, false, OFF),
                (134.5, second, false, OFF),
                (134.9, second, false, OFF),
                (134.97, second, false, ON),
                (135.02, second, false, ON),
            ],
            &[
                (true, Some(Ruling::Waits)),
                (false, None),
                (false, None),
                (false, passed(Some(134.06), None)),
                (true, passed(None, Some(135.02))),
            ],
        ),
        (
            "the next look comes while the verdict waits: both verdicts, and a view for each second",
            134.,
            &[
                (134.06, frame, false, OFF),
                (134.5, second, false, OFF),
                (134.9, second, false, OFF),
                (135.02, Some(135.02), false, ON),
                (135.04, Some(135.02), false, ON),
            ],
            &[
                (true, Some(Ruling::Waits)),
                (false, None),
                (false, None),
                (true, passed(Some(134.06), Some(135.02))),
                (false, None),
            ],
        ),
        (
            "the same when the frame before the next look is under 0.1 s",
            134.,
            &[
                (134.03, Some(134.01), false, OFF),
                (134.47, Some(134.45), false, OFF),
                (134.92, Some(134.45), false, ON),
                (135.01, Some(134.45), false, ON),
            ],
            &[
                (true, Some(Ruling::Waits)),
                (false, None),
                (false, None),
                (true, passed(Some(134.03), Some(135.01))),
            ],
        ),
        (
            "a look late in its second, after a frame that took the second's start: the verdict at the next look",
            134.,
            &[
                (134.52, Some(134.52), false, OFF),
                (134.8, Some(134.78), false, ON),
                (135.01, Some(134.78), false, ON),
            ],
            &[
                (true, Some(Ruling::Waits)),
                (false, None),
                (true, passed(Some(134.52), Some(135.01))),
            ],
        ),
        (
            "a verdict that has waited is not put off again at the next look",
            134.,
            &[
                (134.06, frame, false, OFF),
                (134.5, second, false, OFF),
                (134.9, second, false, OFF),
                (135.02, Some(135.02), false, OFF),
            ],
            &[
                (true, Some(Ruling::Waits)),
                (false, None),
                (false, None),
                (true, Some(Ruling::Left)),
            ],
        ),
        (
            "a look waits again after the one before it has passed",
            134.,
            &[
                (134.06, frame, false, OFF),
                (134.56, frame, false, ON),
                (135.03, Some(135.01), false, OFF),
                (135.53, Some(135.01), false, ON),
            ],
            &[
                (true, Some(Ruling::Waits)),
                (false, passed(Some(134.06), None)),
                (true, Some(Ruling::Waits)),
                (false, passed(Some(135.03), None)),
            ],
        ),
        (
            "the route ends while a verdict waits: it is given then, once",
            149.,
            &[
                (149.02, Some(149.0), false, OFF),
                (149.5, Some(149.45), false, OFF),
                (149.8, Some(149.75), false, OFF),
                (150.01, Some(149.75), true, ON),
                (150.04, Some(149.75), true, ON),
            ],
            &[
                (true, Some(Ruling::Waits)),
                (false, None),
                (false, None),
                (false, passed(Some(149.02), None)),
                (false, None),
            ],
        ),
        (
            "off the route when it ends with a verdict waiting: the run ends",
            149.,
            &[
                (149.02, Some(149.0), false, OFF),
                (149.8, Some(149.75), false, OFF),
                (150.01, Some(149.75), true, OFF),
            ],
            &[
                (true, Some(Ruling::Waits)),
                (false, None),
                (false, Some(Ruling::Left)),
            ],
        ),
        (
            "the route is over: no look",
            150.,
            &[(149.99, None, false, OFF), (150.0, None, true, OFF)],
            &[(false, None), (false, None)],
        ),
    ];
    for (name, next, ticks, want) in cases {
        assert_eq!(rulings(next, ticks), want, "case {name}");
    }
}

#[test]
fn when_every_frame_is_long_a_look_that_fails_is_judged_at_the_next() {
    // Eight frames a second: each tick ends a long frame, and no tick falls into the last tenth before a look.
    // The gameplay is off the route at 134 s only.
    let ticks: Vec<_> = (0..=24)
        .map(|i| 134. + i as f32 * 0.125)
        .map(|t| (t, Some(t), false, t == 134.))
        .collect();
    let told: Vec<(f32, Ruling)> = ticks
        .iter()
        .zip(rulings(134., &ticks))
        .filter_map(|(tick, (_, ruling))| Some((tick.0, ruling?)))
        .collect();
    assert_eq!(
        told,
        [
            (134., Ruling::Waits),
            (135., Ruling::Passed([Some(134.), Some(135.)])),
            (136., Ruling::Passed([None, Some(136.)])),
            (137., Ruling::Passed([None, Some(137.)])),
        ]
    );
}

#[test]
fn each_second_of_the_route_has_one_view_whatever_the_frames() {
    // Frames of 16 ms, and after the first tick at or after each of these times one of the given length, in ms.
    // After a frame of 150 ms or more the gameplay is off the route for 0.3 s. None comes in the warm-up: the route
    // takes no note of a long frame there, and a look that fails ends the run.
    let long = [
        (3_850, 180),
        (40_850, 190),
        (57_300, 400),
        (120_860, 150),
        (121_480, 150),
        (121_900, 120),
        (133_850, 220),
        (137_100, 273),
        (148_900, 150),
        (149_300, 200),
        (149_930, 110),
    ];
    let mut frames = long.iter().peekable();
    let (mut ms, mut ended, mut off_until) = (-8_000, None, i32::MIN);
    let mut checks = Checks {
        next: -8.,
        owed: None,
    };
    let (mut views, mut waits, mut pairs, mut at_the_end) = (vec![], 0, 0, 0);
    while ms <= 150_100 {
        let t = ms as f32 / 1000.;
        let turn = checks.turn(t, ended, t >= 150.);
        if turn.judges() {
            match checks.rule(&turn, t, ended, ms < off_until) {
                Ruling::Passed(looks) => {
                    views.extend(looks.into_iter().flatten().map(|due| due.floor() as i32));
                    pairs += usize::from(looks[0].is_some() && looks[1].is_some());
                    at_the_end += usize::from(t >= 150.);
                }
                Ruling::Waits => waits += 1,
                Ruling::Left => panic!("the run ended at {t} s"),
            }
        }
        let frame = frames.next_if(|(from, _)| ms >= *from).map_or(16, |f| f.1);
        ms += frame;
        if frame >= 100 {
            ended = Some(ms as f32 / 1000.);
        }
        if frame >= 150 {
            off_until = ms + 300;
        }
    }
    assert_eq!(views, (-8..150).collect::<Vec<_>>());
    assert_eq!((waits, pairs, at_the_end), (6, 1, 1));
}
