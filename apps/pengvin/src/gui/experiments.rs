mod navigation;

use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant, UNIX_EPOCH},
};

use pengvin_experiments::{
    session::{
        Command, Event, FrameProgress, Handle, Listing, Mode, Progress, Stage, Tasks, TimeLimit,
    },
    studio::{Action, Change, Subscription},
};
use pengvin_gui::slint::{ComponentHandle, Model, ModelRc, SharedString, TimerMode};
use pengvin_gui::{
    ActivityRow, AdminExperiment, AdminRun, Dashboard, Destination, ExperimentGraph,
    ExperimentMetric, ExperimentViews, FrameBand, FrameStatus, IndexRow, Lab, RunFact, RunOffer,
    RunResult, RunStatus, RunSteps, StudioMachine,
};
use pengvin_link::Access;
use serde_json::Value;

use super::{
    App, post,
    view::{model, s},
};

#[derive(Default)]
pub(super) struct Studio {
    subscription: Option<Subscription>,
    queue: std::collections::HashMap<i64, Value>,
    runs: std::collections::HashMap<i64, Vec<AdminRun>>,
    recent: std::collections::HashMap<String, Vec<AdminRun>>,
    entries: std::collections::HashMap<i64, AdminExperiment>,
    machines: Value,
}
pub(super) struct Session {
    token: Arc<()>,
    handle: Handle,
    /// The graphics cards its runs take turns on.
    cards: Vec<(u32, u32)>,
}
impl std::ops::Deref for Session {
    type Target = Handle;
    fn deref(&self) -> &Handle {
        &self.handle
    }
}
impl Session {
    fn start(
        config: Option<std::path::PathBuf>,
        profile: Option<String>,
        cards: Vec<(u32, u32)>,
    ) -> Result<Arc<Self>, String> {
        let token = Arc::new(());
        let owner = token.clone();
        let handle = Handle::start(
            crate::benchmark::cli::services(config, cards.clone()),
            profile,
            move |event| {
                let owner = owner.clone();
                post(move |app| {
                    let current = app
                        .experiments
                        .borrow()
                        .as_ref()
                        .is_some_and(|session| Arc::ptr_eq(&owner, &session.token));
                    if current {
                        app.experiment_event(event);
                    }
                });
            },
        )
        .map_err(|e| e.to_string())?;
        Ok(Arc::new(Self { token, handle, cards }))
    }
}
fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}
fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}
fn date(value: &Value, time_only: bool) -> String {
    value
        .as_u64()
        .and_then(|n| chrono_lite(UNIX_EPOCH + Duration::from_secs(n), time_only))
        .unwrap_or_default()
}
fn chrono_lite(at: std::time::SystemTime, time_only: bool) -> Option<String> {
    let seconds = libc::time_t::try_from(at.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()?;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();
    unsafe {
        if libc::localtime_r(&seconds, tm.as_mut_ptr()).is_null() {
            return None;
        }
        let tm = tm.assume_init();
        Some(if time_only {
            format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
        } else {
            format!(
                "{:04}-{:02}-{:02}",
                tm.tm_year + 1900,
                tm.tm_mon + 1,
                tm.tm_mday
            )
        })
    }
}
fn dimensions(value: &Value) -> Option<String> {
    let (w, h) = (value.get(0)?.as_u64()?, value.get(1)?.as_u64()?);
    (w > 0 && h > 0).then(|| format!("{w} × {h}"))
}
fn label(v: &Value) -> String {
    text(v).replace('_', " ")
}
pub(super) fn fact(label: &str, value: impl AsRef<str>) -> RunFact {
    RunFact {
        label: s(label),
        value: s(value),
    }
}
fn searchable(key: &str, title: &str, detail: &str, facts: &[RunFact]) -> SharedString {
    let mut search = format!("#{key} {title} {detail}");
    for f in facts {
        search.push_str(&format!(" {} {}", f.label, f.value));
    }
    s(search.to_lowercase())
}
fn filtered<T: Clone + 'static>(
    items: ModelRc<T>,
    query: SharedString,
    search: impl Fn(&T) -> &SharedString,
) -> ModelRc<T> {
    let query = query.to_lowercase();
    model(
        items
            .iter()
            .filter(|item| matches_search(search(item), &query))
            .collect(),
    )
}
fn category(v: &Value) -> &'static str {
    let settings = if v["settings"].is_object() {
        &v["settings"]
    } else {
        v
    };
    match settings["scenario"].as_str() {
        Some("device") => "Device initialization",
        Some("shader_replay") if list(&settings["collect"]).any(|c| c == "gpu") => {
            "Compute dispatch"
        }
        Some("shader_replay") => "Compute compilation",
        Some("compilation") => "Shader compilation",
        Some("startup") => "First launch",
        Some("visual") => "Scene comparison",
        Some("stability") => "Stability",
        _ => "Performance",
    }
}
fn name(v: &impl clap::ValueEnum) -> String {
    let mut name = v.to_possible_value().unwrap().get_name().replace('-', " ");
    if name == "citysweep" {
        return "City sweep".into();
    }
    name[..1].make_ascii_uppercase();
    name
}
fn collectors(settings: &Value) -> String {
    list(&settings["collect"])
        .map(|v| match text(v) {
            "cpu" | "gpu" => text(v).to_uppercase(),
            "frames" => "Frame times".into(),
            "memory" => "RAM and VRAM usage".into(),
            "visual" => "Scene screenshots".into(),
            "allocations" => "Memory use by category".into(),
            _ => capitalized(v),
        })
        .collect::<Vec<_>>()
        .join("\n")
}
fn purpose(settings: &Value, variants: usize, passes: usize) -> &'static str {
    let collects = |key: &str| list(&settings["collect"]).any(|c| c == key);
    match text(&settings["scenario"]) {
        "device" => "Vulkan startup time",
        "compilation" if settings["cache"] == "incremental" => "Shader cache update time",
        "compilation" => "Shader preparation time",
        "shader_replay" if collects("gpu") => "Compute shader GPU time",
        "shader_replay" => "Compute pipeline compilation time",
        "startup" => "Time to first launch",
        "visual" => "Scene image comparison",
        "stability" => "Route completion and crashes",
        _ if list(&settings["metrics"]).any(|m| m["name"] == "fg.low") => "Frame generation with and without a frame cap",
        _ if list(&settings["metrics"]).any(|m| m["name"] == "gpu.draw_ms") => "GPU time per draw",
        _ if collects("frames") && variants > 1 => "Frame rates across setups",
        _ if collects("frames") && passes > 1 => "Frame rate variation between passes",
        _ if collects("frames") => "Frame times and frame rates",
        _ if collects("memory") => "Peak RAM and VRAM usage",
        _ => "Route performance",
    }
}
fn matches_search(haystack: &str, query: &str) -> bool {
    query.split_whitespace().all(|word| {
        if word.starts_with('#') && word.len() > 1 {
            haystack.split_whitespace().any(|v| v == word)
        } else {
            haystack.contains(word)
        }
    })
}
fn quantity(n: i32, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}
fn index(
    experiments: ModelRc<AdminExperiment>,
    machines: ModelRc<StudioMachine>,
    section: i32,
    query: SharedString,
    filter: i32,
) -> ModelRc<IndexRow> {
    let query = query.to_lowercase();
    if section == 2 {
        return model(
            machines
                .iter()
                .filter(|m| {
                    matches_search(&m.search, &query)
                        && match filter {
                            1 => m.activity.online,
                            2 => m.activity.online && m.activity.running,
                            3 => m.activity.online && m.activity.experiment.is_empty(),
                            4 => !m.activity.online,
                            _ => true,
                        }
                })
                .map(|m| IndexRow {
                    destination: Destination {
                        machine: true,
                        key: m.key,
                        title: m.title,
                    },
                    active: m.activity.online,
                    state: m.state,
                    note: m.cpu,
                    ..Default::default()
                })
                .collect(),
        );
    }
    let results = section == 1;
    let mut rows = experiments
        .iter()
        .filter(|e| {
            matches_search(&e.search, &query)
                && if results {
                    (e.runs.row_count() > 0 || e.earlier.row_count() > 0)
                        && match filter {
                            1 => e.runs.iter().chain(e.earlier.iter()).any(|r| !r.failed),
                            2 => e.failed > 0,
                            3 => e.open,
                            _ => true,
                        }
                } else {
                    match filter {
                        1 => e.open,
                        2 => e.running > 0,
                        3 => e.state == "Waiting",
                        4 => e.state == "Completed",
                        5 => e.state == "Closed",
                        6 => e.state == "Unsigned",
                        7 => e.state == "Expired",
                        _ => true,
                    }
                }
        })
        .collect::<Vec<_>>();
    if results {
        rows.sort_by_cached_key(|e| {
            let current = e.runs.row_data(0).map(|r| r.at);
            let earlier = e.earlier.row_data(0).map(|r| r.at);
            std::cmp::Reverse(current.max(earlier))
        });
    }
    model(
        rows.into_iter()
            .map(|e| {
                let spots = e.target - e.done - e.running - e.reserved;
                let state = if results {
                    let completed = e.runs.iter().filter(|r| r.counted).count();
                    if completed > 0 {
                        s(format!("{completed} completed"))
                    } else if e.runs.iter().any(|r| !r.failed) {
                        s("Outside sample")
                    } else if e.earlier.iter().any(|r| r.counted) {
                        s(format!("{} completed earlier", e.earlier.iter().filter(|r| r.counted).count()))
                    } else if e.failed == 0 {
                        s("Earlier runs")
                    } else {
                        s("")
                    }
                } else if e.running > 0 {
                    s(format!("{} running", e.running))
                } else {
                    e.state
                };
                let note = if results {
                    e.runs.row_data(0).map(|r| r.at).unwrap_or_default()
                } else if e.done > 0 {
                    s(quantity(e.done, "result"))
                } else if e.open && spots > 0 {
                    s(quantity(spots, "open spot"))
                } else {
                    s("")
                };
                IndexRow {
                    destination: Destination {
                        machine: false,
                        key: e.key,
                        title: e.title,
                    },
                    active: !results && e.running > 0,
                    priority: !results && e.open && e.priority == "High",
                    failures: if results && e.failed > 0 {
                        s(format!("{} failed", e.failed))
                    } else {
                        s("")
                    },
                    state,
                    note,
                }
            })
            .collect(),
    )
}
fn offer(
    row: &Listing,
    gpu: &str,
    profile: &str,
    display: Option<&crate::settings::Display>,
) -> RunOffer {
    let experiment = &row.offer.experiment;
    let n = experiment.plan.order.len();
    let variants = experiment.plan.variants.len();
    let bytes = row.offer.bytes;
    let settings = &experiment.settings;
    let mut facts = Vec::new();
    let configs: Vec<_> = (0..variants)
        .map(|i| serde_json::to_value(experiment.config(i)).unwrap_or_default())
        .collect();
    let builds = experiment
        .plan
        .build_indices()
        .into_iter()
        .map(Value::from)
        .collect::<Vec<_>>();
    let configs = setups(
        &configs,
        &builds,
        settings.launches_title(),
        &serde_json::json!(experiment.plan.names()),
    );
    if settings.launches_title() {
        facts.push(fact("Route", name(&settings.scenario)));
    }
    facts.extend(plan_order(&configs.names, &experiment.plan.order));
    facts.extend(configs.facts);
    if settings.launches_title()
        && let Some(display) = display
    {
        use pengvin_loader::frame_rate::{Interval, title_rate};
        let limit = match display.frame_interval {
            Interval::Title => "Title default".into(),
            Interval::Ms(0.) => "Uncapped".into(),
            Interval::Ms(ms) => format!("{} FPS", title_rate(ms)),
        };
        let inherits = |key: &str| {
            experiment
                .plan
                .variants
                .iter()
                .all(|v| !v.config.defaults && !v.config.set.contains_key(key))
        };
        if inherits("display.frame_interval") {
            facts.push(fact("Frame limit", limit));
        }
        if inherits("display.vsync") {
            facts.push(fact("VSync", if display.vsync { "On" } else { "Off" }));
        }
    }
    if !settings.probe() {
        let cache = if row.preparing {
            "Prepared before timing".into()
        } else {
            name(&settings.cache)
        };
        facts.push(fact("Shader cache", cache));
    }
    if row.completed > 0 {
        facts.push(fact("Passes saved", format!("{} of {n}", row.completed)));
    }
    if settings.timed() {
        if serde_json::json!(settings.scenario) == "shader_replay" {
            facts.push(fact("Route segment", "Downtown"));
        }
        if let Some(plan) = &settings.dispatch {
            facts.push(fact("Samples per shader", plan.samples.to_string()));
            if plan.stride > 1 {
                facts.push(fact(
                    "Sample interval",
                    format!("{} dispatches", plan.stride),
                ));
            }
        }
        facts.push(fact(
            "Compute shaders",
            settings
                .shaders
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", "),
        ));
    }
    facts.push(fact("Profile", profile));
    if bytes > 0 {
        facts.push(fact("Download", disk_size(bytes as u64)));
    }
    let key = row.offer.id.to_string();
    let plan = plan_label(
        variants,
        n,
        match (
            settings.launches_title(),
            settings.probe(),
            settings.shaders.is_empty(),
        ) {
            (true, _, _) => "Performance run",
            (_, true, true) => "Device check",
            _ => "Shader compilation",
        },
    );
    let data = serde_json::to_value(settings).unwrap_or_default();
    let purpose = purpose(&data, variants, n);
    if !settings.collect.is_empty() {
        facts.push(fact("Shares", collectors(&data)));
    }
    if let Some(plan) = &settings.radv {
        let count = plan
            .patches
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len();
        facts.push(fact(
            "RADV",
            if count == 1 {
                "One experimental driver".to_owned()
            } else {
                format!("{count} experimental drivers")
            },
        ));
    }
    for (index, point) in settings.points.iter().enumerate() {
        let label = point
            .name
            .clone()
            .unwrap_or_else(|| format!("Stop {}", index + 1));
        facts.push(fact(
            &label,
            reading_value(point.wait_ms as f64 / 1000., "s"),
        ));
    }
    for (index, shot) in settings.shots.iter().enumerate() {
        let label = shot
            .name
            .clone()
            .unwrap_or_else(|| format!("Capture {}", index + 1));
        facts.push(fact(
            &label,
            shot.crop.map_or_else(
                || "Full frame".into(),
                |[x, y, w, h]| format!("{w} × {h} at {x}, {y}"),
            ),
        ));
    }
    if !settings.metrics.is_empty() {
        facts.push(fact(
            "Additional metrics",
            settings
                .metrics
                .iter()
                .map(|m| extra_label(&m.name))
                .collect::<Vec<_>>()
                .join("\n"),
        ));
    }
    RunOffer {
        launches_title: settings.launches_title(),
        search: searchable(
            &key,
            &experiment.title,
            &format!("{plan} {purpose} {gpu}"),
            &facts,
        ),
        key: s(key),
        title: s(&experiment.title),
        purpose: s(purpose),
        gpu: s(gpu),
        blocked: s(row.blocked.as_deref().unwrap_or_default()),
        estimate: s(estimate(row.seconds)),
        facts: model(facts),
    }
}
fn estimate(seconds: u64) -> String {
    let minutes = seconds.div_ceil(60);
    match (minutes / 60, minutes % 60) {
        (0, _) if seconds < 60 => "<1 min".into(),
        (0, m) => format!("~{m} min"),
        (h, 0) => format!("~{h} h"),
        (h, m) => format!("~{h} h {m} min"),
    }
}
fn memory(bytes: &Value) -> String {
    bytes.as_u64().filter(|n| *n > 0).map_or_else(
        || "–".into(),
        |n| format!("{:.2} GiB", n as f64 / 1073741824.0),
    )
}
fn disk_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1 << 20 {
        format!("{:.1} KiB", bytes as f64 / 1024.)
    } else if bytes < 1 << 30 {
        format!("{:.1} MiB", bytes as f64 / 1048576.)
    } else {
        format!("{:.1} GiB", bytes as f64 / 1073741824.)
    }
}
fn capitalized(v: &Value) -> String {
    let mut word = label(v);
    if let Some(first) = word.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    word
}

