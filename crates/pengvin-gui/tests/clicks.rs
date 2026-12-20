//! One click on a control acts on it, once the launcher shows and while the opening still plays: nothing laid
//! over the window takes the first click for itself (the opening's window-wide key catcher once did, so every
//! control needed two). A click or a key during the opening also ends it.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use pengvin_gui::slint::platform::{Key, PointerEventButton, WindowEvent};
use pengvin_gui::slint::{ComponentHandle, Image, LogicalPosition, ModelRc, Rgba8Pixel, SharedPixelBuffer, StyledText, VecModel};
use pengvin_gui::{App, AppWindow, BlockKind, Ink, KeroseneSettings, ModEntry, Mods, Offscreen, Page, ReadmeBlock};

fn click(ui: &AppWindow, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    let window = ui.window();
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    window.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
}

fn tab_center_x(ui: &AppWindow, label: &str) -> f32 {
    common::tab_center(ui, label).0
}

#[test]
fn one_click_on_each_tab_opens_its_page_after_the_opening() {
    let surface = Offscreen::new(1280, 800).expect("offscreen window");
    let ui = AppWindow::new().expect("window");
    let opened = Rc::new(RefCell::new(Vec::new()));
    let seen = opened.clone();
    ui.global::<App>().on_navigate(move |page| seen.borrow_mut().push(page));
    ui.show().expect("show");

    // Without motion the opening ends as it starts, as when the launcher has shown itself.
    ui.global::<Ink>().set_motion(false);
    ui.invoke_play_intro();
    surface.frame();

    let tabs = [
        (tab_center_x(&ui, "Mods"), Page::Mods),
        (tab_center_x(&ui, "Settings"), Page::Settings),
        (tab_center_x(&ui, "Experiments"), Page::Experiments),
        (tab_center_x(&ui, "Benchmarks"), Page::Benchmark),
        (tab_center_x(&ui, "PengVIn"), Page::Home),
    ];
    for (x, _) in tabs {
        click(&ui, x, 32.0);
    }

    let expected: Vec<Page> = tabs.iter().map(|(_, page)| *page).collect();
    assert_eq!(*opened.borrow(), expected, "each tab must open on its first click");
}

#[test]
fn header_centers_pengvin_with_symmetric_wings_and_no_overlap() {
    let surface = Offscreen::new(1360, 860).expect("offscreen window");
    let ui = AppWindow::new().expect("window");
    ui.global::<Ink>().set_motion(false);
    ui.invoke_skip_intro();
    ui.global::<App>().set_profile("personal".into());
    ui.show().expect("show");
    surface.frame();

    let rects = common::tab_rects(&ui);
    assert_eq!(
        rects.iter().map(|(n, _, _)| n.as_str()).collect::<Vec<_>>(),
        vec!["Experiments", "Settings", "PengVIn", "Mods", "Benchmarks"]
    );
    let (_, home_x, home_w) = rects[2];
    let home_cx = home_x + home_w / 2.0;
    assert!((home_cx - 680.0).abs() <= 1.0, "PengVIn center {home_cx} must sit on 680");

    let settings_right = rects[1].1 + rects[1].2;
    let mods_left = rects[3].1;
    let left_gap = home_x - settings_right;
    let right_gap = mods_left - (home_x + home_w);
    assert!((left_gap - right_gap).abs() <= 1.0, "flanking gaps differ: {left_gap} vs {right_gap}");
}

#[test]
fn a_click_during_the_opening_acts_and_ends_it() {
    let surface = Offscreen::new(1280, 800).expect("offscreen window");
    let ui = AppWindow::new().expect("window");
    let opened = Rc::new(RefCell::new(Vec::new()));
    let seen = opened.clone();
    ui.global::<App>().on_navigate(move |page| seen.borrow_mut().push(page));
    ui.show().expect("show");

    ui.invoke_play_intro();
    surface.frame();
    assert!(!ui.get_intro_over(), "the opening plays");

    let settings_x = tab_center_x(&ui, "Settings");
    click(&ui, settings_x, 32.0);

    // The tab fades out for 220 ms before it opens.
    surface.advance(std::time::Duration::from_millis(250));
    surface.frame();

    assert_eq!(*opened.borrow(), vec![Page::Settings], "the tab must open on the first click");
    assert!(ui.get_intro_over(), "the click must end the opening");
}

