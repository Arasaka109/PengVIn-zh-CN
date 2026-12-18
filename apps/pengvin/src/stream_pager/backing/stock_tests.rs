use super::StockPlan;
use pengvin_shader::HostGfx;

#[test]
fn ready_pools_grow_independently_on_bursts_without_draining_live_blocks() {
    let mut plan = StockPlan::new(Some(HostGfx::Gfx10_1), true);

    for (name, available, target) in [
        ("empty at startup", [0, 0], [512, 64]),
        ("light demand", [257, 33], [512, 64]),
        ("half the blocks gone", [257, 32], [512, 128]),
        ("half the pages gone", [256, 96], [1024, 128]),
        ("above initial reserve", [980, 128], [1024, 128]),
        ("page burst", [15, 127], [2048, 128]),
        ("bounded after exhaustion", [0, 0], [2048, 128]),
        ("load surplus", [2048, 800], [2048, 128]),
    ] {
        assert_eq!(plan.refill_target(available), target, "{name}");
    }
}

#[test]
fn disabled_or_other_devices_always_refill_the_full_reserve() {
    for (generation, enabled) in [
        (Some(HostGfx::Gfx10_1), false),
        (Some(HostGfx::Gfx10_3), true),
        (Some(HostGfx::Gfx11), true),
        (Some(HostGfx::Gfx12), true),
        (None, true),
    ] {
        let mut plan = StockPlan::new(generation, enabled);
        for available in [[0, 0], [1500, 256], [0, 0]] {
            assert_eq!(plan.refill_target(available), [2048, 128], "{generation:?}");
        }
    }
}
