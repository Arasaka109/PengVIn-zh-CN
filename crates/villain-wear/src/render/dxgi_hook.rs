//! PengVIn Vulkan overlay bridge for Villain Wear (replaces DXGI/D3D12 Present hook).

use std::sync::{Arc, Mutex};

use cac_render::Reader;
use pengvin_gpu::ExternalFrame;

use super::d3d12::Mode;

#[derive(Debug, Default)]
pub struct InstallReport {
    pub iat_create1: Option<usize>,
    pub iat_create2: Option<usize>,
    pub iat_owners: Vec<String>,
    pub probe_factory_hooked: bool,
}

struct State {
    mode: Mode,
    reader: Reader,
    last_gen: u64,
    cached: Option<(u32, u32, u64, Arc<[u8]>)>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn provide_frame(w: u32, h: u32) -> Option<ExternalFrame> {
    let mut g = STATE.try_lock().ok()?;
    let st = g.as_mut()?;
    st.reader.report_target(w, h);
    // the menu, or a passive image shown with the menu closed (the mask vignette: Presenter::show_image sets visible)
    if !crate::input::hooks::studio_open() && !st.reader.visible() {
        let _ = st.reader.acquire();
        st.cached = None;
        return None;
    }
    match st.mode {
        Mode::Off => {
            st.cached = None;
            return None;
        }
        Mode::SolidRect { .. } => return None,
        Mode::Canvas => {}
    }
    if let Some(frame) = st.reader.acquire() {
        let generation = st.last_gen.wrapping_add(1);
        st.last_gen = generation;
        let pixels = Arc::clone(frame.pixels_arc);
        st.cached = Some((frame.w, frame.h, generation, pixels));
    }
    let (fw, fh, generation, ref rgba) = *st.cached.as_ref()?;
    if fw == 0 || fh == 0 {
        return None;
    }
    Some(ExternalFrame {
        width: fw,
        height: fh,
        generation,
        rgba_premul: Arc::clone(rgba),
        placement: [0.0, 0.0, 1.0, 1.0],
    })
}

pub fn set_mode(mode: Mode) {
    if let Ok(mut g) = STATE.lock() {
        if let Some(st) = g.as_mut() {
            st.mode = mode;
        }
    }
}

pub fn install(mode: Mode, reader: Reader) -> Result<InstallReport, String> {
    if let Ok(mut g) = STATE.lock() {
        *g = Some(State { mode, reader, last_gen: 0, cached: None });
    }
    pengvin_gpu::set_external_overlay_provider(provide_frame);
    Ok(InstallReport::default())
}

pub fn uninstall() {
    if let Ok(mut g) = STATE.lock() {
        *g = None;
    }
}
