use cac_core::{GateFeed, ASSESS_EVERY_MS};

#[test]
fn the_clock_is_sampled_once_per_interval_and_unreadable_times_stay_unverified() {
    let mut feed = GateFeed::new();
    let mut now = 1000;
    assert!(feed.studio_sample(now, || Some([23, 59, 59])).clock_readable);
    for t in [now + 1, now + ASSESS_EVERY_MS - 1] {
        assert!(feed.studio_sample(t, || panic!("read twice")).clock_readable);
    }
    for clock in [None, Some([24, 0, 0]), Some([0, 60, 0]), Some([0, 0, 60])] {
        now += ASSESS_EVERY_MS;
        assert!(!feed.studio_sample(now, || clock).clock_readable);
    }
    assert!(feed.studio_sample(0, || Some([0; 3])).clock_readable);
}
