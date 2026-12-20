use super::backend::{NativeImageHandle, PresentPlane, VkViewport};
use super::descriptors::native::decode_vsharp_range;
use super::pipeline::PipelineState;
use crate::vk::compose::{
    Space,
    floating::{self, Element, Layout, MarkerId},
};
use pengvin_linux::title::read;
use pengvin_probe::Mutex;
use std::cell::Cell;

#[derive(Clone, Copy)]
struct Marker {
    frame: u64,
    id: MarkerId,
    textures: usize,
    rows: [f32; 8],
}

// The title binds the depth effect immediately before issuing the indexed
// draw on this thread. Only the draw knows the destination image and viewport.
thread_local! {
    static MARKER: Cell<Option<Marker>> = const { Cell::new(None) };
}

pub fn bind_world_markers(fill: usize, interface: usize, count: u32, meshes: usize) {
    if !crate::frame_generation_running() {
        return;
    }
    MARKER.set(Marker::capture(fill, interface, count, meshes));
}

impl Marker {
    fn capture(fill: usize, interface: usize, count: u32, meshes: usize) -> Option<Self> {
        // A batched draw has multiple transforms. Never assign the first
        // instance's motion to the whole batch.
        if count != 1 {
            return None;
        }
        let [handle, mesh] = read::<[usize; 2]>(meshes)?;
        if handle == 0 || mesh == 0 {
            return None;
        }
        // The effect selects a shader by fill type, then binds two depth
        // textures after the fill's zero, one or two textures.
        let textures = match read::<u32>(fill.checked_add(0x10)?)? {
            3 | 4 => 2,
            5 | 6 => 3,
            9 | 10 => 4,
            _ => return None,
        };
        // Scaleform has already combined the mesh, instance and viewport
        // matrices in the shader interface. Copy before the next bind.
        let rows = read(interface.checked_add(0x88)?)?;
        Some(Self {
            frame: crate::frame::current(),
            id: MarkerId { handle, mesh },
            textures,
            rows,
        })
    }

    fn submitted(self, table: usize, frame: u64, viewport: VkViewport) -> Option<Element> {
        // A skipped draw must not tag the next HUD element. Require the
        // exact projected transform in the command's constant buffer.
        if self.frame != frame || table == 0 || transform(table, self.textures, None)? != self.rows
        {
            return None;
        }
        let (center, size) = bounds(viewport, self.rows);
        if !center.into_iter().chain(size).all(f32::is_finite) || size[0] <= 2.0 || size[1] <= 2.0 {
            return None;
        }
        Some(Element {
            id: self.id,
            center,
            size,
        })
    }
}

// The title draws into the next UI image while the previous one is being
// presented. Keep the draw constants with their render target until PresentX.
struct Batch {
    image: u64,
    frame: u64,
    elements: Vec<Element>,
}

static BATCHES: Mutex<Vec<Batch>> = Mutex::new(Vec::new());

pub(super) fn present(planes: &[PresentPlane], frame: u64) {
    let [first, second] = planes else { return };
    let ui = if second.space == Space::Pq {
        first
    } else {
        second
    };
    let Some(image) = &ui.image else { return };
    if let Some(elements) = take(&mut BATCHES.lock().unwrap(), image.image, frame) {
        let canvas = [image.desc.width as f32, image.desc.height as f32];
        floating::publish(
            frame,
            Layout {
                image: image.image,
                canvas,
                elements,
            },
        );
    }
}

fn take(batches: &mut Vec<Batch>, image: u64, frame: u64) -> Option<Vec<Element>> {
    batches.retain(|b| frame.saturating_sub(b.frame) <= 1);
    let index = batches
        .iter()
        .position(|b| b.image == image && b.frame <= frame)?;
    Some(batches.swap_remove(index).elements)
}

// Only screen-space HUD draws can be inset on ultrawide displays.
// These shader layouts do not participate in marker tracking.
pub(super) fn hud_offset(
    pso: &PipelineState,
    image: NativeImageHandle,
    viewport: VkViewport,
    table: u32,
    vertex: [u32; 4],
) -> Option<i32> {
    if table == 0
        || viewport.x != 0.0
        || viewport.width != image.width as f32
        || viewport.height.abs() != image.height as f32
    {
        return None;
    }
    let (_, shader, _) = pso.graphics_programs()?.first()?;
    let (textures, batch_rows) = match (shader.program_id(), vertex[1] >> 16) {
        (0x0e08_8a3f, 12) => (1, None),
        (0x417d_49da, 16) => (0, None),
        (0xd851_6a29, 16) => (0, Some(96)),
        (0x1b9c_2eb1, 12) => (0, Some(48)),
        _ => return None,
    };
    let dx = crate::frame::hud_inset(image.width, image.height)?;
    let rows = transform(table as usize, textures, batch_rows)?;
    let (center, size) = bounds(viewport, rows);
    if !center.into_iter().chain(size).all(f32::is_finite) {
        return None;
    }
    let edge = 0.0..viewport.height.abs() * (4.0 / 9.0);
    if edge.contains(&center[0]) {
        Some(dx)
    } else if edge.contains(&(viewport.width - center[0])) {
        Some(-dx)
    } else {
        None
    }
}

