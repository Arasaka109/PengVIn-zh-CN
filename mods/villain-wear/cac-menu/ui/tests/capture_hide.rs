//! Clothing without a game capture is hidden (owner 12-13), and the grid follows the capture cache: installing it or a
//! change of body decides the cards again without any other trigger (the cache arrives after the first build).
//! Own process: the cache and the body are process globals.

mod common;
use common::*;

use std::sync::Arc;
use cac_core::{Catalog, Gender};
use cac_ui::app::{Hit, App, Input, Tab};
use cac_ui::canvas::Canvas;
use cac_ui::capture_cache::{install, set_body, CaptureCache, NewCapture, Qc, Store, CARD_H, CARD_W};

const CATALOG: &str = "00000001\tU\tShirts\tCap\n00000002\tU\tShirts\tBeanie\n00000003\tU\tShirts\tFedora\n";
const BODY: u64 = 0xfbf1_dae4_1545_b75d;

fn shown(app: &App) -> Vec<u32> {
    let mut v: Vec<u32> = (0..app.result_count()).filter_map(|i| app.card_items(i)).flat_map(|v| v.iter().copied()).filter(|&i| i < 16).collect();
    v.sort();
    v
}

#[test]
fn the_no_capture_filter_follows_the_cache_and_the_body() {
    let dir = std::env::temp_dir().join(format!("vw-capture-hide-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (mut st, _, _) = Store::open(&dir).unwrap();
    let rgba: Vec<u8> = (0..CARD_W * CARD_H * 4).map(|i| (i * 7 % 251) as u8).collect();
    st.put(NewCapture { item: 1, pack: 0, body: BODY, view: "upper".into(), variation: None, crop: [1, 2, 960, 1200], fmt: 28, qc: Qc::Ok, captured: 1_800_000_000, w: CARD_W, h: CARD_H, rgba }).unwrap();
    drop(st);
    let (cache, _) = CaptureCache::load_dir(&dir).unwrap();

    let mut app = start_app(Catalog::from_tsv(CATALOG).unwrap(), &[], Gender::Male);
    let mut cv = Canvas::new(1920, 1080);
    frames(&mut app, &mut cv, 5);
    let pos = app.pos(Hit::Tab(Tab::Clothing)).unwrap();
    app.frame(&Input { mouse: Some(pos), dt_ms: 16, ..Input::default() }, &mut cv);
    app.frame(&Input { mouse: Some(pos), dt_ms: 16, click: true, ..Input::default() }, &mut cv);
    frames(&mut app, &mut cv, 5);
    assert_eq!(app.tab, Tab::Clothing);
    app.choose_all_chip();
    frames(&mut app, &mut cv, 5);
    assert_eq!(shown(&app), vec![1, 2, 3], "no cache: nothing is decided, everything shows");

    install(Some(Arc::new(cache)));
    set_body(BODY);
    frames(&mut app, &mut cv, 5);
    assert_eq!(shown(&app), vec![1], "the cache arrived: only the captured card stays");

    set_body(0x1234);
    frames(&mut app, &mut cv, 5);
    assert!(shown(&app).is_empty(), "another body has no captures: its clothing is hidden");

    set_body(0);
    frames(&mut app, &mut cv, 5);
    assert_eq!(shown(&app), vec![1, 2, 3], "body unknown: nothing is decided");
    let _ = std::fs::remove_dir_all(&dir);
}
