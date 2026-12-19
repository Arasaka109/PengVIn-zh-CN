//! Generic external add-on tab tests: hidden unless an add-on is loaded, enabled, and passes its gate;
//! lists only the edited body's items in registered category order.

mod common;
use common::*;

use cac_core::addon::{AddonItem, AddonTab};
use cac_core::minor_facts::{CHILD_ITEMS, CHILD_MODELS};
use cac_core::models::{JASON_KEY, LUCIA_KEY};
use cac_core::{Catalog, Gender};
use cac_ui::app::{Hit, App, Input, Key, Tab};
use cac_ui::canvas::Canvas;

const CATALOG: &str = "1\tU\tShirts\tAlpha Shirt\n2\tF\tPants\tJeans\n";
const PRESET_A: u32 = 0xfffe_0a01;

fn register_sample_addon() {
    cac_core::addon::register(AddonTab {
        label: "Extras".into(),
        categories: vec![
            ("Ext Presets".into(), "Presets".into()),
            ("Ext Props".into(), "Props".into()),
        ],
        items: vec![
            AddonItem {
                id: PRESET_A,
                gender: Gender::Any,
                category: "Ext Presets".into(),
                chip: "Presets".into(),
                name: "Preset Alpha".into(),
                variant: String::new(),
            },
            AddonItem {
                id: 0x0011_0001,
                gender: Gender::Female,
                category: "Ext Props".into(),
                chip: "Props".into(),
                name: "Female Badge".into(),
                variant: "Gold".into(),
            },
            AddonItem {
                id: 0x0011_0002,
                gender: Gender::Male,
                category: "Ext Props".into(),
                chip: "Props".into(),
                name: "Male Badge".into(),
                variant: "Silver".into(),
            },
        ],
        hidden_strip_ids: vec![],
        unlock_extra_anims: false,
        gate: Box::new(|model, _name, worn| {
            if model == 0 || CHILD_MODELS.binary_search(&model).is_ok() {
                return Err("Refused".into());
            }
            if worn.iter().any(|i| CHILD_ITEMS.binary_search(i).is_ok()) {
                return Err("Refused".into());
            }
            Ok(())
        }),
        is_preset: Box::new(|id| id == PRESET_A),
        is_protected_item: Box::new(|_| false),
        fit_anchor: Box::new(|id| id),
        preset_look: Box::new(|_, _, _, _| None),
        tab_strip_cat: Box::new(|_| false),
        preview_strip_cat: Box::new(|_, _| false),
        category_view: Box::new(|_| None),
    });
}

fn rig(body: Gender, start: &[u32]) -> (App, Canvas) {
    register_sample_addon();
    let mut c = Catalog::from_tsv(CATALOG).unwrap();
    cac_core::addon::add_to_catalog(&mut c);
    (start_app(c, start, body), Canvas::new(1920, 1080))
}

fn click_tab(app: &mut App, cv: &mut Canvas, t: Tab) {
    let p = app.pos(Hit::Tab(t)).unwrap();
    app.frame(&Input { mouse: Some(p), dt_ms: 16, ..Input::default() }, cv);
    app.frame(&Input { mouse: Some(p), click: true, dt_ms: 16, ..Input::default() }, cv);
    frames(app, cv, 3);
}

fn click_all(app: &mut App, cv: &mut Canvas) {
    let p = app.pos(app.chip_named("All")).expect("All chip");
    app.frame(&Input { mouse: Some(p), dt_ms: 16, ..Input::default() }, cv);
    app.frame(&Input { mouse: Some(p), click: true, dt_ms: 16, ..Input::default() }, cv);
    frames(app, cv, 3);
}

fn names(app: &App) -> Vec<String> {
    let mut v: Vec<String> = (0..app.result_count()).filter_map(|i| app.result_name(i).map(str::to_string)).collect();
    v.sort();
    v
}

#[test]
fn hidden_by_default_and_without_model() {
    let (mut app, mut cv) = rig(Gender::Female, &[]);
    frames(&mut app, &mut cv, 2);
    assert!(!app.tab_shown(Tab::Addon), "off by default");
    click_tab(&mut app, &mut cv, Tab::Addon);
    assert_ne!(app.tab, Tab::Addon);
    app.set_addon(true);
    assert!(!app.tab_shown(Tab::Addon), "still hidden without model key");
    for _ in 0..12 {
        app.frame(&Input { pad: true, keys: vec![Key::TabNext], dt_ms: 16, ..Input::default() }, &mut cv);
        assert_ne!(app.rail_pick(), Some(Tab::Addon));
    }
}

#[test]
fn addon_tab_filters_by_body_and_gate() {
    let (mut app, mut cv) = rig(Gender::Female, &[]);
    app.set_addon(true);
    app.set_addon_model(Some(LUCIA_KEY));
    frames(&mut app, &mut cv, 2);
    assert!(app.tab_shown(Tab::Addon));
    click_tab(&mut app, &mut cv, Tab::Addon);
    assert_eq!(app.tab, Tab::Addon);
    click_all(&mut app, &mut cv);
    assert_eq!(names(&app), vec!["Female Badge", "Preset Alpha"]);
    for chip in ["Presets", "Props"] {
        assert!(app.pos(app.chip_named(chip)).is_some(), "chip {chip}");
    }
    app.set_addon_model(Some(CHILD_MODELS[0]));
    assert!(!app.tab_shown(Tab::Addon));
    assert_eq!(app.tab, Tab::Character);

    let (mut app_m, mut cv_m) = rig(Gender::Male, &[]);
    app_m.set_addon(true);
    app_m.set_addon_model(Some(JASON_KEY));
    frames(&mut app_m, &mut cv_m, 2);
    click_tab(&mut app_m, &mut cv_m, Tab::Addon);
    click_all(&mut app_m, &mut cv_m);
    assert_eq!(names(&app_m), vec!["Male Badge", "Preset Alpha"]);
    app_m.set_addon(false);
    assert!(!app_m.tab_shown(Tab::Addon));
}
