use super::*;

const ORIGINAL: Blend = Blend {
    previous: 91,
    next: 92,
    weight: 0.375,
};
const IDS: [u32; 4] = [2, 7, 11, 19];

fn catalogue() -> Catalogue {
    let mut manual = [None; WEATHERS.len()];
    for (slot, id) in manual.iter_mut().zip(IDS) {
        *slot = Some(id);
    }
    Catalogue {
        random: (0..IDS.len() as u32).collect(),
        manual,
    }
}

fn tick(control: &mut Control, seconds: i64) -> Blend {
    let mut out = ORIGINAL;
    control.replace(
        &Schedule { seed: 42 },
        Overrides::default(),
        seconds,
        &catalogue(),
        &mut out,
    );
    out
}

#[test]
fn schedule_output_matches_the_titles_three_word_buffer() {
    // +0x15814c8..d0 writes the weight at +8, next at +4, and previous at +0.
    assert_eq!(std::mem::size_of::<Blend>(), 12);
    assert_eq!(std::mem::offset_of!(Blend, previous), 0);
    assert_eq!(std::mem::offset_of!(Blend, next), 4);
    assert_eq!(std::mem::offset_of!(Blend, weight), 8);
}

#[test]
fn every_script_override_preserves_the_original_answer_in_all_weather_modes() {
    let mut idle = [0; 33];
    idle[..4].copy_from_slice(&(-1i32).to_le_bytes());
    idle[28..32].copy_from_slice(&(-1i32).to_le_bytes());
    let cases: &[(usize, &[u8])] = &[
        (0, &0i32.to_le_bytes()),     // forced weather, including its transition
        (28, &0i32.to_le_bytes()),    // persistent script weather
        (32, &[1]),                   // frozen weather
        (22, &[1]),                   // release still pending
        (24, &1234i32.to_le_bytes()), // release's hold
    ];
    for &(at, bytes) in cases {
        for mode in [
            WeatherMode::Default,
            WeatherMode::Random,
            WeatherMode::Fixed(1),
        ] {
            let mut control = Control::new();
            control.set_mode(mode);
            let before = tick(&mut control, 1200);
            let mut state = idle;
            state[at..at + bytes.len()].copy_from_slice(bytes);
            let mut output = ORIGINAL;
            control.replace(
                &Schedule { seed: 42 },
                Overrides::decode(state),
                1300,
                &catalogue(),
                &mut output,
            );
            assert_eq!(output, ORIGINAL, "script field at +{at:#x}");
            assert_eq!(
                tick(&mut control, 1400),
                before,
                "script release resumes user weather"
            );
        }
    }
}

#[test]
fn disabled_weather_follows_the_original_and_zero_interval_clamps_to_one_hour() {
    let mut control = Control::new();
    assert_eq!(tick(&mut control, 1200), ORIGINAL);
    control.set_mode(WeatherMode::Random);
    control.set_interval(0);
    for time in [600, 3600, 86400, -3600] {
        assert_eq!(
            tick(&mut control, time),
            Schedule { seed: 42 }.blend(time, 1, &IDS).unwrap()
        );
    }
    control.set_mode(WeatherMode::Default);
    assert_eq!(tick(&mut control, 7500), ORIGINAL);
}

#[test]
fn every_interval_blends_for_ten_minutes_and_keeps_targets_across_clock_jumps() {
    let schedule = Schedule { seed: 42 };
    for hours in 1..=24 {
        let sample = |time| schedule.blend(time, hours, &IDS).unwrap();
        // Includes midnight for all interval lengths, including lengths not dividing 24.
        for boundary in [0, i64::from(hours) * 3600, i64::from(hours) * 86400] {
            let before = sample(boundary - 1);
            let start = sample(boundary);
            let middle = sample(boundary + 300);
            let end = sample(boundary + 600);
            assert_eq!(before.weight, 1.0);
            assert_eq!(start.previous, before.next);
            assert_eq!(start.weight, 0.0);
            assert_eq!(middle.weight, 0.5);
            assert_eq!(end.weight, 1.0);
            assert_eq!((middle.previous, middle.next), (start.previous, start.next));
            assert_eq!((end.previous, end.next), (start.previous, start.next));
            assert_eq!(sample(boundary), start, "clock jumps do not reroll");
        }
    }
}

