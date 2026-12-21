#![allow(dead_code)]

use i_slint_core::accessibility::AccessibleStringProperty;
use i_slint_core::item_tree::ItemRc;
use i_slint_core::items::AccessibleRole;
use i_slint_core::window::WindowInner;
use pengvin_gui::AppWindow;
use pengvin_gui::slint::ComponentHandle;

fn walk(item: &ItemRc, visit: &mut impl FnMut(&ItemRc) -> bool) -> bool {
    if !visit(item) {
        return false;
    }
    let mut child = item.first_child();
    while let Some(c) = child {
        if !walk(&c, visit) {
            return false;
        }
        child = c.next_sibling();
    }
    true
}

fn root_item(ui: &AppWindow) -> ItemRc {
    ItemRc::new(WindowInner::from_pub(ui.window()).component(), 0)
}

/// Header tab rectangles as `(label, x, width)` in window coordinates.
pub fn tab_rects(ui: &AppWindow) -> Vec<(String, f32, f32)> {
    let mut out = Vec::new();
    walk(&root_item(ui), &mut |item| {
        if item.accessible_role() == AccessibleRole::Tab
            && let Some(label) = item.accessible_string_property(AccessibleStringProperty::Label)
        {
            let g = item.geometry();
            let o = item.map_to_window(g.origin);
            if g.size.width > 0.0 && o.y < 64.0 {
                out.push((label.to_string(), o.x, g.size.width));
            }
        }
        true
    });
    out
}

pub fn tab_center(ui: &AppWindow, label: &str) -> (f32, f32) {
    let mut hit = None;
    walk(&root_item(ui), &mut |item| {
        if item.accessible_role() == AccessibleRole::Tab
            && item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label)
        {
            let g = item.geometry();
            if g.size.width > 0.0 && g.size.height > 0.0 {
                let o = item.map_to_window(g.origin);
                hit = Some((o.x + g.size.width / 2.0, o.y + g.size.height / 2.0));
                return false;
            }
        }
        true
    });
    hit.unwrap_or_else(|| panic!("missing tab {label}"))
}

pub fn button_center(ui: &AppWindow, label: &str) -> (f32, f32) {
    let mut hit = None;
    walk(&root_item(ui), &mut |item| {
        if item.accessible_role() == AccessibleRole::Button
            && item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label)
        {
            let g = item.geometry();
            if g.size.width > 0.0 && g.size.height > 0.0 {
                let o = item.map_to_window(g.origin);
                hit = Some((o.x + g.size.width / 2.0, o.y + g.size.height / 2.0));
                return false;
            }
        }
        true
    });
    hit.unwrap_or_else(|| panic!("missing button {label}"))
}

/// The text field with this label, as its centre in window coordinates.
pub fn field_center(ui: &AppWindow, label: &str) -> (f32, f32) {
    let mut hit = None;
    walk(&root_item(ui), &mut |item| {
        if item.accessible_role() == AccessibleRole::TextInput
            && item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label)
        {
            let g = item.geometry();
            if g.size.width > 0.0 && g.size.height > 0.0 {
                let o = item.map_to_window(g.origin);
                hit = Some((o.x + g.size.width / 2.0, o.y + g.size.height / 2.0));
                return false;
            }
        }
        true
    });
    hit.unwrap_or_else(|| panic!("missing field {label}"))
}

/// How many text fields with this label are shown.
pub fn field_count(ui: &AppWindow, label: &str) -> usize {
    let mut count = 0;
    walk(&root_item(ui), &mut |item| {
        if item.accessible_role() == AccessibleRole::TextInput
            && item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label)
            && item.geometry().size.width > 0.0
        {
            count += 1;
        }
        true
    });
    count
}

/// Whether the button with this label takes clicks.
pub fn button_enabled(ui: &AppWindow, label: &str) -> bool {
    let mut enabled = None;
    walk(&root_item(ui), &mut |item| {
        if item.accessible_role() == AccessibleRole::Button
            && item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label)
            && item.geometry().size.width > 0.0
        {
            enabled = Some(item.accessible_string_property(AccessibleStringProperty::Enabled).as_deref() != Some("false"));
            return false;
        }
        true
    });
    enabled.unwrap_or_else(|| panic!("missing button {label}"))
}

pub fn log_body_rect(ui: &AppWindow) -> (f32, f32, f32, f32) {
    let mut best: Option<(f32, f32, f32, f32)> = None;
    walk(&root_item(ui), &mut |item| {
        if item.accessible_role() == AccessibleRole::TextInput {
            let g = item.geometry();
            if g.size.width > 100.0 && g.size.height > 30.0 {
                let o = item.map_to_window(g.origin);
                if best.is_none_or(|b| g.size.height > b.3) {
                    best = Some((o.x, o.y, g.size.width, g.size.height));
                }
            }
        }
        true
    });
    best.expect("missing log body TextInput")
}