fn control_label(key: &str) -> String {
    static CATALOG: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    let controls = CATALOG.get_or_init(crate::settings::measurement::catalog);
    match key {
        "experiments.kept_mb" => "Texture cache (MiB)".into(),
        "display.frame_interval" => "Frame interval (ms)".into(),
        _ => controls
            .get(key)
            .and_then(|c| c["title"].as_str())
            .unwrap_or(key)
            .to_string(),
    }
}

struct Setups {
    names: Vec<String>,
    facts: Vec<RunFact>,
}

fn setups(configs: &[Value], builds: &[Value], launches: bool, labels: &Value) -> Setups {
    let count = configs.len();
    let mut facts = Vec::new();
    let mut differences = Vec::new();
    for (key, title) in [
        ("build", "Source"),
        ("resolution", "Output"),
        ("preset", "Preset"),
        ("precompile", "Precompile"),
        ("defaults", "Default settings"),
        ("upscaler", "Upscaler"),
        ("quality", "Quality"),
        ("rt", "Ray tracing"),
        ("fg", "Frame generation"),
    ] {
        if key == "fg" && !launches
            || key == "build" && builds.windows(2).all(|p| p[0] == p[1])
            || key != "build"
                && configs.iter().all(|v| v[key].is_null())
                && !(key == "fg" && launches)
        {
            continue;
        }
        let values: Vec<_> = configs
            .iter()
            .enumerate()
            .map(|(i, config)| match (key, &config[key]) {
                ("build", _) => format!(
                    "Build {}",
                    builds.get(i).and_then(Value::as_u64).unwrap_or(i as u64) + 1
                ),
                ("fg", Value::Null) => "Off".into(),
                (_, Value::Null) => "Profile default".into(),
                (_, Value::Array(_)) => dimensions(&config[key]).unwrap_or_default(),
                (_, Value::Bool(true)) => "On".into(),
                (_, Value::Bool(false)) => "Off".into(),
                ("upscaler", v) if matches!(text(v), "fsr" | "xess" | "dlss" | "taa") => {
                    text(v).to_ascii_uppercase()
                }
                (_, v) => capitalized(v),
            })
            .collect();
        if values.windows(2).any(|pair| pair[0] != pair[1]) {
            differences.push((title.to_string(), values));
        } else if let Some(v) = values.first() {
            facts.push(fact(title, v));
        }
    }
    for section in ["set", "parameters"] {
        let keys = configs
            .iter()
            .filter_map(|v| v[section].as_object())
            .flat_map(|m| m.keys())
            .collect::<std::collections::BTreeSet<_>>();
        for key in keys {
            let title = if section == "set" {
                control_label(key)
            } else {
                key.clone()
            };
            let values = configs
                .iter()
                .map(|v| match &v[section][key] {
                    Value::String(t) => t.clone(),
                    Value::Null if section == "parameters" => "Not set".into(),
                    Value::Null if v["defaults"] == true => "Default".into(),
                    Value::Null => "Profile default".into(),
                    other => other.to_string(),
                })
                .collect::<Vec<_>>();
            if values.windows(2).any(|p| p[0] != p[1]) {
                differences.push((title, values));
            } else if let Some(v) = values.first() {
                facts.push(fact(&title, v));
            }
        }
    }
    let named = list(labels).any(Value::is_string);
    let names = if count <= 1 && !named {
        vec![String::new(); count]
    } else if !named
        && let [(title, values)] = differences.as_slice()
        && values
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
            == count
    {
        facts.insert(0, fact(title, values.join("\n")));
        values
            .iter()
            .map(|v| match title.as_str() {
                "Source" if count == 2 => if v == &values[0] {
                    "Reference".into()
                } else {
                    "Experiment".into()
                },
                "Ray tracing" => format!("RT {}", v.to_lowercase()),
                "Frame generation" => format!("FG {}", v.to_lowercase()),
                _ => v.clone(),
            })
            .collect()
    } else {
        let names: Vec<_> = (0..count)
            .map(|i| {
                labels
                    .get(i)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Setup {}", i + 1))
            })
            .collect();
        if let [(title, values)] = differences.as_slice()
            && values == &names
        {
            facts.insert(0, fact(title, values.join("\n")));
        } else if !differences.is_empty() {
            for (i, name) in names.iter().enumerate() {
                let changes = differences
                    .iter()
                    .map(|(title, values)| format!("{title}: {}", values[i]))
                    .collect::<Vec<_>>();
                facts.push(fact(name, changes.join("\n")));
            }
        }
        names
    };
    Setups { names, facts }
}

