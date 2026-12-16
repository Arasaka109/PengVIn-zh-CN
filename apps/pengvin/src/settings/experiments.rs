use pengvin_core::config::Entry;
use pengvin_gpu::settings::KeptMb;
use serde::{Deserialize, Serialize};

use super::{Family, Settings};
use crate::run::driver::{AMD, Driver, Gpu};

pengvin_core::section! {
    pub struct Experiments / ExperimentsLayer for diagnostics {
        #[help = "Draws up to seven compatible shadows at once. Auto: on with an RDNA 4 card on patched RADV."]
        pub shadow_batch: Switch = Switch::Auto,
        #[help = "Backs the title's second GPU pool only where it is used, saving about 600 MiB. Auto: on with 17 GiB of video memory or less."]
        pub slot2_demand: Switch = Switch::Auto,
        #[help = "Caches up to this many MiB of released textures in VRAM to avoid reloading them. 0 disables the cache."]
        pub kept_mb: KeptMb = KeptMb::default(),
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Switch {
    #[default]
    Auto,
    On,
    Off,
}

pengvin_core::choices!(Switch {
    Switch::Auto => "Auto",
    Switch::On => "On",
    Switch::Off => "Off",
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub on: Option<bool>,
    pub why: String,
}

impl Decision {
    fn on(why: impl Into<String>) -> Self {
        Self { on: Some(true), why: why.into() }
    }

    fn off(why: impl Into<String>) -> Self {
        Self { on: Some(false), why: why.into() }
    }

    fn later(why: impl Into<String>) -> Self {
        Self { on: None, why: why.into() }
    }

    pub fn is_on(&self) -> bool {
        self.on == Some(true)
    }

    pub fn shown(&self) -> &'static str {
        match self.on {
            Some(true) => "on",
            Some(false) => "off",
            None => "auto",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decided {
    pub shadow_batch: Decision,
    pub slot2_demand: Decision,
}

pub struct Launch<'a> {
    pub settings: &'a Settings,
    pub driver: &'a Driver,
    pub gpus: &'a [Gpu],
}

impl Decided {
    pub fn at_launch(launch: &Launch<'_>) -> Self {
        Self::with(&launch.settings.experiments, Some(launch))
    }

    pub fn outside_a_run(asked: &Experiments) -> Self {
        Self::with(asked, None)
    }

    fn with(asked: &Experiments, launch: Option<&Launch<'_>>) -> Self {
        let decide = |switch: Switch, rule: fn(&Launch<'_>) -> Decision| match (switch, launch) {
            (Switch::On, _) => Decision::on("asked"),
            (Switch::Off, _) => Decision::off("asked"),
            (Switch::Auto, Some(launch)) => rule(launch),
            (Switch::Auto, None) => Decision::off("auto, outside a run"),
        };
        Self {
            shadow_batch: decide(asked.shadow_batch, shadow_batch),
            slot2_demand: decide(asked.slot2_demand, |_| Decision::later("decided as the title starts, from the card's video memory")),
        }
    }

    pub fn each(&self) -> Vec<(String, Decision)> {
        let Ok(serde_json::Value::Object(fields)) = serde_json::to_value(self) else {
            return Vec::new();
        };
        fields
            .into_iter()
            .filter_map(|(name, decision)| Some((format!("experiments.{name}"), serde_json::from_value(decision).ok()?)))
            .collect()
    }

    pub fn of(&self, key: &str) -> Option<Decision> {
        self.each().into_iter().find(|(name, _)| name == key).map(|(_, decision)| decision)
    }

    pub fn ran(&self, mut entries: Vec<Entry>) -> Vec<Entry> {
        let each = self.each();
        for entry in &mut entries {
            if let Some((_, decision)) = each.iter().find(|(key, decision)| *key == entry.key && decision.on.is_some()) {
                entry.value = Some(decision.shown().into());
            }
        }
        entries
    }
}

fn shadow_batch(launch: &Launch<'_>) -> Decision {
    let overridden = launch
        .settings
        .driver
        .env
        .keys()
        .any(|key| matches!(key.as_str(), "VK_DRIVER_FILES" | "VK_ICD_FILENAMES" | "VK_ADD_DRIVER_FILES"));
    if launch.driver.family != Family::Radv {
        Decision::off("needs patched RADV")
    } else if overridden {
        Decision::off("driver.env names another Vulkan driver")
    } else if !batches_shadows(launch.gpus) {
        Decision::off("no RDNA 4 card")
    } else {
        Decision::on("an RDNA 4 card on patched RADV")
    }
}

fn batches_shadows(gpus: &[Gpu]) -> bool {
    gpus.iter().any(|gpu| gpu.vendor == AMD && crate::run::driver::rdna4(gpu))
}

pub fn slot2_demand(decided: &Decision, local_mib: Option<u64>, integrated: bool, retail_hooks: bool) -> (bool, &str) {
    match decided.on {
        Some(on) => (on, decided.why.as_str()),
        None if !retail_hooks => (false, "auto: the build lacks slot 2 hooks"),
        None if integrated => (true, "auto: integrated GPU shares system memory"),
        None if local_mib.is_none_or(|mib| mib <= 17 * 1024) => (true, "auto: local VRAM size <= 17 GiB"),
        None => (false, "auto: local VRAM size > 17 GiB"),
    }
}

pub fn plain() -> Vec<(String, toml::Value)> {
    let mut entries = Vec::new();
    pengvin_core::config::Section::entries(&Experiments::default(), "experiments", &pengvin_core::config::Origins::default(), &mut entries);
    entries
        .into_iter()
        .filter_map(|entry| {
            let value = entry.value?;
            let off = value.clone().try_into::<Switch>().is_ok_and(|switch| switch == Switch::Auto);
            Some((entry.key, if off { "off".into() } else { value }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn card(vendor: u32, device: &str) -> Gpu {
        Gpu {
            sysfs: PathBuf::new(),
            vendor,
            device: device.to_owned(),
            revision: String::new(),
            boot: false,
            memory: 0,
        }
    }

    #[test]
    fn shadow_batching_starts_on_with_an_rdna4_card_whatever_sits_beside_it() {
        let rx_9070_xt = || card(AMD, "0x7550");
        let radeon_610m = || card(AMD, "0x13c0");
        let rx_7900_xtx = || card(AMD, "0x744c");
        let cases = [
            ("RDNA 4 alone", vec![rx_9070_xt()], true),
            ("RDNA 4 beside a Ryzen's integrated graphics", vec![radeon_610m(), rx_9070_xt()], true),
            ("integrated graphics alone", vec![radeon_610m()], false),
            ("RDNA 3 alone", vec![rx_7900_xtx()], false),
            ("no GPU found", vec![], false),
        ];
        for (case, gpus, want) in cases {
            assert_eq!(batches_shadows(&gpus), want, "{case}");
        }
    }

    #[test]
    fn slot2_demand_respects_budget_hooks_and_what_was_asked() {
        let asked = |on| Decision { on: Some(on), why: "asked".into() };
        let auto = Decision::later("");
        assert!(slot2_demand(&asked(true), Some(24 * 1024), false, false).0);
        assert!(!slot2_demand(&asked(false), Some(8 * 1024), false, true).0);
        assert!(!slot2_demand(&auto, Some(12 * 1024), false, false).0);
        assert!(slot2_demand(&auto, Some(12 * 1024), false, true).0);
        assert!(slot2_demand(&auto, Some(8188), false, true).0);
        assert!(slot2_demand(&auto, Some(16 * 1024 + 512), false, true).0);
        assert!(slot2_demand(&auto, Some(17 * 1024), false, true).0);
        assert!(!slot2_demand(&auto, Some(17 * 1024 + 1), false, true).0);
        assert!(!slot2_demand(&auto, Some(24 * 1024), false, true).0);
        assert!(slot2_demand(&auto, Some(24 * 1024), true, true).0);
        assert!(slot2_demand(&auto, None, false, true).0);
    }
}
