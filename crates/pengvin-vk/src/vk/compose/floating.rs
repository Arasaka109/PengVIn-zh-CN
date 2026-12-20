use super::*;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct MarkerId {
    pub handle: usize,
    pub mesh: usize,
}

#[derive(PartialEq)]
pub struct Element {
    pub id: MarkerId,
    pub center: [f32; 2],
    pub size: [f32; 2],
}

pub struct Layout {
    pub canvas: [f32; 2],
    pub image: VkImage,
    pub elements: Vec<Element>,
}

// Present runs behind the title. Look up both endpoints by the frame number
// submitted with the planes, never by the latest draw call.
const SLOTS: usize = 6;
static HISTORY: Mutex<[Option<(u64, Arc<Layout>)>; SLOTS]> = Mutex::new([const { None }; SLOTS]);

pub fn publish(frame: u64, mut layout: Layout) {
    layout.elements.sort_unstable_by_key(|e| e.id);
    HISTORY.lock().unwrap()[frame as usize % SLOTS] = Some((frame, Arc::new(layout)));
}

pub(super) fn motion(
    frame: u64,
    image: VkImage,
    placed: &Placed,
    extent: VkExtent2D,
) -> Option<Motion> {
    let history = HISTORY.lock().unwrap();
    let get = |n: u64| {
        let (tag, layout) = history[n as usize % SLOTS].as_ref()?;
        (*tag == n).then(|| Arc::clone(layout))
    };
    let (previous, current) = (get(frame.checked_sub(1)?)?, get(frame)?);
    drop(history);
    if current.image != image {
        return None;
    }
    Motion::between(&previous, &current, placed, extent)
}

impl Layout {
    fn marker(&self, id: MarkerId) -> Option<&Element> {
        let start = self.elements.partition_point(|e| e.id < id);
        let mut matches = self.elements[start..].iter().take_while(|e| e.id == id);
        // Repeated passes can share a transform. Two distinct positions
        // for the same instance in one image are ambiguous.
        let first = matches.next()?;
        matches.all(|e| e == first).then_some(first)
    }
}

#[derive(Clone, Copy)]
struct Rect(i32, i32, i32, i32);

impl Rect {
    fn valid(self) -> bool {
        self.0 < self.2 && self.1 < self.3
    }

    fn intersect(self, other: Self) -> Option<Self> {
        let r = Self(
            self.0.max(other.0),
            self.1.max(other.1),
            self.2.min(other.2),
            self.3.min(other.3),
        );
        r.valid().then_some(r)
    }

    fn scissor(self) -> VkRect2D {
        VkRect2D {
            offset: VkOffset2D {
                x: self.0,
                y: self.1,
            },
            extent: VkExtent2D {
                width: (self.2 - self.0) as u32,
                height: (self.3 - self.1) as u32,
            },
        }
    }
}

pub(super) struct Motion {
    screen: Rect,
    fixed: Vec<Rect>,
    moving: Vec<(Rect, [f32; 2])>,
}

struct Layer {
    bounds: Rect,
    delta: Option<[f32; 2]>,
}

// The title can draw an element's fill, outline and badges separately.
// Flood through overlapping bounds so even pieces joined by a third layer
// move together. Keep the actual rectangles, including gaps between them.
fn group_layers(mut layers: &mut [Layer]) {
    while let Some(seed) = layers.iter().position(|layer| layer.delta.is_some()) {
        layers.swap(0, seed);
        let mut end = 1;
        let mut i = 0;
        while i < end {
            for j in end..layers.len() {
                if layers[i].bounds.intersect(layers[j].bounds).is_some() {
                    layers.swap(end, j);
                    end += 1;
                }
            }
            i += 1;
        }
        let (group, rest) = layers.split_at_mut(end);
        let delta = shared_motion(group);
        for layer in group {
            layer.delta = delta;
        }
        layers = rest;
    }
}