fn plan_order(names: &[String], order: &[usize]) -> Option<RunFact> {
    if names.len() <= 1 {
        return (order.len() > 1).then(|| fact("Passes", order.len().to_string()));
    }
    if order.iter().copied().eq(0..names.len()) {
        return None;
    }
    let values = order
        .iter()
        .enumerate()
        .filter_map(|(n, i)| names.get(*i).map(|name| format!("{}. {name}", n + 1)))
        .collect::<Vec<_>>();
    Some(fact("Pass order", values.join("\n")))
}
fn setup(names: &[String], i: usize) -> String {
    names
        .get(i)
        .filter(|name| !name.is_empty())
        .map_or_else(String::new, |name| format!("{name} "))
}
fn pass_label(names: &[String], pass: &Value, index: usize, count: usize) -> String {
    let name = setup(names, number(pass, "variant") as usize);
    if count <= 1 {
        String::new()
    } else if names.len() == count {
        name.trim().into()
    } else {
        format!("{name}Pass {}", index + 1)
    }
}
fn timestamp(row: &Value) -> String {
    format!("{}  {}", date(&row["at"], false), date(&row["at"], true))
}
fn measured(row: &Value) -> String {
    let ms = row["measured_ms"].as_u64().unwrap_or_else(|| {
        list(&row["passes"])
            .filter_map(|v| v["measured_ms"].as_u64())
            .sum()
    });
    let seconds = if ms > 0 {
        ms as f64 / 1000.
    } else {
        let mut times = list(&row["metrics"])
            .flat_map(|m| list(&m["preparation_values"]))
            .filter_map(Value::as_f64);
        let Some(first) = times.next() else {
            return String::new();
        };
        let Some(second) = times.next() else {
            return String::new();
        };
        first + second + times.sum::<f64>()
    };
    if seconds >= 60. {
        elapsed(seconds.round() as u64)
    } else if seconds >= 1. {
        format!("{seconds:.1} s")
    } else if seconds > 0. {
        format!("{:.0} ms", seconds * 1000.)
    } else {
        String::new()
    }
}
fn reading(row: &Value) -> String {
    let metrics = &row["metrics"];
    let (key, unit) = match category(row) {
        "Device initialization" => ("device_ms", "ms"),
        "Compute dispatch" => ("dispatch_us", "µs"),
        "First launch" => ("startup", "s"),
        "Compute compilation" | "Shader compilation" => ("preparation", "s"),
        _ if list(metrics).any(|m| m["median_ms"].is_number()) => ("median_ms", "ms"),
        _ => ("dispatch_us", "µs"),
    };
    let values = list(metrics)
        .filter_map(|m| m[key].as_f64().filter(|n| *n > 0.))
        .collect::<Vec<_>>();
    if values.is_empty() || values.len() != list(metrics).count() {
        return String::new();
    }
    let low = values.iter().copied().fold(f64::INFINITY, f64::min);
    let high = values.iter().copied().fold(0., f64::max);
    if values.len() > 1 && low != high {
        format!("{low:.1}–{high:.1} {unit}")
    } else {
        reading_value(low, unit)
    }
}
fn extra_label(key: &str) -> String {
    let words = match key {
        "gpu.draw_ms" => "GPU time per draw".into(),
        "fg.base" => "Base frames".into(),
        "fg.paused" => "Base frames with generation paused".into(),
        "fg.before" => "Generated frames before the cap".into(),
        "fg.low" => "Generated frames while capped".into(),
        "fg.low_base" => "Base frames while capped".into(),
        "fg.after" => "Generated frames after the cap".into(),
        "fg.after_base" => "Base frames after the cap".into(),
        "cpu.frame_ms" => "CPU per frame".into(),
        "cpu.thread.io" => "CPU I/O".into(),
        "prep.schedule_us" => "Scheduling and sizing".into(),
        "prep.size_us" => "Sizing".into(),
        "stream.record_us" => "Record uploads and copies".into(),
        "stream.views_us" => "View creation time".into(),
        "stream.views" => "Views created".into(),
        _ => key
            .trim_end_matches("_ns")
            .trim_end_matches("_us")
            .replace("cpu.thread.", "CPU ")
            .replace(['.', '_'], " "),
    };
    let mut label = words;
    if let Some(first) = label.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    label
}
fn reading_value(value: f64, unit: &str) -> String {
    match unit {
        "ns" if value.abs() >= 1000000. => format!("{:.2} ms", value / 1e6),
        "ns" if value.abs() >= 1000. => format!("{:.2} µs", value / 1e3),
        "us" if value.abs() >= 1000. => format!("{:.2} ms", value / 1e3),
        "us" => format!("{value:.2} µs"),
        "s" if value >= 60. => elapsed(value.round() as u64),
        "count" if value.fract() == 0. => format!("{value:.0}"),
        "count" => format!("{value:.2}"),
        "ms/draw" => format!("{value:.6} ms/draw"),
        "ms" | "s" if value < 0.1 => format!("{value:.3} {unit}"),
        _ => format!("{value:.2} {unit}"),
    }
}
fn output_mismatch(row: &Value) -> String {
    if let Some(pair) = row["output_mismatch"].as_array()
        && let [requested, recorded] = pair.as_slice()
        && let (Some(want), Some(actual)) = (dimensions(requested), dimensions(recorded))
    {
        return format!("Requested {want} but recorded {actual}.");
    }
    if row["failure"].is_string() {
        return String::new();
    }
    if let Some(issue) = row["quality_issue"].as_str() {
        return format!("{issue}.");
    }
    let passes = if row["outputs"].is_array() {
        &row["outputs"]
    } else {
        &row["passes"]
    };
    list(passes)
        .find_map(|pass| {
            let (want, actual) = if pass["output"].is_array() {
                (&pass["requested"], &pass["output"])
            } else {
                (
                    &pass["requested"]["resolution"],
                    &pass["settings"]["output"],
                )
            };
            let (want, actual) = (dimensions(want)?, dimensions(actual)?);
            (want != actual).then(|| format!("Requested {want} but recorded {actual}."))
        })
        .unwrap_or_default()
}
fn passes_title(row: &Value) -> bool {
    row["mode"] != "compilation" && row["settings"]["scenario"] != "device"
}
fn pictures(row: &Value, names: &[String]) -> Vec<pengvin_gui::StudyShot> {
    let mut shots = Vec::new();
    let passes = list(&row["passes"]).collect::<Vec<_>>();
    let first = passes.iter().copied().find(|p| p["variant"] == 0);
    let pixels = |pass: &Value, index: usize| {
        let (area, data) = if let Some(picture) = pass["pictures"].get(index) {
            (
                serde_json::from_value::<[u32; 4]>(picture["area"].clone()).ok()?,
                picture["rgb"].as_str()?,
            )
        } else if index == 0 {
            ([0, 0, 320, 180], pass["pixels"].as_str()?)
        } else {
            return None;
        };
        let [_, _, w, h] = area;
        let rgb = STANDARD.decode(data).ok()?;
        ((1..=16384).contains(&w)
            && (1..=16384).contains(&h)
            && rgb.len() == w as usize * h as usize * 3)
            .then_some((area, rgb))
    };
    let specs = &row["settings"]["shots"];
    for index in 0..list(specs).count().max(1) {
        let reference = first.and_then(|p| pixels(p, index));
        for (i, pass) in passes.iter().copied().enumerate() {
            let Some((area, rgb)) = pixels(pass, index) else {
                continue;
            };
            let [_, _, w, h] = area;
            let image = |p: &[u8]| {
                pengvin_gui::slint::Image::from_rgb8(
                    pengvin_gui::slint::SharedPixelBuffer::clone_from_slice(p, w, h),
                )
            };
            let difference = reference
                .as_ref()
                .filter(|(r, _)| pass["variant"] != 0 && r == &area)
                .map(|(_, a)| {
                    image(
                        &a.iter()
                            .zip(&rgb)
                            .map(|(&x, &y)| x.abs_diff(y))
                            .collect::<Vec<_>>(),
                    )
                });
            let mut label = pass_label(names, pass, i, passes.len());
            if let Some(spec) = specs.get(index) {
                if !label.is_empty() {
                    label.push_str(": ");
                }
                label.push_str(
                    &spec["name"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("Capture {}", index + 1)),
                );
            }
            shots.push(pengvin_gui::StudyShot {
                label: s(label),
                picture: image(&rgb),
                compared: difference.is_some(),
                difference: difference.unwrap_or_default(),
            });
        }
    }
    shots
}

fn frame_graph(pass: &Value, label: &str) -> Option<ExperimentGraph> {
    let graph = &pass["graph"];
    let bands = list(&graph["bands"])
        .map(|b| {
            let value = |key| b[key].as_f64().unwrap_or_default() as f32;
            FrameBand {
                x: value("x"),
                mean: value("mean"),
                low: value("low"),
                high: value("high"),
                peak: value("peak"),
            }
        })
        .collect::<Vec<_>>();
    if bands.is_empty() {
        return None;
    }
    let frames = list(&pass["frames"])
        .enumerate()
        .map(|(i, f)| {
            let field = |i: usize, scale: f64| f[i].as_f64().map_or(-1., |n| (n / scale) as f32);
            pengvin_gui::StudyFrame {
                ordinal: f[8].as_u64().unwrap_or(i as u64 + 1) as i32,
                at: field(0, 1e6),
                ms: field(1, 1000.),
                cpu: field(2, 1000.),
                gpu: field(3, 1000.),
                ram: field(4, 1073741824.),
                vram: field(5, 1073741824.),
                urgent: field(6, 1.),
                queue: field(7, 1000.),
                acquire: field(9, 1000.),
                links: field(10, 1.),
                shader: s(f[11].as_u64().map(|v| v.to_string()).unwrap_or_default()),
                dispatch: field(12, 1000.),
            }
        })
        .collect::<Vec<_>>();
    let peak = frames
        .iter()
        .enumerate()
        .max_by(|(_, x), (_, y)| x.ms.total_cmp(&y.ms))
        .map_or(0, |(i, _)| i as i32);
    Some(ExperimentGraph {
        frames: model(frames),
        worst: peak,
        label: s(label),
        bands: model(bands),
        scale: s(format!(
            "{:.1} ms",
            graph["max_ms"].as_f64().unwrap_or_default()
        )),
        peak: s(format!(
            "{:.1} ms",
            graph["peak_ms"].as_f64().unwrap_or_default()
        )),
    })
}