pub(super) fn track_marker(image: NativeImageHandle, viewport: VkViewport, table: u32) {
    let Some(marker) = MARKER.take() else { return };
    let frame = crate::frame::current();
    let Some(element) = marker.submitted(table as usize, frame, viewport) else {
        return;
    };
    let mut batches = BATCHES.lock().unwrap();
    if let Some(batch) = batches.iter_mut().find(|b| b.image == image.image) {
        if frame.saturating_sub(batch.frame) > 1 {
            batch.elements.clear();
        }
        batch.frame = frame;
        if batch.elements.len() < 512 {
            batch.elements.push(element);
        }
    } else if batches.len() < 8 {
        batches.push(Batch {
            image: image.image,
            frame,
            elements: vec![element],
        });
    }
}

fn transform(table: usize, textures: usize, batch_rows: Option<u32>) -> Option<[f32; 8]> {
    // Scaleform's packed shapes use a colour transform followed by two
    // clip-space rows. The texture descriptors precede the constant buffer.
    let cb = read::<[u32; 4]>(table + textures * 32)?;
    let valid_rows = batch_rows.map_or(matches!(cb[2], 4 | 6), |rows| cb[2] == rows);
    if cb[3] != 0x2403c || !valid_rows {
        return None;
    }
    let (address, _, 16) = decode_vsharp_range(cb)? else {
        return None;
    };
    read(address as usize + 32)
}

fn bounds(v: VkViewport, m: [f32; 8]) -> ([f32; 2], [f32; 2]) {
    // The local shape spans -32765..32764. Include the filtered edge.
    let axis = |start: f32, span: f32, a: f32, b: f32, translation: f32| {
        let center = start + (1.0 + translation) * span * 0.5;
        let size = (a.abs() + b.abs()) * span.abs() * 32765.0 + 2.0;
        (center, size)
    };
    let (x, w) = axis(v.x, v.width, m[0], m[1], m[3]);
    let (y, h) = axis(v.y, v.height, m[4], m[5], m[7]);
    ([x, y], [w, h])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marker_bind_only_tags_its_own_projected_draw() {
        use pengvin_linux::mem::{self, Access, Owner, PAGE, Place};
        use pengvin_linux::title::write;

        let place = Place::Within {
            lowest: mem::SPACE.start,
            highest: 1 << 32,
        };
        let fill = mem::reserve(place, PAGE, PAGE, Owner::Title).unwrap();
        mem::commit(fill, PAGE, Access::ReadWrite).unwrap();
        let (interface, meshes, table, constants) = (fill + 64, fill + 256, fill + 320, fill + 448);
        // Textured fill with sampler mode 0x101, followed by the two depth textures.
        write(fill + 0x10, 6u32).unwrap();
        write(fill + 0x18, 0x101u16).unwrap();
        write(meshes, [0xD_1234_5678usize, 0xD_5678_1234]).unwrap();
        let descriptor = [constants as u32, 0x10_0000, 6, 0x2403c];
        write(table + 96, descriptor).unwrap();
        let rows = [4.1e-7f32, 0.0, 0.0, -0.435, 0.0, -7.3e-7, 0.0, 0.039];
        write(interface + 0x88, rows).unwrap();
        write(constants + 32, rows).unwrap();

        let marker = Marker::capture(fill, interface, 1, meshes).unwrap();
        let viewport = VkViewport {
            width: 3840.0,
            height: 2160.0,
            ..Default::default()
        };
        let matched = marker.submitted(table, marker.frame, viewport);
        let stale = marker.submitted(table, marker.frame + 1, viewport);
        write(constants + 44, 0.125f32).unwrap();
        let unrelated = marker.submitted(table, marker.frame, viewport);
        let batch = Marker::capture(fill, interface, 2, meshes);
        mem::release(fill).unwrap();

        assert_eq!(
            matched.unwrap().id,
            MarkerId {
                handle: 0xD_1234_5678,
                mesh: 0xD_5678_1234
            }
        );
        assert!(stale.is_none() && unrelated.is_none() && batch.is_none());
    }

    #[test]
    fn present_takes_the_draw_for_its_image_even_when_the_next_hud_is_ready() {
        let batch = |image, frame| Batch {
            image,
            frame,
            elements: Vec::new(),
        };
        let mut batches = vec![batch(10, 7), batch(20, 8), batch(30, 6)];
        assert!(take(&mut batches, 10, 8).is_some());
        assert!(take(&mut batches, 10, 8).is_none());
        assert!(
            take(&mut batches, 30, 8).is_none(),
            "discard old image contents"
        );
        assert!(take(&mut batches, 20, 9).is_some());
    }

    #[test]
    fn marker_transform_maps_to_the_ui_target_with_a_flipped_viewport() {
        let viewport = VkViewport {
            y: 2160.0,
            width: 3840.0,
            height: -2160.0,
            ..Default::default()
        };
        // One marker from a 4K camera pan, before rasterisation.
        let rows = [
            4.145017e-7,
            -1.4043938e-14,
            0.0,
            -0.43518218,
            0.0,
            -7.368919e-7,
            0.0,
            0.038749967,
        ];
        let (center, size) = bounds(viewport, rows);
        assert!((center[0] - 1084.45).abs() < 0.01 && (center[1] - 1038.15).abs() < 0.01);
        assert!(size.into_iter().all(|px| (54.0..54.3).contains(&px)));
    }
}
