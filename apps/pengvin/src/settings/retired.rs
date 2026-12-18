use toml::Value;

use pengvin_loader::resolution::Fsr4Preset;

pub(crate) struct Retired {
    pub key: &'static str,
    pub now: Now,
}

pub(crate) enum Now {
    Always(Lit),
    Gone(&'static str),
    Moved(&'static str),
    Switch(&'static str),
    Computed { into: &'static [&'static str], from: fn(&Value, &Seen<'_>) -> Option<Vec<Assign>> },
}

pub(crate) enum Lit {
    Bool(bool),
    Float(f64),
    Str(&'static str),
}

impl Lit {
    fn holds(&self, value: &Value) -> bool {
        match (self, value) {
            (Self::Bool(want), Value::Boolean(have)) => want == have,
            (Self::Float(want), Value::Float(have)) => want == have,
            (Self::Float(want), Value::Integer(have)) => *want == *have as f64,
            (Self::Str(want), Value::String(have)) => want == have,
            _ => false,
        }
    }

    fn shown(&self) -> String {
        match self {
            Self::Bool(value) => value.to_string(),
            Self::Float(value) => value.to_string(),
            Self::Str(value) => format!("{value:?}"),
        }
    }
}

pub(crate) struct Assign {
    key: &'static str,
    value: Value,
    over: bool,
}

impl Assign {
    pub fn unless_set(key: &'static str, value: impl Into<Value>) -> Self {
        Self { key, value: value.into(), over: false }
    }

    pub fn over(key: &'static str, value: impl Into<Value>) -> Self {
        Self { key, value: value.into(), over: true }
    }
}

pub(crate) struct Seen<'a> {
    part: &'a dyn Part,
    top: Option<&'a toml::Table>,
}

impl Seen<'_> {
    pub fn get(&self, key: &str) -> Option<Value> {
        self.part.get(key)
    }

    pub fn above(&self, key: &str) -> Option<Value> {
        self.top.and_then(|top| Part::get(top, key))
    }

    pub fn in_profile(&self) -> bool {
        self.top.is_some()
    }
}

pub(crate) const RETIRED: &[Retired] = &[
    Retired { key: "graphics.directional_shadow_quality", now: Now::Computed { into: &["graphics.sun_shadow_quality"], from: sun_shadow_quality } },
    Retired { key: "display.fsr4", now: Now::Computed { into: &["display.upscaler", "display.upscaler_quality"], from: fsr4 } },
    Retired { key: "dev.anti_lag", now: Now::Computed { into: &["display.frame_start"], from: anti_lag } },
    Retired { key: "display.hdr_paper_white", now: Now::Gone("HDR passes through, so set paper white in the game") },
    Retired { key: "dev.shadow_batch", now: Now::Switch("experiments.shadow_batch") },
    Retired { key: "dev.lighting_first", now: Now::Switch("experiments.lighting_first") },
    Retired { key: "dev.slot2_demand", now: Now::Switch("experiments.slot2_demand") },
    Retired { key: "dev.shared_tables", now: Now::Always(Lit::Bool(false)) },
    Retired { key: "dev.linear_readback", now: Now::Switch("experiments.linear_readback") },
    Retired { key: "dev.recording_threads", now: Now::Moved("experiments.recording_threads") },
    Retired { key: "dev.recording_async_compute", now: Now::Moved("experiments.recording_async_compute") },
    Retired { key: "dev.kept_mb", now: Now::Moved("experiments.kept_mb") },
    Retired { key: "dev.fsr_sharpness", now: Now::Moved("display.fsr_sharpness") },
    Retired { key: "dev.nv05", now: Now::Always(Lit::Bool(true)) },
    Retired { key: "dev.pager_vram", now: Now::Always(Lit::Bool(true)) },
    Retired { key: "dev.targets_on_card", now: Now::Always(Lit::Str("auto")) },
    Retired { key: "dev.glass_scene", now: Now::Always(Lit::Bool(true)) },
    Retired { key: "graphics.rt_local_shadow_fix", now: Now::Always(Lit::Bool(true)) },
    Retired { key: "dev.dlss_frame_generation_camera", now: Now::Always(Lit::Bool(true)) },
    Retired { key: "dev.arena", now: Now::Always(Lit::Bool(false)) },
    Retired { key: "dev.mip_bias", now: Now::Always(Lit::Float(0.0)) },
    Retired { key: "dev.lod_scale", now: Now::Moved("graphics.lod_scale") },
    Retired { key: "dev.portable", now: Now::Computed { into: &["dev.portable"], from: portable } },
    Retired { key: "title.affinity", now: Now::Computed { into: &["title.affinity"], from: affinity } },
    Retired { key: "dev.rico.mouse_device", now: Now::Always(Lit::Bool(true)) },
    Retired { key: "dev.rico.vehicle_hold", now: Now::Always(Lit::Bool(true)) },
    Retired { key: "dev.rico.live_prompts", now: Now::Always(Lit::Bool(true)) },
    Retired { key: "dev.rico.icon_art", now: Now::Always(Lit::Bool(true)) },
    Retired { key: "dev.rico.key_prompts", now: Now::Always(Lit::Bool(true)) },
    Retired { key: "dev.rico.wheel_pointer", now: Now::Always(Lit::Bool(true)) },
    Retired { key: "dev.rico.wheel_offset", now: Now::Gone("the weapon wheel's pointer is no longer tuned") },
    Retired { key: "dev.rico.wheel_margin", now: Now::Gone("the weapon wheel's pointer is no longer tuned") },
    Retired { key: "dev.rico.wheel_speed", now: Now::Gone("the weapon wheel's pointer is no longer tuned") },
    Retired { key: "display.dlss", now: Now::Computed { into: &["display.upscaler"], from: dlss } },
    Retired { key: "display.xefg", now: Now::Computed { into: &["display.frame_generation"], from: provider_switch } },
    Retired { key: "display.apex_nr", now: Now::Computed { into: &["display.frame_generation"], from: provider_switch } },
    Retired { key: "display.dlss_frame_generation", now: Now::Computed { into: &["display.frame_generation"], from: provider_dlss } },
    Retired { key: "display.frame_generation", now: Now::Computed { into: &["display.frame_generation"], from: provider_switch } },
    Retired { key: "display.dlss_frame_generation_frames", now: Now::Moved("display.frame_generation_frames") },
    Retired { key: "display.interpolate_floating_ui", now: Now::Always(Lit::Bool(true)) },
    Retired { key: "run.rest", now: Now::Gone("shaders no longer compile after the title exits; run.precompile = \"all\" compiles them before launch") },
    Retired { key: "dev.asi", now: Now::Moved("title.mods") },
    Retired { key: "dev.mod_menu", now: Now::Gone("the cheat menu is now a native mod on the Mods page") },
    Retired { key: "title.mod_menu", now: Now::Gone("the cheat menu is now a native mod on the Mods page") },
    Retired { key: "title.mod_menu_dir", now: Now::Gone("the cheat menu is now a native mod on the Mods page") },
    Retired { key: "title.villain_wear", now: Now::Gone("Villain Wear is now a native mod on the Mods page") },
    Retired { key: "title.villain_wear_dir", now: Now::Gone("Villain Wear is now a native mod on the Mods page") },
    Retired { key: "display.detail_distance", now: Now::Computed { into: &["graphics.lod_scale"], from: detail_distance } },
    Retired { key: "display.grass_distance", now: Now::Computed { into: &["graphics.grass_lod"], from: grass_distance } },
    Retired { key: "graphics.preset", now: Now::Computed { into: &["graphics.preset"], from: console_preset } },
];

/// The "console" preset was the title's pick for `title.console`: Series S on a Series S, else Series X.
fn console_preset(value: &Value, seen: &Seen<'_>) -> Option<Vec<Assign>> {
    if value.as_str()? != "console" {
        return None;
    }
    let console = seen.get("title.console").or_else(|| seen.above("title.console"));
    let preset = if console.as_ref().and_then(Value::as_str) == Some("series-s") { "series_s" } else { "series_x" };
    Some(vec![Assign::over("graphics.preset", preset)])
}

fn detail_distance(value: &Value, seen: &Seen<'_>) -> Option<Vec<Assign>> {
    shared_distance(value, seen, "graphics.lod_scale", |values| values.lod_scale)
}

fn grass_distance(value: &Value, seen: &Seen<'_>) -> Option<Vec<Assign>> {
    shared_distance(value, seen, "graphics.grass_lod", |values| values.grass_lod)
}

/// A distance kept as a share of the title's own becomes the value it gave: the share of what `key` holds, set
/// here, above or by the preset. All of it leaves `key` as it is.
fn shared_distance(
    value: &Value,
    seen: &Seen<'_>,
    key: &'static str,
    preset: fn(&pengvin_loader::graphics_settings::Graphics) -> Option<f32>,
) -> Option<Vec<Assign>> {
    let share = match value.as_str()? {
        "full" => return Some(Vec::new()),
        "three_quarters" => 0.75,
        "half" => 0.5,
        "quarter" => 0.25,
        _ => return None,
    };
    let number = |value: Value| value.as_float().or_else(|| value.as_integer().map(|n| n as f64));
    let own = seen.get(key).or_else(|| seen.above(key)).and_then(number);
    let own = own.unwrap_or_else(|| f64::from(preset(&preset_values(seen)).unwrap_or(1.0)));
    Some(vec![Assign::over(key, (own * share * 1000.0).round() / 1000.0)])
}

/// Every graphics value the preset the part reads gives.
fn preset_values(seen: &Seen<'_>) -> pengvin_loader::graphics_settings::Graphics {
    use pengvin_loader::graphics_settings::{Graphics, Preset};
    let either = |key: &str| seen.get(key).or_else(|| seen.above(key));
    let series_s = either("title.console").is_some_and(|console| console.as_str() == Some("series-s"));
    let preset = either("graphics.preset").and_then(|value| value.try_into::<Preset>().ok());
    Graphics::preset_values(preset.unwrap_or(if series_s { Preset::SeriesS } else { Preset::SeriesX }))
}

fn sun_shadow_quality(value: &Value, _: &Seen<'_>) -> Option<Vec<Assign>> {
    let quality = match value.as_str()? {
        "high" => "medium",
        other => other,
    };
    Some(vec![Assign::unless_set("graphics.sun_shadow_quality", quality)])
}

fn fsr4(value: &Value, _: &Seen<'_>) -> Option<Vec<Assign>> {
    let preset = value.as_str()?;
    if preset == "off" {
        return Some(vec![Assign::unless_set("display.upscaler", "title")]);
    }
    value.clone().try_into::<Fsr4Preset>().ok()?;
    Some(vec![Assign::unless_set("display.upscaler", "fsr4"), Assign::unless_set("display.upscaler_quality", preset)])
}

fn anti_lag(value: &Value, seen: &Seen<'_>) -> Option<Vec<Assign>> {
    let above = seen.above("display.frame_start");
    let start = match (value.as_bool()?, above.as_ref().and_then(Value::as_str)) {
        (true, _) => Some("anti_lag"),
        (false, None | Some("anti_lag")) => Some("present_timed"),
        (false, Some(_)) => None,
    };
    Some(start.map(|start| Assign::unless_set("display.frame_start", start)).into_iter().collect())
}

fn portable(value: &Value, _: &Seen<'_>) -> Option<Vec<Assign>> {
    (value.as_str()? == "structures").then(|| vec![Assign::unless_set("dev.portable", "descriptors")])
}

fn affinity(value: &Value, _: &Seen<'_>) -> Option<Vec<Assign>> {
    matches!(value.as_str()?, "ccd" | "title").then(|| vec![Assign::unless_set("title.affinity", "split")])
}

fn dlss(value: &Value, seen: &Seen<'_>) -> Option<Vec<Assign>> {
    let asked = match value.as_str()? {
        "off" => false,
        "m" => true,
        _ => return None,
    };
    let over_fsr4 = match (seen.get("display.upscaler"), seen.get("display.fsr4")) {
        (Some(upscaler), _) => upscaler.as_str() == Some("fsr4"),
        (None, Some(preset)) => preset.as_str().is_some_and(|preset| preset != "off"),
        (None, None) if seen.in_profile() => seen.above("display.upscaler").is_some_and(|upscaler| upscaler.as_str() == Some("fsr4")),
        (None, None) => true,
    };
    Some(if asked && over_fsr4 { vec![Assign::over("display.upscaler", "dlss")] } else { Vec::new() })
}

fn provider_switch(value: &Value, seen: &Seen<'_>) -> Option<Vec<Assign>> {
    value.as_bool()?;
    Some(provider(seen))
}

fn provider_dlss(value: &Value, seen: &Seen<'_>) -> Option<Vec<Assign>> {
    matches!(value.as_str()?, "off" | "lite" | "full").then(|| provider(seen))
}

fn provider(seen: &Seen<'_>) -> Vec<Assign> {
    let switch = |key: &str| seen.get(key).and_then(|value| value.as_bool());
    let dlss = seen.get("display.dlss_frame_generation");
    let dlss = dlss.as_ref().and_then(Value::as_str);
    let asked = [
        (switch("display.xefg"), &["xefg"][..], "xefg"),
        (switch("display.apex_nr"), &["apex_nr"], "apex_nr"),
        (dlss.map(|mode| mode == "full"), &["lite", "full"], "full"),
        (dlss.map(|mode| mode == "lite"), &["lite", "full"], "lite"),
        (switch("display.frame_generation"), &["fsr"], "fsr"),
    ];
    if let Some((.., provider)) = asked.iter().find(|(on, ..)| *on == Some(true)) {
        return vec![Assign::unless_set("display.frame_generation", *provider)];
    }
    let below = seen.above("display.frame_generation");
    let turned_off = below
        .as_ref()
        .and_then(Value::as_str)
        .is_some_and(|below| asked.iter().any(|(on, stops, _)| on.is_some() && stops.contains(&below)));
    if turned_off || !seen.in_profile() {
        vec![Assign::unless_set("display.frame_generation", "off")]
    } else {
        Vec::new()
    }
}

impl Retired {
    fn assigns(&self, value: &Value, seen: &Seen<'_>) -> Option<Vec<Assign>> {
        match &self.now {
            Now::Always(_) | Now::Gone(_) => Some(Vec::new()),
            Now::Moved(key) => Some(vec![Assign::unless_set(key, value.clone())]),
            Now::Switch(key) => Some(vec![Assign::unless_set(key, if value.as_bool()? { "on" } else { "off" })]),
            Now::Computed { from, .. } => from(value, seen),
        }
    }

    pub fn sets(&'static self) -> &'static [&'static str] {
        match &self.now {
            Now::Always(_) | Now::Gone(_) => &[],
            Now::Moved(key) | Now::Switch(key) => std::slice::from_ref(key),
            Now::Computed { into, .. } => into,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Folded {
    pub any: bool,
    pub set: Vec<(&'static str, Value)>,
    pub differs: Vec<(&'static str, Value)>,
    pub dropped: Vec<String>,
}

impl Folded {
    fn add(&mut self, other: Self) {
        self.any |= other.any;
        self.set.extend(other.set);
        self.differs.extend(other.differs);
        self.dropped.extend(other.dropped);
    }

    pub fn warn(&self) {
        for why in &self.dropped {
            tracing::warn!("{why}");
        }
    }
}

pub(crate) trait Part {
    fn get(&self, key: &str) -> Option<Value>;
    fn remove(&mut self, key: &str);
    fn set(&mut self, key: &str, value: Value);
}

fn split(key: &str) -> (&str, Vec<&str>) {
    let mut tables: Vec<&str> = key.split('.').collect();
    let leaf = tables.pop().unwrap_or_default();
    (leaf, tables)
}

impl Part for toml::Table {
    fn get(&self, key: &str) -> Option<Value> {
        let (leaf, tables) = split(key);
        let mut table = self;
        for name in tables {
            table = table.get(name)?.as_table()?;
        }
        table.get(leaf).cloned()
    }

    fn remove(&mut self, key: &str) {
        let (leaf, tables) = split(key);
        let mut table = self;
        for name in tables {
            match table.get_mut(name).and_then(Value::as_table_mut) {
                Some(inner) => table = inner,
                None => return,
            }
        }
        table.remove(leaf);
    }

    fn set(&mut self, key: &str, value: Value) {
        let (leaf, tables) = split(key);
        let mut table = self;
        for name in tables {
            let Some(inner) = table.entry(name).or_insert_with(|| toml::Table::new().into()).as_table_mut() else {
                return;
            };
            table = inner;
        }
        table.insert(leaf.to_owned(), value);
    }
}

pub(crate) struct Edited<'a>(pub &'a mut dyn toml_edit::TableLike);

impl Part for Edited<'_> {
    fn get(&self, key: &str) -> Option<Value> {
        let (leaf, tables) = split(key);
        let mut table: &dyn toml_edit::TableLike = &*self.0;
        for name in tables {
            table = table.get(name)?.as_table_like()?;
        }
        plain(table.get(leaf)?.as_value()?)
    }

    fn remove(&mut self, key: &str) {
        let (leaf, tables) = split(key);
        if let Ok(Some(table)) = super::table_at(&mut *self.0, &tables, false) {
            table.remove(leaf);
        }
    }

    fn set(&mut self, key: &str, value: Value) {
        let (leaf, tables) = split(key);
        if let Ok(Some(table)) = super::table_at(&mut *self.0, &tables, true) {
            table.insert(leaf, toml_edit::value(super::edit_value(&value)));
        }
    }
}

fn plain(value: &toml_edit::Value) -> Option<Value> {
    let mut bare = value.clone();
    bare.decor_mut().clear();
    toml::from_str::<toml::Table>(&format!("value = {bare}")).ok()?.remove("value")
}

pub(crate) fn fold(part: &mut dyn Part, top: Option<&toml::Table>) -> Folded {
    let seen = Seen { part: &*part, top };
    let found: Vec<_> = RETIRED
        .iter()
        .filter_map(|retired| {
            let value = part.get(retired.key)?;
            let assigns = retired.assigns(&value, &seen)?;
            Some((retired, value, assigns))
        })
        .collect();
    let mut folded = Folded { any: !found.is_empty(), ..Folded::default() };
    for (retired, ..) in &found {
        part.remove(retired.key);
    }
    for (retired, value, assigns) in found {
        match &retired.now {
            Now::Always(runs) if !runs.holds(&value) => {
                folded.dropped.push(format!("{} = {value} no longer applies: it is always {}", retired.key, runs.shown()));
                folded.differs.push((retired.key, value));
            }
            Now::Gone(why) => folded.dropped.push(format!("{} no longer applies: {why}", retired.key)),
            _ => {}
        }
        for assign in assigns {
            if assign.over || part.get(assign.key).is_none() {
                part.set(assign.key, assign.value.clone());
                folded.set.push((assign.key, assign.value));
            }
        }
    }
    folded
}

pub(crate) fn fold_config(table: &mut toml::Table) -> Folded {
    let mut folded = fold(table, None);
    let mut top = table.clone();
    top.remove("profile");
    if let Some(Value::Table(profiles)) = table.get_mut("profile") {
        for (_, part) in profiles.iter_mut() {
            if let Value::Table(part) = part {
                folded.add(fold(part, Some(&top)));
            }
        }
    }
    folded
}

pub(crate) fn fold_document(document: &mut toml_edit::DocumentMut) -> Folded {
    let mut folded = fold(&mut Edited(document.as_table_mut()), None);
    let mut top: toml::Table = toml::from_str(&document.to_string()).unwrap_or_default();
    top.remove("profile");
    if let Some(profiles) = document.get_mut("profile").and_then(toml_edit::Item::as_table_like_mut) {
        for (_, part) in profiles.iter_mut() {
            if let Some(part) = part.as_table_like_mut() {
                folded.add(fold(&mut Edited(part), Some(&top)));
            }
        }
    }
    folded
}

pub(crate) fn current(keys: impl IntoIterator<Item = (String, Value)>) -> (toml::Table, Vec<(&'static str, Value)>) {
    let mut part = toml::Table::new();
    for (key, value) in keys {
        part.set(&key, value);
    }
    let differs = fold(&mut part, None).differs;
    (part, differs)
}

pub(crate) fn source(key: &str) -> Option<&'static Retired> {
    RETIRED.iter().find(|retired| retired.sets().contains(&key))
}