#[test]
fn manual_weather_holds_until_default_is_selected() {
    let mut control = Control::new();
    control.set_mode(WeatherMode::Fixed(2));
    let manual = tick(&mut control, 1200);
    assert_eq!(manual.next, 11);
    assert_eq!(tick(&mut control, 86400 * 40), manual);
    control.set_mode(WeatherMode::Default);
    assert_eq!(tick(&mut control, 86400 * 41), ORIGINAL);
}

#[test]
fn interval_and_selection_boundaries_do_not_divide_by_zero_or_index_outside_catalogue() {
    let schedule = Schedule { seed: 42 };
    assert_eq!(schedule.blend(0, 0, &IDS), schedule.blend(0, 1, &IDS));
    assert_eq!(schedule.blend(0, 1, &[]), None);
    let mut control = Control::new();
    control.set_interval(u32::MAX);
    control.set_mode(WeatherMode::Random);
    assert_eq!(
        tick(&mut control, 86400),
        schedule.blend(86400, 24, &IDS).unwrap()
    );
    control.set_mode(WeatherMode::Default);
    for index in [4, WEATHERS.len() - 1, WEATHERS.len(), usize::MAX] {
        control.set_mode(WeatherMode::Fixed(index));
        assert_eq!(tick(&mut control, 1200), ORIGINAL);
    }
}

#[test]
fn choices_reach_the_entire_catalogue_and_change_with_the_session_seed() {
    let first = Schedule { seed: 42 };
    let second = Schedule { seed: 123 };
    let picks: Vec<_> = (0..256)
        .map(|i| first.blend(i * 10800, 3, &IDS).unwrap().next)
        .collect();
    assert!(picks.iter().all(|id| IDS.contains(id)));
    assert!(IDS.iter().all(|id| picks.contains(id)));
    assert!((0..256).any(|i| second.blend(i * 10800, 3, &IDS).unwrap().next != picks[i as usize]));
}

#[test]
fn hail_uses_rain_with_precipitation_and_blends_as_a_distinct_random_choice() {
    let index = WEATHERS.iter().position(|&(_, name)| name == "hail").unwrap();
    let mut catalogue = catalogue();
    catalogue.manual[index] = Some(7);
    catalogue.random.push(index as u32);
    let mut control = Control::new();
    control.set_mode(WeatherMode::Fixed(index));
    let mut out = ORIGINAL;
    let strength = control.replace(&Schedule { seed: 42 }, Overrides::default(), 0, &catalogue, &mut out);
    assert_eq!(out, Blend { previous: 7, next: 7, weight: 1.0 });
    assert_eq!(strength, 1.0);
    for (previous, next, strength) in [(0, index, 0.25), (index, 0, 0.75), (index, index, 1.0)] {
        let selection = Blend { previous: previous as u32, next: next as u32, weight: 0.25 };
        assert_eq!(catalogue.resolve(selection).unwrap().1, strength);
    }
    let mut out = ORIGINAL;
    assert_eq!(control.replace(&Schedule { seed: 42 }, Overrides { forced: true, ..Overrides::default() }, 0, &catalogue, &mut out), 0.0);
    assert_eq!(out, ORIGINAL, "script override keeps its weather");
    control.set_mode(WeatherMode::Default);
    assert_eq!(control.replace(&Schedule { seed: 42 }, Overrides::default(), 0, &catalogue, &mut out), 0.0);
    control.set_mode(WeatherMode::Random);
    assert!((0..256).any(|interval| control.replace(&Schedule { seed: 42 }, Overrides::default(), interval * 10800 + 600, &catalogue, &mut out) == 1.0), "random mode reaches Hail");
}