fn shared_motion(group: &[Layer]) -> Option<[f32; 2]> {
    // Anchor to the largest layer. Independently rounded transforms can
    // disagree by a fraction of an output pixel. A fixed or unmatched
    // layer, or visibly different motion, keeps the entire overlap still.
    let anchor = group
        .iter()
        .max_by_key(|layer| {
            let Rect(x0, y0, x1, y1) = layer.bounds;
            i64::from(x1 - x0) * i64::from(y1 - y0)
        })?
        .delta?;
    for layer in group {
        let [dx, dy] = layer.delta?;
        if (dx - anchor[0]).abs() > 0.5 || (dy - anchor[1]).abs() > 0.5 {
            return None;
        }
    }
    Some(anchor)
}

impl Motion {
    fn between(
        previous: &Layout,
        current: &Layout,
        placed: &Placed,
        extent: VkExtent2D,
    ) -> Option<Self> {
        if current.canvas != previous.canvas
            || !current.canvas.into_iter().all(|n| n.is_finite() && n > 0.0)
        {
            return None;
        }
        let v = placed.viewport;
        let [u0, v0, u1, v1] = placed.uv;
        if u1 <= u0 || v1 <= v0 {
            return None;
        }
        let w = v.width / (u1 - u0);
        let h = v.height / (v1 - v0);
        let [cw, ch] = current.canvas;
        let sx = w / cw;
        let sy = h / ch;
        let left = v.x - u0 * w;
        let top = v.y - v0 * h;
        let screen = Rect(0, 0, extent.width as i32, extent.height as i32);
        let mut layers = Vec::new();
        for element in &current.elements {
            let [x, y] = element.center;
            let [width, height] = element.size;
            if !x.is_finite() || !y.is_finite() || !(width > 0.0 && height > 0.0) {
                continue;
            }
            // Large panels and full-screen effects are not floating widgets.
            if width * height > cw * ch / 20.0 {
                continue;
            }
            let x0 = left + (x - width * 0.5) * sx;
            let y0 = top + (y - height * 0.5) * sy;
            let bounds = Rect(
                x0.floor() as i32,
                y0.floor() as i32,
                (x0 + width * sx).ceil() as i32,
                (y0 + height * sy).ceil() as i32,
            );
            let Some(rect) = bounds.intersect(screen) else {
                continue;
            };
            let delta = previous
                .marker(element.id)
                .filter(|_| current.marker(element.id).is_some())
                .filter(|old| {
                    (old.size[0] - width).abs() * sx <= 2.0
                        && (old.size[1] - height).abs() * sy <= 2.0
                })
                .map(|old| [(old.center[0] - x) * sx, (old.center[1] - y) * sy])
                .filter(|[dx, dy]| {
                    dx.abs() <= w * 0.25
                        && dy.abs() <= h * 0.25
                        && (dx.abs() >= 0.01 || dy.abs() >= 0.01)
                });
            layers.push(Layer {
                bounds: rect,
                delta,
            });
        }
        // Keep the draw count bounded on exceptionally dense HUDs.
        let candidates = layers.iter().filter(|layer| layer.delta.is_some()).count();
        if candidates == 0 || candidates > 64 {
            return None;
        }
        group_layers(&mut layers);
        let mut motion = Self {
            screen,
            fixed: vec![screen],
            moving: Vec::new(),
        };
        let mut rest = Vec::new();
        for Layer { bounds, delta } in layers {
            let Some(offset) = delta else { continue };
            // Remove each moving region exactly once, including where two
            // widgets moving together share translucent pixels.
            for rect in motion.fixed.drain(..) {
                let Some(cut) = rect.intersect(bounds) else {
                    rest.push(rect);
                    continue;
                };
                motion.moving.push((cut, offset));
                rest.extend(
                    [
                        Rect(rect.0, rect.1, rect.2, cut.1),
                        Rect(rect.0, cut.3, rect.2, rect.3),
                        Rect(rect.0, cut.1, cut.0, cut.3),
                        Rect(cut.2, cut.1, rect.2, cut.3),
                    ]
                    .into_iter()
                    .filter(|r| r.valid()),
                );
            }
            std::mem::swap(&mut rest, &mut motion.fixed);
            if motion.fixed.len() + motion.moving.len() > 256 {
                return None;
            }
        }
        (!motion.moving.is_empty()).then_some(motion)
    }