#[test]
fn a_click_on_the_page_or_a_key_ends_the_opening() {
    let _surface = Offscreen::new(1280, 800).expect("offscreen window");
    let ui = AppWindow::new().expect("window");
    ui.show().expect("show");
    ui.invoke_play_intro();
    // An empty spot on the left side of the header, left of the centered tabs.
    click(&ui, 100.0, 32.0);
    assert!(ui.get_intro_over(), "a click on the page must end the opening");

    let ui = AppWindow::new().expect("window");
    ui.show().expect("show");
    ui.invoke_play_intro();
    let text: pengvin_gui::slint::SharedString = Key::Escape.into();
    ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window().dispatch_event(WindowEvent::KeyReleased { text });
    assert!(ui.get_intro_over(), "a key must end the opening");
}

#[test]
fn a_click_on_a_control_that_is_off_ends_the_opening() {
    let _surface = Offscreen::new(1280, 800).expect("offscreen window");
    let ui = AppWindow::new().expect("window");
    let played = Rc::new(RefCell::new(0));
    let seen = played.clone();
    ui.global::<App>().on_play(move || *seen.borrow_mut() += 1);
    ui.show().expect("show");
    ui.invoke_play_intro();
    // Play, off while nothing is ready, on Home's left.
    assert!(!ui.global::<App>().get_ready());
    let (px, py) = common::button_center(&ui, "Play");
    click(&ui, px, py);
    assert_eq!(*played.borrow(), 0, "Play is off");
    assert!(ui.get_intro_over(), "the click falls through to the opening's skip");
}

#[test]
fn play_works_from_the_first_frame_of_the_opening() {
    let _surface = Offscreen::new(1280, 800).expect("offscreen window");
    let ui = AppWindow::new().expect("window");
    let played = Rc::new(RefCell::new(0));
    let seen = played.clone();
    ui.global::<App>().set_ready(true);
    ui.global::<App>().on_play(move || *seen.borrow_mut() += 1);
    ui.show().expect("show");
    ui.invoke_play_intro();
    assert!(!ui.get_intro_over(), "the opening plays");
    let (px, py) = common::button_center(&ui, "Play");
    click(&ui, px, py);
    assert_eq!(*played.borrow(), 1, "one click on Play starts the game while the opening still plays");
    assert!(ui.get_intro_over(), "and ends the opening");
}

#[test]
fn a_click_on_a_link_in_a_readme_opens_it() {
    let surface = Offscreen::new(1280, 800).expect("offscreen window");
    let ui = AppWindow::new().expect("window");
    ui.global::<Ink>().set_motion(false);
    ui.invoke_skip_intro();
    ui.global::<App>().set_page(Page::Mods);
    let mods = ui.global::<Mods>();
    mods.set_items(ModelRc::new(VecModel::from(vec![ModEntry::default()])));
    let text = StyledText::from_markdown(&format!("[{}](<https://example.com>)", "link ".repeat(900).trim())).unwrap();
    let block = ReadmeBlock { kind: BlockKind::Paragraph, text, ..Default::default() };
    mods.set_readme(ModelRc::new(VecModel::from(vec![block])));
    let opened = Rc::new(RefCell::new(Vec::new()));
    let seen = opened.clone();
    mods.on_open_link(move |link| seen.borrow_mut().push(link.to_string()));
    ui.show().expect("show");
    surface.frame();

    // A line low in the card, just above its foot: the link runs past it at any README width.
    for _ in 0..2 {
        click(&ui, 700.0, 590.0);
    }

    assert_eq!(*opened.borrow(), ["https://example.com", "https://example.com"]);
}

#[test]
fn clicking_fluxer_on_home_invokes_open_fluxer() {
    let surface = Offscreen::new(1280, 800).expect("offscreen window");
    let ui = AppWindow::new().expect("window");
    ui.global::<Ink>().set_motion(false);
    ui.invoke_skip_intro();
    let opened = Rc::new(RefCell::new(0));
    let seen = opened.clone();
    ui.global::<App>().on_open_fluxer(move || *seen.borrow_mut() += 1);
    ui.show().expect("show");
    surface.frame();

    let (fx, fy) = common::button_center(&ui, "Fluxer");
    click(&ui, fx, fy);

    assert_eq!(*opened.borrow(), 1);
}