fn result(row: &Value) -> RunResult {
    let outcome = text(&row["outcome"]);
    let metrics = &row["metrics"];
    let kind = category(row);
    let value = |v: &Value, unit: &str| v.as_f64().map_or("–".into(), |n| reading_value(n, unit));
    let status = match outcome {
        _ if row["supplemental"] == true
            || (outcome == "completed" && row["quality_issue"].is_string()) =>
        {
            "Outside sample"
        }
        "completed" => "Completed",
        "cancelled" => "Cancelled",
        _ => "Failed",
    };
    let hardware = &row["hardware"];
    let gpu = text(&hardware["gpu"]);
    let variants = list(metrics).count();
    let configs = row["configs"].as_array().map_or(&[][..], Vec::as_slice);
    let builds = row["builds"].as_array().map_or(&[][..], Vec::as_slice);
    let names = setups(configs, builds, passes_title(row), &row["names"]).names;
    let prefix = |v: &Value| setup(&names, number(v, "variant") as usize);
    let shader_study = row["settings"]["scenario"] == "compilation";
    let incremental = row["settings"]["cache"] == "incremental";
    let mut conditions = Vec::new();
    if shader_study {
        conditions.push(fact("CPU", text(&hardware["cpu"])));
        conditions.push(fact("Cache", capitalized(&row["settings"]["cache"])));
    }
    conditions.push(fact("Driver", text(&hardware["driver"])));
    let mut facts = Vec::new();
    let stop = &row["stopped"];
    if stop.is_object() {
        let index = number(stop, "variant") as usize;
        if let Some(name) = names.get(index).filter(|s| !s.is_empty()) {
            conditions.push(fact("Setup", name));
        }
        if stop["stage"] == "benchmarking" {
            conditions.push(fact("Pass", stop["step"].to_string()));
            if stop["diagnostic"] == true {
                conditions.push(fact("Run", "Memory diagnostics"));
            }
            let compact = list(&row["traces"]).next().is_none();
            if let Ok(d) =
                serde_json::from_value::<pengvin_experiments::Diagnosis>(stop["diagnosis"].clone())
            {
                let issues = d
                    .report_issue
                    .into_iter()
                    .map(|issue| issue.label())
                    .filter(|label| *label != text(&row["failure"]))
                    .collect::<Vec<_>>();
                if !issues.is_empty() {
                    facts.push(fact("Other issues", issues.join("\n")));
                }
                if d.last_segment.is_some() {
                    facts.push(fact(
                        "Last segment",
                        capitalized(&stop["diagnosis"]["last_segment"]),
                    ));
                }
                facts.push(fact(
                    "Time in pass",
                    reading_value(d.elapsed_ms as f64 / 1000., "s"),
                ));
                facts.push(fact("Recorded frames", d.frames.to_string()));
                if compact && d.rejected > 0 {
                    facts.push(fact("Rejected presents", d.rejected.to_string()));
                }
                if compact && d.lost > 0 {
                    facts.push(fact("Lost samples", d.lost.to_string()));
                }
            }
            if compact && let Some(end) = stop["end"].as_str().filter(|&v| v != "unknown") {
                facts.push(fact("Route", capitalized(&Value::from(end))));
            }
        }
        if let Some(code) = stop["exit_code"].as_i64() {
            facts.push(fact("Exit code", code.to_string()));
        }
        let log = &row["build_log"];
        if let Some(signal) = log["signal"].as_i64() {
            facts.push(fact("Signal", signal.to_string()));
        }
        for (key, label) in [("stdout", "Compiler output"), ("stderr", "Build messages")] {
            let output = text(&log[key]);
            let latest = output
                .lines()
                .rfind(|line| line.trim_start().starts_with("Compiling "));
            let messages = output
                .lines()
                .filter(|line| {
                    !line.trim_start().starts_with("Compiling ") || Some(*line) == latest
                })
                .collect::<Vec<_>>()
                .join("\n");
            if !messages.is_empty() && messages != text(&row["failure"]) {
                facts.push(fact(label, messages));
            }
        }
    }
    let passes = list(&row["passes"]).count();
    let mut trials = Vec::new();
    let mut graphs = Vec::new();
    let mut observed = std::collections::HashSet::new();
    let measurements = if passes == 0 {
        &row["preparations"]
    } else {
        &row["passes"]
    };
    let planned = list(&row["order"]).count().max(list(measurements).count());
    let draws = passes > 0 && list(&row["settings"]["metrics"]).any(|m| m["name"] == "gpu.draw_ms");
    let frame_times = !draws && list(measurements).any(|pass| pass["median_ms"].is_number());
    let mut timelines = list(&row["traces"]).filter(|t| t["diagnostic"] != true);
    for (i, pass) in list(measurements).enumerate() {
        let id = prefix(pass);
        if observed.insert(pass["variant"].as_u64()) {
            let settings = &pass["settings"];
            for (key, title) in [("output", "Output"), ("render", "Render")] {
                if let Some(d) = dimensions(&settings[key]) {
                    if key == "output" && id.trim() == d {
                        continue;
                    }
                    conditions.push(fact(&format!("{id}{title}"), d));
                }
            }
            for (key, title) in [
                ("upscaler", "Upscaler"),
                ("preset", "Graphics preset"),
                ("fg", "Frame generation"),
            ] {
                let name = label(&settings[key]);
                if !name.is_empty() && name != id.trim() {
                    conditions.push(fact(&format!("{id}{title}"), name));
                }
            }
        }
        let ms = pass["measured_ms"]
            .as_u64()
            .filter(|n| *n > 0)
            .or_else(|| pass["seconds"].as_u64().map(|n| n.saturating_mul(1000)));
        let duration = ms
            .map(|ms| reading_value(ms as f64 / 1000., "s"))
            .unwrap_or_default();
        let timeline = timelines.next();
        let trial = pass_label(&names, pass, i, planned);
        let graph_index = frame_graph(pass, &trial).map_or(-1, |graph| {
            graphs.push(graph);
            graphs.len() as i32 - 1
        });
        if planned > 1 {
            let ms = |v: &Value| v.as_f64().map(|n| format!("{:.3} s", n / 1000.));
            let reading = if draws {
                timeline.and_then(|t| t["draw_ms"].as_f64())
                    .map(|n| reading_value(n, "ms/draw"))
                    .unwrap_or_else(|| "No samples".into())
            } else if pass["complete"] == false || pass["ready"] == false {
                "Incomplete".into()
            } else if kind == "Device initialization" {
                pass["probes"][0]["micros"]
                    .as_f64()
                    .map(|n| reading_value(n / 1000., "ms"))
                    .unwrap_or_else(|| "Not completed".into())
            } else if passes == 0 {
                ms(&pass["millis"]).unwrap_or_default()
            } else if kind == "First launch" {
                let prep = number(&row["preparations"][i], "millis");
                reading_value((prep + number(pass, "startup_ms")) as f64 / 1000., "s")
            } else {
                if frame_times {
                    value(&pass["median_ms"], "ms")
                } else {
                    pass["fps"]
                    .as_f64()
                    .map(|fps| reading_value(fps, "FPS"))
                    .unwrap_or_default()
                }
            };
            let count = |key: &str| {
                s(pass[key]
                    .as_u64()
                    .map(|v| v.to_string())
                    .unwrap_or_default())
            };
            trials.push(pengvin_gui::StudyPass {
                graph_index,
                setup: s(id.trim()),
                role: s(match (configs.len().max(names.len()), pass["variant"].as_u64()) {
                    (2.., Some(0)) => "Reference",
                    (2.., Some(_)) => "Experiment",
                    _ => "",
                }),
                initial: incremental && i == 0,
                compiled: count("compiled"),
                cached: count("cached"),
                failed: count("failed"),
                ram: s(memory(&pass["peak_ram"])),
                reused: pass["reused"] == true,
                reading: s(reading),
                tail: s(if draws {
                    timeline.and_then(|t| t["draw_p95_ms"].as_f64())
                        .map(|n| reading_value(n, "ms/draw"))
                        .unwrap_or_default()
                } else {
                    let (key, unit) = if frame_times { ("p99_ms", "ms") } else { ("low1", "FPS") };
                    pass[key].as_f64().map(|v| reading_value(v, unit)).unwrap_or_default()
                }),
                duration: s(duration),
            });
        } else if !duration.is_empty() {
            conditions.push(fact("Measured", duration));
        }
    }
    for (i, t) in list(&row["traces"]).enumerate() {
        let id = prefix(t);
        if t["diagnostic"] == true || t["end"] != "completed" {
            facts.push(fact(
                &format!(
                    "{id}{} {}",
                    if t["diagnostic"] == true {
                        "Diagnostic"
                    } else {
                        "Route"
                    },
                    i + 1
                ),
                capitalized(&t["end"]),
            ));
        }
        if let Some(n) = t["camera_checks"].as_u64().filter(|n| *n > 0) {
            facts.push(fact(&format!("{id}Camera checks"), n.to_string()));
        }
        if let Some(n) = t["dispatch_deciles"].as_u64() {
            facts.push(fact(
                &format!("{id}Route sections with shader samples"),
                format!("{n} of 10"),
            ));
        }
        for change in list(&t["output_changes"]) {
            if let (Some(us), Some(size)) = (change[0].as_u64(), dimensions(&change[1])) {
                facts.push(fact(
                    &format!("{id}Output at {:.2} s", us as f64 / 1e6),
                    size,
                ));
            }
        }
        if let Some(n) = t["driver_writes_bytes"].as_u64() {
            facts.push(fact(&format!("{id}Driver cache writes"), disk_size(n)));
        }
        for (k, name) in [
            ("lost", "Lost samples"),
            ("missing_gpu", "Missing queries"),
            ("omitted", "Omitted samples"),
            ("urgent", "Urgent compiles"),
            ("rejected", "Rejected presents"),
            ("changed_pixels", "Pixels vs first setup"),
        ] {
            if let Some(n) = t[k].as_u64().filter(|n| *n > 0 || k == "changed_pixels") {
                facts.push(fact(&format!("{id}{name}"), n.to_string()));
            }
        }
    }
    for pass in list(&row["passes"]) {
        let id = prefix(pass);
        for (idx, capture) in list(&pass["pictures"]).enumerate() {
            let description = if capture["area"].is_null() {
                format!(
                    "Crop outside {}",
                    dimensions(&capture["source"]).unwrap_or_default()
                )
            } else if capture["rgb"].is_null() {
                "Exceeded the capture size limit".to_owned()
            } else {
                format!("{} × {}", capture["area"][2], capture["area"][3])
            };
            facts.push(fact(&format!("{id}Capture {}", idx + 1), description));
        }
        if pass["driver_changed"] == true {
            facts.push(fact(
                &format!("{id}Driver changed"),
                text(&pass["settings"]["driver"]),
            ));
        }
        if pass["retained"].is_number() && pass["retained"] != pass["samples"] {
            facts.push(fact(
                &format!("{id}Frames in inspector"),
                format!("{} of {}", pass["retained"], pass["samples"]),
            ));
        }
        if number(pass, "samples") > 0 && passes == 1 {
            conditions.push(fact("Frame times", pass["samples"].to_string()));
        } else if pass["samples"] == 0 && list(&row["settings"]["collect"]).any(|c| c == "frames") {
            facts.push(fact(&format!("{id}Frames"), "No samples"));
        }
    }
    for m in list(metrics) {
        let id = prefix(m);
        for shader in list(&m["programs"]) {
            let key = format!("{id}Compute {}", shader["index"]);
            if let Some(paths) = shader["paths"].as_object() {
                for (kind, n) in paths {
                    facts.push(fact(&format!("{key} {kind}"), n.to_string()));
                }
            }
            if let Some(us) = shader["median_us"].as_f64() {
                facts.push(fact(&format!("{key} median"), format!("{us:.3} µs")));
                facts.push(fact(&format!("{key} P95"), value(&shader["p95_us"], "µs")));
                facts.push(fact(
                    &format!("{key} dispatches"),
                    shader["samples"].to_string(),
                ));
            } else {
                facts.push(fact(&key, "No GPU samples"));
            }
        }
        for (key, measure, unit) in [("startup", "Startup", "s"), ("fps", "Average", "FPS")] {
            if list(&m[format!("{key}_values")]).count() <= 1 {
                continue;
            }
            let mad = &m[format!("{key}_mad")];
            if mad.is_number() {
                facts.push(fact(&format!("{id}{measure} MAD"), value(mad, unit)));
            }
        }
    }
    let preps = list(&row["preparations"]).count();
    for (index, prep) in list(&row["preparations"]).enumerate() {
        let id = if preps > 1 {
            format!("{} ", pass_label(&names, prep, index, preps))
        } else {
            prefix(prep)
        };
        if passes > 0 && prep["reused"] == true {
            facts.push(fact(&format!("{id}Shader cache"), "Reused"));
        }
        if let Some(n) = prep["driver_base_bytes"].as_u64() {
            facts.push(fact(&format!("{id}Driver cache before"), disk_size(n)));
        }
        if let Some(n) = prep["driver_result_bytes"].as_u64() {
            let phase = if prep["overlay"] == true {
                "overlay"
            } else {
                "after"
            };
            facts.push(fact(&format!("{id}Driver cache {phase}"), disk_size(n)));
        }
        for probe in list(&prep["probes"]) {
            if probe["index"].is_null()
                && probe["micros"].is_number()
                && list(metrics).any(|m| m["device_ms"].is_number())
            {
                continue;
            }
            let key = probe["index"]
                .as_u64()
                .map_or_else(|| "Device".to_owned(), |n| format!("Compute {n}"));
            facts.push(fact(
                &format!("{id}{key}"),
                probe["micros"].as_u64().map_or_else(
                    || "Not completed".into(),
                    |n| format!("{:.2} ms", n as f64 / 1000.),
                ),
            ));
        }
    }
    for sample in list(&row["owners"]) {
        let v = prefix(sample);
        for (pair, name) in list(&sample["peak"]).zip([
            "Title committed",
            "Title pages",
            "Title resources",
            "Images",
            "PengVIn",
            "Driver",
            "Image allocations",
            "Image reserve",
        ]) {
            for (i, place) in ["VRAM", "RAM"].iter().enumerate() {
                if pair[i].as_u64().is_some_and(|n| n > 0) {
                    facts.push(fact(&format!("{v}{name} {place}"), memory(&pair[i])));
                }
            }
        }
    }
    if shader_study && preps == 1 {
        conditions.append(&mut facts);
    }
    let title = text(&row["title"]);
    let mut printed = std::collections::BTreeSet::new();
    for (pass, values) in list(&row["traces"])
        .map(|t| (t, &t["configuration"]))
        .chain(list(&row["preparations"]).map(|p| (p, &p["readings"]["configuration"])))
    {
        let index = number(pass, "variant") as usize;
        if let Some(values) = values.as_object() {
            for (key, value) in values {
                let requested = configs.get(index).and_then(|v| v["set"].get(key));
                let differs = list(&row["traces"])
                    .any(|t| t["configuration"].get(key).is_some_and(|v| v != value));
                if (requested.is_some() || differs) && printed.insert((index, key, text(value))) {
                    conditions.push(fact(
                        &format!("{}{}", prefix(pass), control_label(key)),
                        text(value),
                    ));
                }
            }
        }
        let total = number(pass, "metric_samples");
        if total > 0 {
            facts.push(fact(
                &format!("{}Metric samples retained", prefix(pass)),
                format!("{} of {total}", number(pass, "metric_retained")),
            ));
        }
        let dropped = pass["dropped"]
            .as_u64()
            .or_else(|| pass["readings"]["dropped"].as_u64())
            .unwrap_or(0);
        if dropped > 0 {
            facts.push(fact(
                &format!("{}Samples omitted", prefix(pass)),
                dropped.to_string(),
            ));
        }
    }
    let finished = timestamp(row);
    let mut row_view = RunResult {
        search: searchable(
            &row["id"].to_string(),
            title,
            &format!(
                "{status} {outcome} {finished} {gpu} {}",
                text(&row["failure"])
            ),
            &facts,
        ),
        title: s(title),
        finished: s(finished),
        gpu: s(gpu),
        facts: model(facts),
        ..Default::default()
    };
    row_view.mismatch = s(output_mismatch(row));
    row_view.conditions = model(conditions);
    row_view.trial_tail = s(if trials.iter().all(|t| t.tail.is_empty()) {
        ""
    } else if draws {
        "P95 GPU time"
    } else if frame_times {
        "P99"
    } else {
        "1% low"
    });
    row_view.trial_title = s(if draws { "Median GPU time" } else if shader_study { "Preparation" } else if kind == "First launch" { "First launch" } else if frame_times { "Median frame" } else if !row_view.trial_tail.is_empty() { "Average" } else { "Result" });
    row_view.repeated = planned > configs.len().max(variants).max(1);
    row_view.draws = draws;
    row_view.trial_duration = trials.iter().any(|t| !t.duration.is_empty());
    row_view.trial_reading = trials.iter().any(|t| !t.reading.is_empty());
    row_view.shader_study = shader_study;
    row_view.trials = model(trials);
    row_view.reading = s(reading(row));
    row_view.duration = s(measured(row));
    row_view.record = s(text(&row["lease"]));
    row_view.state = s(status);
    row_view.variants = variants as i32;
    let count = list(&row["order"]).count();
    if count > 1 {
        row_view.passes = s(plan_label(configs.len().max(1), count, ""));
    }
    row_view.review = row["upload"] == 4;
    row_view.note = s(match row["upload"].as_i64() {
        Some(4) => "Screenshots waiting for review",
        upload => row["failure"].as_str().unwrap_or(match upload {
            Some(1) => "Waiting to send result",
            Some(2) => "Reservation expired. Result kept here.",
            Some(5) => "Not sent",
            _ => "",
        }),
    });
    let mut rows = Vec::new();
    let mut highlights = Vec::new();
    let featured: &[&str] = match kind {
        "Device initialization" => &["device_ms"],
        "Compute dispatch" => &["dispatch_us", "preparation"],
        "Compute compilation" | "Shader compilation" => {
            &["preparation", "compiled", "cached", "failed"]
        }
        "First launch" => &["startup", "preparation"],
        _ => &["median_ms", "p99", "max_ms", "fps"],
    };
    let repeated = list(metrics).any(|m| number(m, "n") > 1);
    for (index, spec) in list(&row["settings"]["metrics"]).enumerate() {
        let values = list(metrics)
            .map(|m| m["extra"].get(index).and_then(Value::as_f64))
            .collect::<Vec<_>>();
        let max = values
            .iter()
            .flatten()
            .copied()
            .reduce(f64::max)
            .unwrap_or(0.);
        let bars = max > 0.
            && values.iter().flatten().count() > 1
            && values.iter().flatten().all(|v| *v >= 0.);
        for (i, (m, v)) in list(metrics).zip(values).enumerate() {
            rows.push(ExperimentMetric {
                label: s(if i == 0 {
                    extra_label(text(&spec["name"]))
                } else {
                    String::new()
                }),
                variant: s(names
                    .get(number(m, "variant") as usize)
                    .map_or("", String::as_str)),
                reading: s(v.map_or_else(|| "–".into(), |v| reading_value(v, text(&spec["unit"])))),
                level: if bars {
                    v.map_or(-1., |v| (v / max) as f32)
                } else {
                    -1.
                },
            });
        }
    }
    for &(key, name, unit) in METRICS {
        if !relevant(key, &row["settings"]) {
            continue;
        }
        let scale = list(metrics).map(|m| metric(m, key)).fold(-1., f32::max);
        if scale < 0. || (key == "urgent" && scale == 0.) {
            continue;
        }
        let title = metric_name(key, name, repeated, incremental);
        for (i, m) in list(metrics).enumerate() {
            let v = metric(m, key);
            let cell = metric_reading(key, v, unit);
            if variants == 1 && featured.contains(&key) {
                highlights.push(fact(title, cell));
                continue;
            }
            rows.push(ExperimentMetric {
                label: s(if i == 0 { title } else { "" }),
                variant: s(names
                    .get(number(m, "variant") as usize)
                    .map_or("", String::as_str)),
                reading: s(cell),
                level: v / scale.max(0.001),
            });
        }
    }
    row_view.metrics = model(rows);
    row_view.highlights = model(highlights);
    row_view.shots = model(pictures(row, &names));
    row_view.graphs = model(graphs);
    row_view
}
fn phases(compile: bool, device: bool, startup: bool) -> ModelRc<SharedString> {
    let mut steps = vec![s("Build"), s(if device { "Vulkan" } else { "Shaders" })];
    if !compile && !device {
        steps.push(s(if startup { "Launch" } else { "Benchmark" }));
    }
    steps.push(s("Results"));
    model(steps)
}
fn step(stage: Stage, short: bool) -> i32 {
    match stage {
        Stage::PreparingShaders => 1,
        Stage::Benchmarking => 2,
        Stage::Uploading if short => 2,
        Stage::Uploading => 3,
        _ => 0,
    }
}
fn status(stage: Stage, device: bool) -> &'static str {
    if device && stage == Stage::PreparingShaders {
        "Initializing Vulkan"
    } else {
        stage.label()
    }
}
fn shader_stats(compiled: u64, cached: u64, failed: u64) -> ModelRc<RunFact> {
    model(vec![
        fact("Compiled", compiled.to_string()),
        fact("Cached", cached.to_string()),
        fact("Failed", failed.to_string()),
    ])
}
fn frame_status(frames: Option<FrameProgress>) -> FrameStatus {
    let Some(frames) = frames else {
        return FrameStatus::default();
    };
    let route = frames.pace.and_then(|pace| pace.route);
    FrameStatus {
        active: true,
        done: frames.done as i32,
        advanced: frames.advanced as i32,
        expected: frames.pace.map_or(0, |p| p.expected as i32),
        permille: route.map_or(-1, |r| r.permille as i32),
        route_advanced: route.map_or(-1, |r| r.advanced as i32),
    }
}
fn elapsed(seconds: u64) -> String {
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}
fn age(seconds: i32) -> String {
    match seconds {
        0 => "just now".into(),
        1..60 => format!("{seconds}s ago"),
        60..3600 => format!("{}m ago", seconds / 60),
        3600..86400 => format!("{}h {}m ago", seconds / 3600, seconds / 60 % 60),
        _ => format!("{}d ago", seconds / 86400),
    }
}
impl App {
    pub(super) fn lab(&self) -> Lab<'_> {
        self.ui.global::<Lab>()
    }
    pub(super) fn wire_experiments(self: &Rc<Self>) {
        self.wire_experiment_navigation();
        let ui = self.lab();
        let me = self.clone();
        ui.set_profile_confirmed(pengvin_experiments::profile_confirmed());
        ui.on_confirm_profile(move || {
            if let Err(error) = pengvin_experiments::confirm_profile() {
                me.lab().set_error(s(error.to_string()));
                return false;
            }
            me.lab().set_profile_confirmed(true);
            true
        });
        ui.set_review_screenshots(pengvin_experiments::session::reviews_screenshots());
        let me = self.clone();
        ui.on_set_review_screenshots(move |on| {
            let ui = me.lab();
            if let Err(error) = pengvin_experiments::session::review_screenshots(on) {
                ui.set_error(s(error.to_string()));
            }
            ui.set_review_screenshots(pengvin_experiments::session::reviews_screenshots());
        });
        let me = self.clone();
        ui.on_pick_card(move |index| {
            let picked = usize::try_from(index).ok().and_then(|i| i.checked_sub(1));
            let mut state = me.state.borrow_mut();
            let card = picked.and_then(|i| state.gpus.get(i)).map(|card| format!("{:04x}:{:04x}", card.vendor, card.device));
            let saved = state.preferences.set_lab_gpu(card);
            drop(state);
            if let Err(error) = saved {
                me.lab().set_error(s(error.message()));
            }
            me.lab().set_card(index);
            me.follow_picked_card();
        });
        let me = self.clone();
        ui.on_browse(move || {
            if me.save_access(Access::Experiments) == Access::Experiments {
                me.browse_experiments();
            }
        });
        let me = self.clone();
        ui.on_command(move |kind, value| me.experiment_command(&kind, &value));
        let me = self.clone();
        self.ui
            .global::<Dashboard>()
            .on_command(move |kind, id, before| {
                let action = if kind.is_empty() {
                    Action::Refresh
                } else {
                    let Ok(id) = id.parse() else { return };
                    match kind.as_str() {
                        "lower" => Action::Priority(id, -1),
                        "raise" => Action::Priority(id, 1),
                        "normal" => Action::Priority(id, 0),
                        "close" => Action::Close(id),
                        "move" => {
                            let Ok(before) = before.parse() else { return };
                            Action::Move(id, before)
                        }
                        _ => return,
                    }
                };
                me.request_studio(action);
            });
        let ui = self.ui.global::<ExperimentViews>();
        ui.on_clock(|seconds| s(elapsed(seconds.max(0) as u64)));
        ui.on_age(|seconds| s(age(seconds.max(0))));
        ui.on_estimate(|seconds| s(estimate(seconds.max(0) as u64)));
        ui.on_index(index);
        ui.on_pick(|rows, key| {
            rows.iter()
                .find(|r| r.destination.key == key)
                .or_else(|| rows.iter().find(|r| r.active))
                .or_else(|| rows.row_data(0))
                .map(|r| r.destination)
                .unwrap_or_default()
        });
        ui.on_studio_pick(|items, id, metric, sort, reference| {
            let selected = items.iter().find(|item| item.key == id).unwrap_or_default();
            project(selected, metric, sort, reference)
        });
        ui.on_offer_pick(|items, id| {
            items
                .iter()
                .find(|item| item.key == id)
                .or_else(|| items.row_data(0))
                .unwrap_or_default()
        });
        ui.on_machine_pick(|items, id| {
            items.iter().find(|item| item.key == id).unwrap_or_default()
        });
        ui.on_run_filter(|items, query| filtered(items, query, |item| &item.search));
        ui.on_filter_offers(|items, query| filtered(items, query, |item| &item.search));
        ui.on_filter_results(|items, query| filtered(items, query, |item| &item.search));
    }
    pub(super) fn browse_experiments(&self) {
        let ui = self.lab();
        ui.set_intro(false);
        if !ui.get_ready() && !ui.get_checking() && !ui.get_session().running {
            self.experiment_command("refresh", "");
        }
        self.request_studio(Action::Refresh);
    }
    fn experiment_progress(
        &self,
        id: i64,
        title: &str,
        device: bool,
        progress: Progress,
        tasks: Option<Tasks>,
    ) {
        let ui = self.lab();
        let mut session = ui.get_session();
        let mut steps = ui.get_steps();
        if !self.experiment_timer.running() || progress.stage == Stage::Reserving {
            let start = Instant::now();
            let offset = progress.elapsed;
            session.seconds = offset as i32;
            let window = self.ui.as_weak();
            self.experiment_timer
                .start(TimerMode::Repeated, Duration::from_secs(1), move || {
                    if let Some(window) = window.upgrade() {
                        let lab = window.global::<Lab>();
                        lab.set_session(RunStatus {
                            seconds: (offset + start.elapsed().as_secs()) as i32,
                            ..lab.get_session()
                        });
                    }
                });
        }
        let status = status(progress.stage, device);
        let compile = progress.mode == Mode::Compilation;
        let step = step(progress.stage, compile || device);
        steps.stage_start = progress.stage_started.map_or(-1, |v| v as i32);
        steps.frames = frame_status(progress.frames);
        steps.last_advance = progress.shaders.map_or(-1, |v| v.advanced as i32);
        if !session.running || progress.stage == Stage::Reserving {
            let key = id.to_string();
            if ui.get_active().key.as_str() != key {
                let plan = ui
                    .get_experiments()
                    .iter()
                    .find(|offer| offer.key.as_str() == key)
                    .unwrap_or_else(|| RunOffer {
                        key: s(key),
                        ..Default::default()
                    });
                ui.set_active(plan);
            }
            steps.phases = phases(compile, device, progress.mode == Mode::FirstUse);
            ui.set_receipt(s(""));
        }
        let pass = progress.pass;
        let total = progress.total;
        let warm = progress.mode == Mode::Performance && !device;
        session.held = false;
        session.can_pause = warm && step == 1;
        let unit = if step == 0 || (step == 1 && warm) {
            "Version"
        } else {
            "Pass"
        };
        steps.pass = s(if total > 1 && pass > 0 {
            format!("{unit} {pass} of {total}")
        } else {
            String::new()
        });
        steps.eta = s("");
        steps.count = s("");
        steps.fraction = steps.frames.permille.max(0) as f32 / 1000.;
        steps.shader_stats = Default::default();
        if let Some(Tasks::Shaders(p)) = tasks {
            steps.shader_stats = shader_stats(p.compiled, p.cached, p.failed);
            steps.count = s(format!("{} of {} shaders", p.done, p.total));
            steps.fraction = p.done as f32 / p.total as f32;
            if let Some(view) = self.experiment_shaders.borrow_mut().update(p) {
                steps.eta = s(view.time);
            }
        } else {
            *self.experiment_shaders.borrow_mut() = Default::default();
            if let Some(Tasks::Build(done)) = tasks {
                steps.count = s(format!("{done} build artifacts"));
            }
        }
        session.running = true;
        session.title = s(title);
        steps.step = step;
        session.status = s(status);
        ui.set_steps(steps);
        ui.set_session(session);
    }
    pub(super) fn experiment_event(&self, event: Event) {
        let ui = self.lab();
        match event {
            Event::Setup(blocker) => ui.set_blocker(s(blocker.unwrap_or_default())),
            Event::StartResult(result) => {
                ui.set_starting(false);
                if let Err(error) = result {
                    tracing::warn!(?error, "could not start experiments");
                    ui.set_error(s(error.to_string()));
                }
            }
            Event::Available {
                unavailable_reason,
                offers,
                gpu,
                profile,
            } => {
                ui.set_unavailable_reason(s(unavailable_reason.unwrap_or_default()));
                ui.set_gpu(s(&gpu));
                let state = self.state.borrow();
                let display = state
                    .snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.loaded.as_ref().ok())
                    .map(|loaded| &loaded.resolved.settings.display);
                let rows: Vec<_> = offers
                    .iter()
                    .map(|row| offer(row, &gpu, profile.as_deref().unwrap_or("Default"), display))
                    .collect();
                ui.set_experiments(model(rows));
                ui.set_ready(true);
                ui.set_checking(false);
            }
            Event::History { rows } => {
                if ui.get_session().running
                    && let Some(row) = rows.first()
                    && row["id"].to_string() == ui.get_active().key.as_str()
                {
                    ui.set_receipt(s(text(&row["lease"])));
                }
                ui.set_history(model(rows.iter().map(result).collect()))
            }
            Event::Detail { id, row } => self.receive_history(id, row),
            Event::Preview { id, patches } => self.receive_source(id, patches),
            Event::Progress {
                id,
                device,
                title,
                progress,
                tasks,
            } => self.experiment_progress(id, &title, device, progress, tasks),
            Event::Automatic(limit) => ui.set_session(RunStatus {
                automatic: limit.is_some(),
                until: s(limit
                    .and_then(TimeLimit::deadline)
                    .and_then(|n| chrono_lite(UNIX_EPOCH + Duration::from_secs(n), true))
                    .unwrap_or_default()),
                ..ui.get_session()
            }),
            Event::Held => {
                self.experiment_timer.stop();
                ui.set_session(RunStatus {
                    held: true,
                    stopping: false,
                    status: s("Paused"),
                    ..ui.get_session()
                });
                ui.set_steps(RunSteps {
                    eta: Default::default(),
                    ..ui.get_steps()
                });
            }
            Event::Paused | Event::Idle => {
                self.experiment_timer.stop();
                ui.set_steps(Default::default());
                ui.set_active(Default::default());
                let session = ui.get_session();
                ui.set_session(RunStatus {
                    automatic: session.automatic,
                    until: session.until,
                    status: s(if matches!(event, Event::Paused) {
                        "Paused while you play"
                    } else {
                        ""
                    }),
                    ..Default::default()
                });
            }
            Event::Error { message } => {
                if ui.get_checking() {
                    ui.set_ready(false);
                }
                ui.set_error(s(message));
                ui.set_checking(false);
            }
            Event::Closed(message) => {
                self.read_access();
                self.dismiss_experiment_detail();
                self.experiments.borrow_mut().take();
                self.experiment_event(Event::Idle);
                ui.set_ready(false);
                ui.set_starting(false);
                ui.set_checking(false);
                ui.set_session(Default::default());
                ui.set_error(s(message));
            }
        }
    }
    /// The card picked on Experiments if it is still here, else every card in turn.
    pub(super) fn picked_cards(&self) -> Vec<(u32, u32)> {
        let state = self.state.borrow();
        let cards: Vec<_> = state.gpus.iter().map(|card| (card.vendor, card.device)).collect();
        match state.preferences.lab_gpu().as_deref().and_then(pengvin_gpu::vk::context::parse_gpu) {
            Some(picked) if cards.contains(&picked) => vec![picked],
            _ => cards,
        }
    }
    /// Fills the Experiments card picker: "All cards", then each card as Play lists it.
    pub(super) fn show_lab_cards(&self, labels: &[String]) {
        let ui = self.lab();
        if labels.len() < 2 {
            ui.set_cards(ModelRc::default());
            return;
        }
        let picked = self.picked_cards();
        let state = self.state.borrow();
        let index = match picked.as_slice() {
            [one] => state.gpus.iter().position(|card| (card.vendor, card.device) == *one).map_or(0, |i| i + 1),
            _ => 0,
        };
        ui.set_cards(model(std::iter::once("All cards".to_string()).chain(labels.iter().cloned()).map(s).collect()));
        ui.set_card(i32::try_from(index).unwrap_or(0));
    }
    /// After another card is picked: lists the experiments again for that card, unless a run is under way.
    pub(super) fn follow_picked_card(&self) {
        let ui = self.lab();
        let stale = self.experiments.borrow().as_ref().is_some_and(|session| session.cards != self.picked_cards());
        if !stale || ui.get_working() || ui.get_starting() || ui.get_session().running || ui.get_session().automatic {
            return;
        }
        // The list and its buttons stay while the new card is checked: the check greys them out instead of hiding them.
        self.close_experiments();
        self.dismiss_experiment_detail();
        self.experiment_command("refresh", "");
    }
    pub(super) fn close_experiments(&self) {
        if let Some(session) = self.experiments.borrow_mut().take() {
            session.close();
        }
    }
    pub(super) fn experiment_command(&self, kind: &str, value: &str) {
        if self.privacy().get_blocked() || self.lab().get_intro() {
            return;
        }
        let ui = self.lab();
        if matches!(kind, "cache-size" | "clear-cache") {
            let clear = kind == "clear-cache";
            if ui.get_cache_busy() || ui.get_working() || ui.get_starting() || !self.app().get_free()
                || (clear && !ui.get_cache_present()) { return; }
            ui.set_cache_busy(true);
            ui.set_cache_present(false);
            ui.set_cache_status(s(if clear { "Clearing cache…" } else { "Measuring cache…" }));
            std::thread::spawn(move || {
                let result = if clear {
                    pengvin_experiments::clear_cache().and_then(|_| pengvin_experiments::cache_size())
                } else {
                    pengvin_experiments::cache_size()
                };
                post(move |app| {
                    let ui = app.lab();
                    ui.set_cache_busy(false);
                    ui.set_cache_present(matches!(result, Ok(n) if n > 0));
                    ui.set_cache_status(s(match result {
                        Ok(0) if clear => "Cache cleared".to_string(),
                        Ok(0) => "Cache is empty".to_string(),
                        Ok(n) => disk_size(n),
                        Err(error) => error.to_string(),
                    }));
                });
            });
            return;
        }
        let profile = self.state.borrow().profile.clone();
        let running = self.experiments.borrow().clone();
        let session = match running {
            Some(session) => session,
            None if matches!(kind, "refresh" | "automatic") && self.app().get_free() => {
                let cards = self.picked_cards();
                match Session::start(self.state.borrow().config.clone(), profile.clone(), cards) {
                    Ok(session) => {
                        self.experiments.replace(Some(session.clone()));
                        session
                    }
                    Err(e) => {
                        ui.set_error(s(e));
                        return;
                    }
                }
            }
            None => return,
        };
        ui.set_error(s(""));
        let value = match kind {
            "refresh" => {
                ui.set_checking(true);
                Command::Refresh { profile }
            }
            "run" => {
                let Ok(id) = value.parse() else { return };
                Command::Run { id }
            }
            "automatic" => {
                let seconds = if value == "unlimited" {
                    None
                } else {
                    let Ok(seconds) = value.parse() else { return };
                    Some(seconds)
                };
                Command::Automatic { seconds, profile }
            }
            "send-result" | "withhold-result" => {
                self.experiment_nav().set_pending(s(value));
                Command::Review {
                    id: value.to_owned(),
                    send: kind == "send-result",
                }
            }
            "hold" => Command::Hold,
            "continue" => Command::Continue,
            "stop" => {
                ui.set_session(RunStatus {
                    stopping: true,
                    ..ui.get_session()
                });
                Command::Stop
            }
            _ => return,
        };
        if matches!(value, Command::Run { .. } | Command::Automatic { .. }) {
            ui.set_starting(true);
        }
        session.send(value);
    }
    fn request_studio(&self, request: Action) -> bool {
        let ui = self.ui.global::<Dashboard>();
        if ui.get_busy() || self.privacy().get_blocked() {
            return false;
        }
        let mut data = self.studio_data.borrow_mut();
        if data.subscription.is_none() {
            match Subscription::open(|change| post(move |app| app.studio_change(change))) {
                Ok(Some(subscription)) => data.subscription = Some(subscription),
                Ok(None) => return false,
                Err(error) => {
                    ui.set_error(s(error.to_string()));
                    return false;
                }
            }
        }
        if data
            .subscription
            .as_ref()
            .is_some_and(|sub| sub.send(request))
        {
            ui.set_busy(true);
            true
        } else {
            data.subscription = None;
            false
        }
    }
    fn studio_change(&self, change: Change) {
        let ui = self.ui.global::<Dashboard>();
        ui.set_busy(false);
        let data = match change {
            Change::Dashboard(data) => data,
            Change::Error(message) => {
                self.cancel_studio_read();
                ui.set_error(s(message));
                return;
            }
            Change::Detail(id, data) => return self.receive_studio_run(id, data),
        };
        ui.set_now(UNIX_EPOCH.elapsed().unwrap_or_default().as_secs() as i32);
        ui.set_available(true);
        ui.set_error(s(""));
        let mut cache = self.studio_data.borrow_mut();
        let reset = data["reset"] == true;
        if reset {
            *cache = Studio {
                subscription: cache.subscription.take(),
                ..Default::default()
            };
        }
        let mut dirty = std::collections::HashSet::new();
        for row in list(&data["queue"]) {
            let id = number(row, "id");
            if cache.queue.get(&id) != Some(row) {
                cache.queue.insert(id, row.clone());
                dirty.insert(id);
            }
        }
        for row in data["results"].as_array().into_iter().flatten().rev() {
            let id = number(row, "id");
            let mut run = admin_run(row);
            if let Some(info) = cache.queue.get(&id) {
                run.title = s(text(&info["title"]));
            }
            let recent = cache.recent.entry(run.machine.to_string()).or_default();
            recent.insert(0, run.clone());
            recent.truncate(12);
            cache.runs.entry(id).or_default().push(run);
            dirty.insert(id);
        }
        if !reset && dirty.is_empty() && cache.machines == data["machines"] {
            return;
        }
        for row in list(&cache.machines).chain(list(&data["machines"])) {
            dirty.extend(row["experiment"].as_i64());
            dirty.extend(list(&row["compatible"]).filter_map(Value::as_i64));
        }
        let mut incoming = data["machines"].clone();
        for m in incoming.as_array_mut().into_iter().flatten() {
            let p = &m["progress"];
            if m["online"] != true || !p.is_object() || p["stage_started"].is_number() {
                continue;
            }
            let previous = list(&cache.machines).find(|o| {
                o["id"] == m["id"] && o["experiment"] == m["experiment"] && o["online"] == true
            });
            let since = previous
                .map(|o| &o["progress"])
                .filter(|old| {
                    old["stage"] == p["stage"]
                        && old["pass"] == p["pass"]
                        && number(old, "elapsed") <= number(p, "elapsed")
                })
                .and_then(|old| old["observed"].as_i64())
                .unwrap_or_else(|| number(p, "elapsed"));
            m["progress"]["observed"] = since.into();
        }
        cache.machines = incoming;
        let mut machines = Vec::new();
        let mut live = std::collections::HashMap::<i64, Vec<ActivityRow>>::new();
        let mut eligible = std::collections::HashMap::<i64, Vec<ActivityRow>>::new();
        for row in list(&cache.machines) {
            let machine = admin_machine(row, &cache);
            let activity = &machine.activity;
            if let Some(id) = row["experiment"].as_i64() {
                live.entry(id).or_default().push(activity.clone());
            }
            for id in list(&row["compatible"])
                .filter_map(Value::as_i64)
                .filter(|id| row["experiment"] != *id)
            {
                eligible.entry(id).or_default().push(activity.clone());
            }
            machines.push(machine);
        }
        if reset || !dirty.is_empty() {
            for id in dirty {
                let Some(row) = cache.queue.get(&id) else {
                    continue;
                };
                let runs = cache
                    .runs
                    .get(&id)
                    .into_iter()
                    .flatten()
                    .rev()
                    .cloned()
                    .collect();
                let entry = admin_experiment(
                    row,
                    runs,
                    live.remove(&id).unwrap_or_default(),
                    eligible.remove(&id).unwrap_or_default(),
                );
                cache.entries.insert(id, entry);
            }
            let mut queue = cache.queue.iter().collect::<Vec<_>>();
            queue.sort_by_key(|(id, row)| {
                if row["state"] == "open" {
                    (
                        false,
                        std::cmp::Reverse(number(row, "priority")),
                        number(row, "position"),
                        **id,
                    )
                } else {
                    (true, std::cmp::Reverse(**id), 0, 0)
                }
            });
            let mut entries = queue
                .into_iter()
                .filter_map(|(id, _)| cache.entries.get(id).cloned())
                .collect::<Vec<_>>();
            for i in 1..entries.len() {
                if entries[i].open && entries[i - 1].priority == entries[i].priority {
                    entries[i].above = entries[i - 1].key.clone();
                    entries[i - 1].below = entries[i].key.clone();
                }
            }
            ui.set_queue(model(entries));
        }
        ui.set_online(machines.iter().filter(|m| m.activity.online).count() as i32);
        ui.set_running(
            machines
                .iter()
                .filter(|m| m.activity.online && m.activity.running)
                .count() as i32,
        );
        ui.set_machines(model(machines));
    }
}