    pub(super) fn draw(
        &self,
        composer: &Composer,
        cmd: VkCommandBuffer,
        onto: usize,
        plane: &Plane,
        placed: &Placed,
        remaining: f32,
    ) {
        let scissor =
            |r: Rect| unsafe { (composer.ctx.dev.cmd_set_scissor)(cmd, 0, 1, &r.scissor()) };
        for &rect in &self.fixed {
            scissor(rect);
            composer.draw_plane(cmd, onto, true, plane, placed);
        }
        for &(r, delta) in &self.moving {
            let shift = delta.map(|d| d * remaining);
            let [dx, dy] = shift.map(|d| d.round() as i32);
            let Some(dest) = Rect(r.0 + dx, r.1 + dy, r.2 + dx, r.3 + dy).intersect(self.screen)
            else {
                continue;
            };
            let mut shifted = *placed;
            shifted.viewport.x += shift[0];
            shifted.viewport.y += shift[1];
            scissor(dest);
            composer.draw_plane(cmd, onto, true, plane, &shifted);
        }
        scissor(self.screen);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_markers_can_swap_places_without_swapping_tracks() {
        let marker = |handle, mesh, x| Element {
            id: MarkerId { handle, mesh },
            center: [x, 36.0],
            size: [8.0, 8.0],
        };
        let layout = |elements| Layout {
            canvas: [128.0, 72.0],
            image: 1,
            elements,
        };
        let previous = layout(vec![
            marker(1, 7, 24.0),
            marker(2, 7, 44.0),
            marker(3, 7, 68.0),
            marker(4, 7, 96.0),
            marker(4, 7, 99.0),
        ]);
        let current = layout(vec![
            marker(1, 7, 44.0),
            marker(2, 7, 24.0),
            marker(3, 8, 80.0),  // recycled handle
            marker(4, 7, 110.0), // ambiguous previous position
        ]);
        let extent = VkExtent2D {
            width: 128,
            height: 72,
        };
        let shape = Shape {
            width: 128,
            height: 72,
            source: None,
            placement: None,
        };
        let placed = place(&[shape], extent)[0].unwrap();

        let motion = Motion::between(&previous, &current, &placed, extent).unwrap();
        let mut offsets: Vec<_> = motion
            .moving
            .iter()
            .map(|(r, delta)| (r.0, *delta))
            .collect();
        offsets.sort_by_key(|(x, _)| *x);
        assert_eq!(offsets, [(20, [20.0, 0.0]), (40, [-20.0, 0.0])]);
    }

    #[test]
    fn a_conflicting_layer_stops_the_whole_connected_group_but_not_its_neighbour() {
        let movement = Some([6.0, -2.0]);
        let layer = |x, delta| Layer {
            bounds: Rect(x, 0, x + 10, 10),
            delta,
        };
        for (end, expected) in [
            (Some([6.05, -2.01]), movement),
            (Some([-6.0, -2.0]), None),
            (None, None),
        ] {
            // The largest layer bridges the two ends. The neighbour only touches an edge.
            let mut layers = [
                layer(0, movement),
                layer(16, end),
                layer(26, movement),
                Layer {
                    bounds: Rect(8, 0, 20, 10),
                    delta: movement,
                },
            ];
            group_layers(&mut layers);
            for layer in layers {
                let want = if layer.bounds.0 == 26 {
                    movement
                } else {
                    expected
                };
                assert_eq!(layer.delta, want, "x={} end={end:?}", layer.bounds.0);
            }
        }
    }
}