#[test]
fn fluxer_modal_distinguishes_temporary_and_permanent_dismissal() {
    let surface = Offscreen::new(1280, 800).expect("offscreen window");
    let ui = AppWindow::new().expect("window");
    ui.global::<Ink>().set_motion(false);
    ui.invoke_skip_intro();
    let joined = Rc::new(RefCell::new(0));
    let dismissed = Rc::new(RefCell::new(0));
    let j = joined.clone();
    let d = dismissed.clone();
    let app = ui.global::<App>();
    app.on_join_fluxer(move || *j.borrow_mut() += 1);
    app.on_dismiss_fluxer_forever(move || *d.borrow_mut() += 1);
    ui.show().expect("show");

    // Clicking "Later" closes for the session without permanent callbacks.
    app.set_fluxer_open(true);
    surface.frame();
    let (lx, ly) = common::button_center(&ui, "Later");
    click(&ui, lx, ly);
    assert!(!app.get_fluxer_open());
    assert_eq!((*joined.borrow(), *dismissed.borrow()), (0, 0));

    // Pressing Escape also closes for the session only.
    app.set_fluxer_open(true);
    surface.frame();
    let esc: pengvin_gui::slint::SharedString = Key::Escape.into();
    ui.window().dispatch_event(WindowEvent::KeyPressed { text: esc.clone() });
    ui.window().dispatch_event(WindowEvent::KeyReleased { text: esc });
    assert!(!app.get_fluxer_open());
    assert_eq!((*joined.borrow(), *dismissed.borrow()), (0, 0));

    // "Never show again" and "Join Fluxer" fire their respective callbacks.
    app.set_fluxer_open(true);
    surface.frame();
    let (nx, ny) = common::button_center(&ui, "Never show again");
    click(&ui, nx, ny);
    let (jx, jy) = common::button_center(&ui, "Join Fluxer");
    click(&ui, jx, jy);
    assert_eq!((*joined.borrow(), *dismissed.borrow()), (1, 1));
}

#[test]
fn each_link_under_the_mods_list_stays_inside_the_list() {
    let surface = Offscreen::new(1280, 800).expect("offscreen window");
    let ui = AppWindow::new().expect("window");
    ui.global::<Ink>().set_motion(false);
    ui.invoke_skip_intro();
    ui.global::<App>().set_page(Page::Mods);
    let mods = ui.global::<Mods>();
    mods.set_folder("/home/player/mods".into());
    mods.set_items(ModelRc::new(VecModel::from(vec![ModEntry::default()])));
    ui.show().expect("show");
    // (whether the profile names the folder, whether it is the profile's own, the links under the list)
    let cases: [(bool, bool, &[&str]); 3] = [
        (false, false, &["Choose folder", "Run logs"]),
        (true, false, &["Change folder", "Run logs"]),
        (true, true, &["Change folder", "Stop using folder", "Run logs"]),
    ];
    // The window's usual size and its smallest, where the list is narrowest.
    for (wide, high) in [(1280, 800), (1100, 700)] {
        surface.resize(wide, high);
        for (in_profile, own, links) in cases {
            mods.set_in_profile(in_profile);
            mods.set_own_folder(own);
            surface.frame();
            // The refresh button stands at the list's right edge.
            let (x, _, width, _) = common::button_rects(&ui, "Refresh list")[0];
            for link in links {
                let (left, _, span, _) = *common::button_rects(&ui, link).first().unwrap_or_else(|| panic!("{link}: not shown"));
                assert!(left + span <= x + width + 0.5, "{wide}x{high}, own folder {own}: {link} ends at {} past the list's edge at {}", left + span, x + width);
            }
        }
    }
}

#[test]
fn the_byline_of_a_mod_with_a_banner_stands_under_the_banner() {
    let surface = Offscreen::new(1280, 800).expect("offscreen window");
    let ui = AppWindow::new().expect("window");
    ui.global::<Ink>().set_motion(false);
    ui.invoke_skip_intro();
    ui.global::<App>().set_page(Page::Mods);
    let mods = ui.global::<Mods>();
    mods.set_folder("/home/player/mods".into());
    // As wide for its height as Kerosene's own banner.
    let banner = Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(1280, 337));
    let byline = "Its author / 1.0";
    ui.show().expect("show");
    // The window's smallest size, its usual one, and a large one: the banner grows with the page.
    for (wide, high) in [(1100, 700), (1280, 800), (1920, 1080)] {
        surface.resize(wide, high);
        // Over a README the banner is lower.
        for readme in ["", "/home/player/mods/Kerosene/README.md"] {
            let entry = ModEntry {
                file: "Kerosene.so".into(),
                title: "Kerosene".into(),
                byline: byline.into(),
                readme: readme.into(),
                kerosene: true,
                settings: KeroseneSettings { banner: banner.clone(), ..Default::default() },
                ..Default::default()
            };
            mods.set_chosen(entry.clone());
            mods.set_items(ModelRc::new(VecModel::from(vec![entry])));
            surface.frame();
            let case = format!("{wide}x{high}, README {}", !readme.is_empty());
            // The list names the mod too, in a line of text; the banner is the tallest.
            let (_, top, _, height) = common::text_rects(&ui, "Kerosene")
                .into_iter()
                .max_by(|a, b| a.3.total_cmp(&b.3))
                .unwrap_or_else(|| panic!("{case}: no banner"));
            let (_, under, _, _) = *common::text_rects(&ui, byline).first().unwrap_or_else(|| panic!("{case}: no byline"));
            assert!(under >= top + height - 0.5, "{case}: the byline starts at {under}, over the banner that ends at {}", top + height);
        }
    }
}