fn number(row: &Value, key: &str) -> i64 {
    row[key].as_i64().unwrap_or_default()
}

const METRICS: &[(&str, &str, &str)] = &[
    ("device_ms", "Device time", "ms"),
    ("dispatch_us", "Dispatch time", "µs"),
    ("median_ms", "Median frame", "ms"),
    ("p99", "P99 frame time", "ms"),
    ("p999", "P99.9 frame time", "ms"),
    ("max_ms", "Longest frame", "ms"),
    ("fps", "Average FPS", "FPS"),
    ("low1", "1% low", "FPS"),
    ("low01", "0.1% low", "FPS"),
    ("vram", "Peak VRAM", "GiB"),
    ("ram", "Peak RAM", "GiB"),
    ("startup", "Startup time", "s"),
    ("preparation", "Shader preparation", "s"),
    ("preparation_mad", "Preparation MAD", "s"),
    ("shader_ram", "Peak shader RAM", "GiB"),
    ("compiled", "Compiled", "count"),
    ("cached", "Cached", "count"),
    ("failed", "Failed", "count"),
    ("urgent", "Urgent compiles", "count"),
];
fn metric_name(
    key: &str,
    default: &'static str,
    repeated: bool,
    incremental: bool,
) -> &'static str {
    match key {
        "preparation_mad" if incremental => "Update MAD",
        "preparation" if repeated && incremental => "Median update",
        "preparation" if incremental => "Cache update",
        "preparation" if repeated => "Median preparation",
        "compiled" if repeated => "Compiled per pass",
        "cached" if repeated => "Cached per pass",
        "failed" if repeated => "Failures per pass",
        "fps" if repeated => "Median FPS",
        _ => default,
    }
}
fn relevant(key: &str, settings: &Value) -> bool {
    match text(&settings["scenario"]) {
        "device" => key == "device_ms",
        "compilation" => matches!(
            key,
            "preparation" | "preparation_mad" | "compiled" | "cached" | "failed" | "shader_ram"
        ),
        "shader_replay" if !list(&settings["collect"]).any(|v| v == "gpu") => {
            matches!(key, "preparation" | "preparation_mad" | "shader_ram")
        }
        _ => !matches!(key, "device_ms"),
    }
}
fn metric(m: &Value, key: &str) -> f32 {
    if number(m, "n") == 0 {
        return -1.;
    }
    let prep = list(&m["preparation_values"]).count();
    match m[key].as_f64() {
        Some(n) if matches!(key, "vram" | "ram" | "shader_ram") && n > 0. => {
            (n / 1073741824.) as f32
        }
        Some(n) if matches!(key, "compiled" | "cached" | "failed") => {
            if prep == 0 || number(m, "reused") as usize == prep {
                -1.
            } else {
                (n / prep as f64) as f32
            }
        }
        Some(n) if key == "preparation_mad" => {
            if prep > 1 {
                n as f32
            } else {
                -1.
            }
        }
        Some(n)
            if n > 0.
                || key == "urgent" && number(m, "samples") > 0
                || key == "preparation" && prep > 0 =>
        {
            n as f32
        }
        _ => -1.,
    }
}
const MISSING: f32 = f32::MIN;

