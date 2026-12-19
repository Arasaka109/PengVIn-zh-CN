mod common;
use common::*;

use cac_core::{Catalog, Gender};

#[test]
fn the_section_camera_takes_the_stage_drag_wheel_and_middle_click() {
    let mut r = Rig::on(start_app(Catalog::from_tsv(CLOTHES).unwrap(), &[6], Gender::Female), 1920, 1080);
    r.step(|_| {});
    let p = r.app.stage_point();
    r.mouse = Some(p);
    r.step(|i| i.wheel = 1.0);
    assert!(r.app.take_section_cam_input().is_empty(), "off, the stage moves no camera");
    r.app.set_section_cam(true);
    r.step(|i| i.mouse_down = true);
    r.mouse = Some((p.0 + 120.0, p.1));
    r.step(|i| i.mouse_down = true);
    r.step(|_| {});
    assert!(r.app.take_section_cam_input().dyaw < 0.0, "a drag to the right turns the camera");
    r.step(|i| i.wheel = 1.0);
    assert!(r.app.take_section_cam_input().zoom > 1.0, "the wheel zooms out");
    r.step(|i| i.middle_click = true);
    assert!(r.app.take_section_cam_input().reset);
    assert!(r.app.take_section_cam_input().is_empty());
    r.app.set_section_cam(false);
    r.step(|i| i.wheel = 1.0);
    assert!(r.app.take_section_cam_input().is_empty());
}