#[test]
fn stop_using_folder_leaves_the_folder_only_once_asked_to() {
    let surface = Offscreen::new(1280, 800).expect("offscreen window");
    let ui = AppWindow::new().expect("window");
    ui.global::<Ink>().set_motion(false);
    ui.invoke_skip_intro();
    ui.global::<App>().set_page(Page::Mods);
    let mods = ui.global::<Mods>();
    mods.set_folder("/home/player/mods".into());
    mods.set_items(ModelRc::new(VecModel::from(vec![ModEntry::default()])));
    mods.set_in_profile(true);
    mods.set_own_folder(true);
    let dropped = Rc::new(RefCell::new(0));
    let count = dropped.clone();
    mods.on_drop_folder(move || *count.borrow_mut() += 1);
    ui.show().expect("show");
    // (how the question is answered, whether the folder is left)
    let answers = [("Cancel", false), ("Escape", false), ("a click beside it", false), ("Stop using it", true)];
    for (answer, leaves) in answers {
        *dropped.borrow_mut() = 0;
        surface.frame();
        let (x, y) = common::button_center(&ui, "Stop using folder");
        click(&ui, x, y);
        surface.frame();
        assert!(mods.get_drop_open(), "{answer}: Stop using folder does not ask");
        assert_eq!(*dropped.borrow(), 0, "{answer}: the folder is left before the answer");
        match answer {
            "Escape" => {
                let esc: pengvin_gui::slint::SharedString = Key::Escape.into();
                ui.window().dispatch_event(WindowEvent::KeyPressed { text: esc.clone() });
                ui.window().dispatch_event(WindowEvent::KeyReleased { text: esc });
            }
            "a click beside it" => click(&ui, 20.0, 400.0),
            label => {
                let (x, y) = common::button_center(&ui, label);
                click(&ui, x, y);
            }
        }
        assert!(!mods.get_drop_open(), "{answer}: the question stays open");
        assert_eq!(*dropped.borrow() == 1, leaves, "{answer}: left the folder {} times", dropped.borrow());
    }
}

#[test]
fn an_empty_mods_page_offers_a_folder_unless_the_config_is_unread() {
    let surface = Offscreen::new(1280, 800).expect("offscreen window");
    let ui = AppWindow::new().expect("window");
    ui.global::<Ink>().set_motion(false);
    ui.invoke_skip_intro();
    ui.global::<App>().set_page(Page::Mods);
    let mods = ui.global::<Mods>();
    ui.show().expect("show");
    // (the folder listed, whether the config could not be read, what the empty page offers, what it does not)
    let cases = [
        ("", false, "Choose folder", "Review settings"),
        ("", true, "Review settings", "Choose folder"),
        ("/home/player/gone", false, "Choose folder", "Review settings"),
    ];
    for (folder, unread, offered, not) in cases {
        mods.set_folder(folder.into());
        mods.set_problem(if folder.is_empty() { "" } else { "No such file or directory" }.into());
        mods.set_unread(unread);
        surface.frame();
        // The page beside the list: right of its refresh button, down to its links.
        let (x, top, width, _) = common::button_rects(&ui, "Refresh list")[0];
        let (_, y, _, height) = common::button_rects(&ui, "Run logs")[0];
        let beside = |label| common::button_rects(&ui, label).into_iter().any(|(left, at, _, _)| left > x + width && at > top && at < y + height);
        assert!(beside(offered), "{folder:?}, unread {unread}: {offered} is not offered");
        assert!(!beside(not), "{folder:?}, unread {unread}: {not} is offered");
    }
}