fn selected(run: &AdminRun, k: usize, variant: usize) -> f32 {
    let stride = run.metric_count as usize;
    if k >= stride {
        return MISSING;
    }
    run.values.row_data(k + stride * variant).unwrap_or(MISSING)
}
fn middle(values: impl Iterator<Item = f32>) -> f32 {
    let mut v = values.filter(|x| *x != MISSING).collect::<Vec<_>>();
    v.sort_by(f32::total_cmp);
    let n = v.len();
    if n == 0 {
        MISSING
    } else {
        (v[n / 2] + v[(n - 1) / 2]) / 2.
    }
}
fn metric_reading(key: &str, value: f32, unit: &str) -> String {
    if value == MISSING || (value < 0. && !key.is_empty()) {
        "–".into()
    } else if matches!(key, "preparation" | "preparation_mad") {
        format!("{value:.3} s")
    } else {
        reading_value(value.into(), unit)
    }
}
fn project(mut entry: AdminExperiment, metric: i32, sort: i32, reference: i32) -> AdminExperiment {
    let Some(k) = entry
        .indices
        .row_data(metric.max(0) as usize)
        .or_else(|| entry.indices.row_data(0))
    else {
        return entry;
    };
    let k = k as usize;
    let count = entry.variants as usize;
    let reference = (reference.max(0) as usize).min(count.saturating_sub(1));
    let field = |k: usize| {
        METRICS
            .get(k)
            .map(|&(key, _, unit)| (key, s(unit)))
            .unwrap_or_else(|| {
                (
                    "",
                    entry.units.row_data(k - METRICS.len()).unwrap_or_default(),
                )
            })
    };
    let (key, unit) = field(k);
    let display = |v: f32| metric_reading(key, v, unit.as_str());
    let mut rows = entry.runs.iter().collect::<Vec<_>>();
    if count == 1
        && entry.indices.row_count() > 1
        && let [run] = rows.as_slice()
        && run.counted
    {
        entry.summary = model(
            entry
                .indices
                .iter()
                .enumerate()
                .filter_map(|(i, index)| {
                    let index = index as usize;
                    let (key, unit) = field(index);
                    let v = selected(run, index, 0);
                    if v == MISSING {
                        return None;
                    }
                    let label = entry.metrics.row_data(i)?;
                    Some(fact(&label, metric_reading(key, v, unit.as_str())))
                })
                .take(4)
                .collect(),
        );
    }
    for row in &mut rows {
        let base = selected(row, k, reference);
        if count > 1 && (0..count).any(|i| selected(row, k, i) != MISSING) {
            row.measurements = model(
                (0..count)
                    .map(|i| {
                        let v = selected(row, k, i);
                        let pair = i != reference && base != MISSING && v != MISSING;
                        let delta = if pair && base > 0. {
                            format!("{:+.1}%", 100. * (v as f64 / base as f64 - 1.))
                        } else {
                            String::new()
                        };
                        let absolute = if pair && (unit == "s" || base <= 0.) {
                            format!("{:+.3} {}", v - base, unit)
                        } else {
                            String::new()
                        };
                        pengvin_gui::Comparison {
                            reading: s(display(v)),
                            absolute: s(absolute),
                            change: s(if i == reference && base != MISSING {
                                "Reference".to_owned()
                            } else {
                                delta
                            }),
                        }
                    })
                    .collect(),
            );
        } else if row.counted {
            row.detail = if base == MISSING {
                s("Not recorded")
            } else {
                s(display(base))
            };
        }
    }
    let sample = rows
        .iter()
        .filter(|r| r.counted && (0..count).any(|i| selected(r, k, i) != MISSING))
        .collect::<Vec<_>>();
    entry.samples = sample.len() as i32;
    entry.medians = model(
        entry
            .choices
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let values = sample
                    .iter()
                    .map(|r| selected(r, k, i))
                    .filter(|v| *v != MISSING);
                let n = values.clone().count();
                let label = if count > 1 { name.as_str() } else { "Median" };
                let label = if n != sample.len() {
                    format!("{label} ({n})")
                } else {
                    label.to_owned()
                };
                fact(&label, display(middle(values)))
            })
            .collect(),
    );
    match sort {
        1 => rows.sort_by(|a, b| a.gpu.cmp(&b.gpu)),
        2 => rows.sort_by(|a, b| a.cpu.cmp(&b.cpu)),
        3 => rows.sort_by(|a, b| a.driver.cmp(&b.driver)),
        4 => rows.sort_by(|a, b| selected(b, k, reference).total_cmp(&selected(a, k, reference))),
        _ => (),
    }
    entry.runs = model(rows);
    entry
}
fn admin_run(row: &Value) -> AdminRun {
    let gpu = text(&row["gpu"]);
    let outcome = text(&row["outcome"]);
    let detail: String = match outcome {
        "supplemental" => "Outside sample".into(),
        "completed" => "Completed".into(),
        "cancelled" => "Cancelled".into(),
        _ => row["failure"].as_str().unwrap_or("Failed").into(),
    };
    let at = timestamp(row);
    let search = format!(
        "{gpu} {} {} {outcome} {at} {detail}",
        text(&row["cpu"]),
        text(&row["driver"])
    );
    AdminRun {
        revision: s(text(&row["revision"])),
        key: s(text(&row["lease"])),
        mismatch: s(output_mismatch(row)),
        experiment: s(row["id"].to_string()),
        title: Default::default(),
        at: s(at),
        duration: s(measured(row)),
        reading: s(reading(row)),
        gpu: s(gpu),
        measurements: Default::default(),
        detail: s(detail),
        cpu: s(text(&row["cpu"])),
        driver: s(text(&row["driver"])),
        metric_count: (METRICS.len()
            + list(&row["metrics"])
                .next()
                .map_or(0, |m| list(&m["extra"]).count())) as i32,
        values: model(
            list(&row["metrics"])
                .flat_map(|m| {
                    METRICS
                        .iter()
                        .map(move |&(key, _, _)| {
                            let value = metric(m, key);
                            if value < 0. { MISSING } else { value }
                        })
                        .chain(list(&m["extra"]).map(|v| v.as_f64().map_or(MISSING, |v| v as f32)))
                })
                .collect(),
        ),
        failed: outcome == "failed",
        search: s(search.to_lowercase()),
        counted: outcome == "completed",
        machine: s(text(&row["participant"])),
    }
}