/// Each button with this label as `(x, y, width, height)` in window coordinates, in the order the window holds them.
pub fn button_rects(ui: &AppWindow, label: &str) -> Vec<(f32, f32, f32, f32)> {
    let mut out = Vec::new();
    walk(&root_item(ui), &mut |item| {
        if item.accessible_role() == AccessibleRole::Button
            && item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label)
        {
            let g = item.geometry();
            if g.size.width > 0.0 && g.size.height > 0.0 {
                let o = item.map_to_window(g.origin);
                out.push((o.x, o.y, g.size.width, g.size.height));
            }
        }
        true
    });
    out
}

/// Whether each button with this label is marked as the chosen one, in the order the window holds them.
pub fn selected(ui: &AppWindow, label: &str) -> Vec<bool> {
    let mut out = Vec::new();
    walk(&root_item(ui), &mut |item| {
        if item.accessible_role() == AccessibleRole::Button
            && item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label)
            && item.geometry().size.width > 0.0
        {
            out.push(item.accessible_string_property(AccessibleStringProperty::ItemSelected).as_deref() == Some("true"));
        }
        true
    });
    out
}

/// Each text (or picture read as text) with this label as `(x, y, width, height)` in window coordinates.
pub fn text_rects(ui: &AppWindow, label: &str) -> Vec<(f32, f32, f32, f32)> {
    let mut out = Vec::new();
    walk(&root_item(ui), &mut |item| {
        if item.accessible_role() == AccessibleRole::Text
            && item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label)
        {
            let g = item.geometry();
            if g.size.width > 0.0 && g.size.height > 0.0 {
                let o = item.map_to_window(g.origin);
                out.push((o.x, o.y, g.size.width, g.size.height));
            }
        }
        true
    });
    out
}

/// Each item with this role in the popup on top, if one is open, as `(label, x, y, width, height)` in window
/// coordinates. Rows a list has scrolled away keep their place outside the list's own rectangle.
pub fn popup_items(ui: &AppWindow, role: AccessibleRole) -> Vec<(String, f32, f32, f32, f32)> {
    use i_slint_core::window::PopupWindowLocation;
    let window = WindowInner::from_pub(ui.window());
    let popups = window.active_popups();
    let Some(popup) = popups.last() else {
        return Vec::new();
    };
    let at = match &popup.location {
        PopupWindowLocation::ChildWindow(at) => *at,
        PopupWindowLocation::TopLevel(_) => panic!("an offscreen window draws its popups inside itself"),
    };
    let tree = popup.component.clone();
    let mut out = Vec::new();
    walk(&ItemRc::new_root(tree.clone()), &mut |item| {
        if item.accessible_role() == role {
            let g = item.geometry();
            let o = item.map_to_item_tree(g.origin, &tree);
            let label = item.accessible_string_property(AccessibleStringProperty::Label).unwrap_or_default();
            out.push((label.to_string(), at.x + o.x, at.y + o.y, g.size.width, g.size.height));
        }
        true
    });
    out
}

/// The center of the control with this role and label in the window, outside any popup.
pub fn center_of(ui: &AppWindow, role: AccessibleRole, label: &str) -> (f32, f32) {
    let mut hit = None;
    walk(&root_item(ui), &mut |item| {
        if item.accessible_role() == role
            && item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label)
            && item.geometry().size.width > 0.0
        {
            let g = item.geometry();
            let o = item.map_to_window(g.origin);
            hit = Some((o.x + g.size.width / 2.0, o.y + g.size.height / 2.0));
            return false;
        }
        true
    });
    hit.unwrap_or_else(|| panic!("missing {role:?} {label}"))
}

/// The center of the dropdown showing this value in the window, outside any popup.
pub fn combobox_center(ui: &AppWindow, value: &str) -> (f32, f32) {
    let mut hit = None;
    walk(&root_item(ui), &mut |item| {
        if item.accessible_role() == AccessibleRole::Combobox
            && item.accessible_string_property(AccessibleStringProperty::Value).as_deref() == Some(value)
            && item.geometry().size.width > 0.0
        {
            let g = item.geometry();
            let o = item.map_to_window(g.origin);
            hit = Some((o.x + g.size.width / 2.0, o.y + g.size.height / 2.0));
            return false;
        }
        true
    });
    hit.unwrap_or_else(|| panic!("missing dropdown showing {value}"))
}
