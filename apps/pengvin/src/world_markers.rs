use pengvin_game::hooks::Function;
use pengvin_loader::detour::{DetourError, detour};
use std::sync::atomic::{AtomicUsize, Ordering};

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

type Bind = extern "win64" fn(usize, usize, usize, usize, u32, usize);

extern "win64" fn bind(
    effect: usize,
    fill: usize,
    interface: usize,
    shader: usize,
    count: u32,
    meshes: usize,
) {
    // SAFETY: detour publishes the trampoline before redirecting the entry.
    let original = unsafe { std::mem::transmute::<usize, Bind>(ORIGINAL.load(Ordering::Acquire)) };
    original(effect, fill, interface, shader, count, meshes);
    pengvin_gpu::d3d12x::bind_world_markers(fill, interface, count, meshes);
}

/// # Safety
/// The retail image at `base` has passed the hook table checks and no title thread is running.
pub unsafe fn place(base: usize, hook: Function) -> Result<(), DetourError> {
    // SAFETY: the checked prologue is five whole pushes. The effect's
    // six-argument callback binds the depth resources and returns void.
    unsafe {
        detour(
            base + hook.rva,
            hook.entry,
            hook.rip_relative,
            bind as *const () as usize,
            &ORIGINAL,
        )
    }
}