fn plan_label(variants: usize, passes: usize, single: &str) -> String {
    match (variants, passes) {
        (1, 1) => single.into(),
        (1, n) => format!("{n} passes"),
        (v, n) if v == n => format!("{v} setups"),
        (v, n) => format!("{v} setups over {n} passes"),
    }
}

fn plan_facts(row: &Value) -> Vec<RunFact> {
    let mut facts = Vec::new();
    let filter = &row["filter"];
    for (key, title, unit) in [
        ("min_vram_gb", "Min VRAM", " GB"),
        ("min_ram_gb", "Min RAM", " GB"),
        ("min_cores", "Min cores", ""),
        ("min_threads", "Min threads", ""),
        ("min_pcie_lanes", "PCIe lanes", ""),
        ("min_pcie_gt", "PCIe speed", " GT/s"),
        ("sockets", "Sockets", ""),
    ] {
        if let Some(n) = filter[key].as_u64().filter(|n| *n > 0) {
            facts.push(fact(title, format!("{n}{unit}")));
        }
    }
    if let Some(vendor) = filter["vendor"].as_str().filter(|v| !v.is_empty()) {
        facts.push(fact("Vendor", vendor.to_uppercase()));
    }
    for (key, title) in [
        ("gpu_model", "GPU model"),
        ("driver", "Driver"),
        ("cpu", "CPU"),
    ] {
        if !text(&filter[key]).is_empty() {
            facts.push(fact(title, text(&filter[key])));
        }
    }
    if let Some(enabled) = filter["rebar"].as_bool() {
        facts.push(fact("Resizable BAR", if enabled { "On" } else { "Off" }));
    }
    for (key, title) in [
        ("architectures", "Architecture"),
        ("devices", "Device IDs"),
        ("extensions", "Extensions"),
        ("machines", "Machines"),
        ("distribution", "Distribution"),
    ] {
        let value = &filter[key];
        if value.as_array().is_some_and(|a| !a.is_empty())
            || value.as_object().is_some_and(|o| !o.is_empty())
        {
            let list = if let Some(map) = value.as_object() {
                map.iter()
                    .map(|(k, v)| format!("{k}: {v}"))
                    .collect::<Vec<_>>()
            } else {
                list(value)
                    .map(|v| {
                        v.as_u64()
                            .map_or_else(|| text(v).to_owned(), |id| format!("{id:04x}"))
                    })
                    .collect()
            };
            facts.push(fact(title, list.join("\n")));
        }
    }
    if let Some(limit) = row["per_gpu"].as_u64() {
        facts.push(fact("Per GPU", limit.to_string()));
    }
    let settings = &row["settings"];
    if settings["scenario"] != "device" {
        facts.push(fact("Cache", capitalized(&settings["cache"])));
    }
    if list(&settings["shaders"]).next().is_some() {
        facts.push(fact(
            "Shaders",
            list(&settings["shaders"])
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", "),
        ));
    }
    facts
}

