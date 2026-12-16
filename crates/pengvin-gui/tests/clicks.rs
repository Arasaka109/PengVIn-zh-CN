//! One click on a control acts on it, once the launcher shows and while the opening still plays: nothing laid
//! over the window takes the first click for itself (the opening's window-wide key catcher once did, so every
//! control needed two). A click or a key during the opening also ends it.

use std::cell::RefCell;
use std::rc::Rc;

use pengvin_gui::slint::platform::{Key, PointerEventButton, WindowEvent};
use pengvin_gui::slint::{ComponentHandle, LogicalPosition, ModelRc, StyledText, VecModel};
use pengvin_gui::{App, AppWindow, BlockKind, Ink, ModEntry, Mods, Offscreen, Page, ReadmeBlock};

fn click(ui: &AppWindow, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    let window = ui.window();
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    window.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
}

#[test]
fn one_click_on_each_tab_opens_its_page_after_the_opening() {
    let _surface = Offscreen::new(1280, 800).expect("offscreen window");
    let ui = AppWindow::new().expect("window");
    // The header's tabs, left-aligned and fixed in size, at y = 32 in a 1280-wide window.
    let tabs = [(250.0, Page::Benchmark), (372.0, Page::Experiments), (465.0, Page::Settings), (182.0, Page::Home)];
    let opened = Rc::new(RefCell::new(Vec::new()));
    let seen = opened.clone();
    ui.global::<App>().on_navigate(move |page| seen.borrow_mut().push(page));
    ui.show().expect("show");

    // Without motion the opening ends as it starts, as when the launcher has shown itself.
    ui.global::<Ink>().set_motion(false);
    ui.invoke_play_intro();
    for (x, _) in tabs {
        click(&ui, x, 32.0);
    }

    let expected: Vec<Page> = tabs.iter().map(|(_, page)| *page).collect();
    assert_eq!(*opened.borrow(), expected, "each tab must open on its first click");
}

#[test]
fn a_click_during_the_opening_acts_and_ends_it() {
    let _surface = Offscreen::new(1280, 800).expect("offscreen window");
    let ui = AppWindow::new().expect("window");
    let opened = Rc::new(RefCell::new(Vec::new()));
    let seen = opened.clone();
    ui.global::<App>().on_navigate(move |page| seen.borrow_mut().push(page));
    ui.show().expect("show");

    // With motion the opening has only begun when the click comes.
    ui.invoke_play_intro();
    assert!(!ui.get_intro_over(), "the opening plays");
    click(&ui, 465.0, 32.0);

    assert_eq!(*opened.borrow(), vec![Page::Settings], "the tab must open on the first click");
    assert!(ui.get_intro_over(), "the click must end the opening");
}

#[test]
fn a_click_on_the_page_or_a_key_ends_the_opening() {
    let _surface = Offscreen::new(1280, 800).expect("offscreen window");
    let ui = AppWindow::new().expect("window");
    ui.show().expect("show");
    ui.invoke_play_intro();
    // An empty spot of the page, right of the tabs.
    click(&ui, 900.0, 32.0);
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
    // Play, off while nothing is ready, on Home's left at y = 269.
    assert!(!ui.global::<App>().get_ready());
    click(&ui, 100.0, 269.0);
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
    click(&ui, 100.0, 269.0);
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
    let text = StyledText::from_markdown(&format!("[{}](<https://example.com>)", "link ".repeat(300).trim())).unwrap();
    let block = ReadmeBlock { kind: BlockKind::Paragraph, text, ..Default::default() };
    mods.set_readme(ModelRc::new(VecModel::from(vec![block])));
    let opened = Rc::new(RefCell::new(Vec::new()));
    let seen = opened.clone();
    mods.on_open_link(move |link| seen.borrow_mut().push(link.to_string()));
    ui.show().expect("show");
    surface.frame();

    // Its last line in view, above the card's foot.
    for _ in 0..2 {
        click(&ui, 700.0, 590.0);
    }

    assert_eq!(*opened.borrow(), ["https://example.com", "https://example.com"]);
}