fn admin_experiment(
    row: &Value,
    runs: Vec<AdminRun>,
    activity: Vec<ActivityRow>,
    eligible: Vec<ActivityRow>,
) -> AdminExperiment {
    let (runs, earlier): (Vec<_>, Vec<_>) = runs.into_iter().partition(|run| run.revision == text(&row["revision"]));
    let (activity, disconnected): (Vec<_>, Vec<_>) = activity.into_iter().partition(|m| m.online);
    let running = activity.iter().filter(|a| a.running).count() as i32;
    let reserved = (number(row, "running") as i32 - running).max(0);
    let state = match text(&row["state"]) {
        "completed" => "Completed",
        "closed" => "Closed",
        "expired" => "Expired",
        "unsigned" => "Unsigned",
        _ if running > 0 => "Running",
        _ if reserved > 0 => "Reserved",
        _ => "Waiting",
    };
    let priority = match number(row, "priority").cmp(&0) {
        std::cmp::Ordering::Greater => "High",
        std::cmp::Ordering::Less => "Low",
        _ => "Normal",
    };
    let done = number(row, "done") as i32;
    let target = number(row, "target") as i32;
    let open = row["state"] == "open";
    let spots = target - done - running - reserved;
    let reason = if !open || spots <= 0 {
        String::new()
    } else if eligible.is_empty() {
        if running + reserved > 0 {
            "No other compatible machines online.".into()
        } else {
            "No compatible machines online.".into()
        }
    } else if eligible.iter().all(|m| !m.experiment.is_empty()) {
        if eligible.len() == 1 {
            "The only compatible machine is busy.".into()
        } else {
            "All compatible machines are busy.".into()
        }
    } else {
        String::new()
    };
    let variants = number(row, "variants") as usize;
    let settings = &row["settings"];
    let incremental = settings["cache"] == "incremental";
    let measured_order = list(&row["order"])
        .skip(usize::from(incremental))
        .filter_map(Value::as_u64)
        .collect::<Vec<_>>();
    let measured = (0..variants)
        .filter(|v| measured_order.contains(&(*v as u64)))
        .collect::<Vec<_>>();
    let repeated = measured_order.len() > measured.len();
    let scenario = text(&settings["scenario"]);
    let device = scenario == "device";
    let compilation = matches!(scenario, "compilation" | "shader_replay")
        && !list(&settings["collect"]).any(|v| v == "gpu");
    let mut indices = Vec::new();
    for (k, &(key, _, _)) in METRICS.iter().enumerate() {
        if !relevant(key, settings) {
            continue;
        }
        if runs.iter().any(|r| {
            (0..measured.len()).any(|i| {
                let value = selected(r, k, i);
                value != MISSING && (key != "urgent" || value > 0.)
            })
        }) {
            indices.push(k as i32);
        }
    }
    if scenario == "startup" {
        indices.sort_by_key(|&k| METRICS[k as usize].0 != "startup");
    }
    let extra: Vec<_> = list(&settings["metrics"]).collect();
    let mut recorded = (METRICS.len()..METRICS.len() + extra.len())
        .filter(|&k| runs.iter().any(|run| {
            (0..measured.len()).any(|i| selected(run, k, i) != MISSING)
        }))
        .collect::<Vec<_>>();
    recorded.sort_by_key(|&k| match text(&extra[k - METRICS.len()]["name"]) {
        "fg.low" | "gpu.draw_ms" => 0,
        "fg.after" => 1,
        "fg.before" => 2,
        _ => 3,
    });
    indices.splice(0..0, recorded.into_iter().map(|k| k as i32));
    let configs = row["configs"].as_array().map_or(&[][..], Vec::as_slice);
    let builds = row["builds"].as_array().map_or(&[][..], Vec::as_slice);
    let Setups {
        names,
        facts: config,
    } = setups(configs, builds, !device && !compilation, &row["names"]);
    let mut facts = plan_facts(row);
    facts.extend(config);
    if !open {
        facts.push(fact("Requested", quantity(target, "machine")));
    }
    if incremental
        && let Some(seed) = row["order"][0].as_u64().and_then(|v| names.get(v as usize))
        && !seed.is_empty()
    {
        facts.push(fact("Initial cache", seed));
    }
    if !device && !compilation && list(&settings["collect"]).next().is_some() {
        facts.push(fact("Measures", collectors(settings)));
    }
    let protocol = number(row, "min_protocol");
    if protocol > 0 {
        facts.push(fact("Min protocol", format!("v{protocol}")));
    }
    let plan = plan_label(variants, number(row, "passes") as usize, category(settings));
    let order = list(&row["order"])
        .filter_map(Value::as_u64)
        .map(|i| i as usize)
        .collect::<Vec<_>>();
    if variants > 1
        && let Some(sequence) = plan_order(&names, &order)
    {
        facts.insert(0, sequence);
    }
    if !device && !compilation {
        let route = match scenario {
            "rush_hour" => "Rush hour".into(),
            "citysweep" => "City sweep".into(),
            _ => capitalized(&settings["scenario"]),
        };
        facts.insert(0, fact("Route", route));
    }
    let key = row["id"].to_string();
    let title = text(&row["title"]);
    let mut search = format!("#{key} {title} {plan} {state} {priority}");
    for f in &facts {
        search.push_str(&format!(" {}", f.value));
    }
    for run in &runs {
        search.push_str(&format!(" {}", run.search));
    }
    for m in &activity {
        search.push_str(&format!(" {}", m.gpu));
    }
    AdminExperiment {
        key: s(key),
        title: s(title),
        state: s(state),
        priority: s(priority),
        plan: s(plan),
        done,
        target,
        running,
        reserved,
        open,
        choices: model(
            measured
                .iter()
                .filter_map(|i| names.get(*i))
                .map(s)
                .collect(),
        ),
        variants: measured.len() as i32,
        failed: runs.iter().filter(|r| r.failed).count() as i32,
        earlier: model(earlier),
        facts: model(facts),
        search: s(search.to_lowercase()),
        runs: model(runs),
        activity: model(activity),
        disconnected: model(disconnected),
        reason: s(reason),
        available: model(eligible),
        metrics: model(
            indices
                .iter()
                .map(|&i| {
                    if let Some(&(key, title, _)) = METRICS.get(i as usize) {
                        s(metric_name(key, title, repeated, incremental))
                    } else {
                        s(extra_label(text(
                            &extra[i as usize - METRICS.len()]["name"],
                        )))
                    }
                })
                .collect(),
        ),
        indices: model(indices),
        units: model(extra.iter().map(|m| s(text(&m["unit"]))).collect()),
        device,
        shaders: scenario == "compilation",
        ..Default::default()
    }
}

fn admin_machine(row: &Value, cache: &Studio) -> StudioMachine {
    let hw = &row["capabilities"]["hardware"];
    let peer = text(&row["id"]);
    let id = row["experiment"].as_i64();
    let current = id.and_then(|id| cache.queue.get(&id));
    let p = &row["progress"];
    let running = p.is_object();
    let online = row["online"] == true;
    let device = current.is_some_and(|c| c["settings"]["scenario"] == "device");
    let phase = serde_json::from_value::<Stage>(p["stage"].clone()).unwrap_or(Stage::Reserving);
    let stage = if running {
        status(phase, device)
    } else if id.is_some() {
        "Reserved"
    } else if online {
        "Idle"
    } else {
        "Offline"
    };
    let pass = number(p, "pass");
    let version = matches!(text(&p["stage"]), "downloading" | "building")
        || (p["stage"] == "preparing_shaders" && p["mode"] == "performance");
    let index = (pass - 1).max(0) as usize;
    let resolution = current.and_then(|c| {
        let i = if version {
            index
        } else {
            c["order"][index].as_u64().unwrap_or(0) as usize
        };
        dimensions(&c["configs"][i]["resolution"])
    });
    let mut facts = vec![
        fact("Driver", text(&hw["driver"])),
        fact("RAM", memory(&hw["ram"])),
        fact("VRAM", memory(&hw["vram"])),
    ];
    facts.insert(0, fact("CPU", text(&hw["cpu"])));
    if let Some(d) = dimensions(&hw["output"]) {
        facts.push(fact("Display", d));
    }
    let gpu = text(&hw["gpu"]);
    let mut view = StudioMachine {
        key: s(peer),
        title: s(gpu),
        search: searchable(peer, gpu, stage, &facts),
        facts: model(facts),
        ..Default::default()
    };
    let links = |id: &i64| {
        cache
            .queue
            .get(id)
            .map(|r| fact(&id.to_string(), text(&r["title"])))
    };
    view.eligible = model(
        list(&row["compatible"])
            .filter_map(Value::as_i64)
            .filter(|v| Some(*v) != id)
            .filter_map(|v| links(&v))
            .collect(),
    );
    view.recent = model(cache.recent.get(peer).cloned().unwrap_or_default());
    view.state = s(if !online {
        "Offline"
    } else if running {
        "Running"
    } else {
        stage
    });
    view.cpu = s(text(&hw["cpu"]));
    let done = number(&p["shaders"], "done");
    let total = number(&p["shaders"], "total");
    let frames = frame_status(serde_json::from_value(p["frames"].clone()).ok());
    view.activity = ActivityRow {
        machine: view.key.clone(),
        gpu: view.title.clone(),
        experiment: s(id.map(|v| v.to_string()).unwrap_or_default()),
        title: s(current.map_or("", |c| text(&c["title"]))),
        stage: s(stage),
        pass: s(if pass > 0 && number(p, "total") > 1 {
            format!(
                "{} {pass} of {}",
                if version { "Version" } else { "Pass" },
                number(p, "total")
            )
        } else {
            String::new()
        }),
        resolution: s(resolution.unwrap_or_default()),
        elapsed: number(p, "elapsed") as i32,
        since: p["stage_started"]
            .as_i64()
            .or_else(|| p["observed"].as_i64())
            .unwrap_or(-1) as i32,
        observed: p["observed"].is_number(),
        step: step(phase, p["mode"] == "compilation" || device),
        phases: phases(p["mode"] == "compilation", device, p["mode"] == "first_use"),
        seen: number(row, "seen") as i32,
        advanced: p["shaders"]["advanced"].as_i64().unwrap_or(-1) as i32,
        shader_stats: match &p["shaders"]["counts"] {
            Value::Object(c) => shader_stats(
                c["compiled"].as_u64().unwrap_or_default(),
                c["cached"].as_u64().unwrap_or_default(),
                c["failed"].as_u64().unwrap_or_default(),
            ),
            _ => Default::default(),
        },
        shaders: s(if total > 0 {
            format!("{done} of {total} shaders")
        } else {
            String::new()
        }),
        fraction: if frames.active {
            frames.permille.max(0) as f32 / 1000.
        } else {
            done as f32 / total.max(1) as f32
        },
        frames,
        online,
        running,
    };
    view.search = s(format!(
        "{} {} {} {}",
        view.search, view.cpu, view.state, view.activity.title
    )
    .to_lowercase());
    view
}
