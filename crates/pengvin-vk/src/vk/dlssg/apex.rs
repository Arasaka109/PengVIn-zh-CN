use super::*;
use pengvin_win32::vk_thunk;
use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::mem::offset_of;
use std::path::Path;
use std::ptr::{null, null_mut};

pub const DLL: &str = "anr.dll";
pub const PROVIDER: &str = "anr-sdk-windows-x64-0.2.0/bin";
pub const SHA: &str = "0faa2e94de14fb200ca7e30bff7765d2bb9b44dc79099d47a71b9a5f5a67937a";

pub fn verify(image: &[u8]) -> bool {
    sha256(image) == SHA
}

pub fn has_models(dir: &Path) -> bool {
    [
        "path_table.json",
        "size_table.json",
        "adapters/pack.nrx",
        "bridge/pack.nrx",
        "kernels/pack.nrx",
        "kernels-portable/pack.nrx",
    ]
    .iter()
    .all(|name| dir.join(name).is_file())
        && ["portable", "packed", "coopmat", "portable-linalg"]
            .iter()
            .all(|path| {
                ["srgb8", "pq10", "scrgb16"].iter().all(|color| {
                    dir.join(format!("programs/fg-lite-any-{path}-{color}/pack.nrx"))
                        .is_file()
                })
            })
        && ["cuda", "e4m3-khr", "e4m3-khr-k32", "linalg", "xmx", "xmx8"]
            .iter()
            .all(|path| {
                dir.join(format!("programs/sr-anr-sr-{path}-any/pack.nrx"))
                    .is_file()
                    && dir
                        .join(format!("programs/rr-anr-rr-{path}-any/pack.nrx"))
                        .is_file()
            })
}

const ANR_API_VERSION: u32 = 1 << 22;
const ANR_RESULT_SUCCESS: i32 = 0;

const ANR_FEATURE_SR: u32 = 1;
const ANR_FEATURE_RR: u32 = 2;
const ANR_FEATURE_FG: u32 = 3;

const ANR_BACKEND_VULKAN: u32 = 2;

const ANR_RESOURCE_NONE: u32 = 0;
const ANR_RESOURCE_VULKAN_IMAGE: u32 = 3;
const ANR_RESOURCE_VULKAN_BUFFER: u32 = 4;

const ANR_TRANSFER_AUTO: u32 = 0;
const ANR_TRANSFER_SRGB: u32 = 1;
const ANR_TRANSFER_PQ: u32 = 2;

const ANR_LOG_ERROR: u32 = 1;
const ANR_LOG_WARN: u32 = 2;
const ANR_LOG_INFO: u32 = 3;

pub const ANR_FLAG_IS_HDR: u32 = 1 << 0;
pub const ANR_FLAG_MV_LOW_RES: u32 = 1 << 1;
pub const ANR_FLAG_MV_JITTERED: u32 = 1 << 2;
pub const ANR_FLAG_DEPTH_INVERTED: u32 = 1 << 3;
pub const ANR_FLAG_DEPTH_INFINITE: u32 = 1 << 4;
pub const ANR_FLAG_AUTO_EXPOSURE: u32 = 1 << 6;
pub const ANR_FLAG_DYNAMIC_RES: u32 = 1 << 8;
pub const ANR_FLAG_DISABLE_AUTO_HUD: u32 = 1 << 11;
pub const ANR_FLAG_ROUGHNESS_PERCEPTUAL: u32 = 1 << 13;

pub const ANR_ROUGHNESS_PACKED: u32 = 1;
const ANR_MODEL_SIZE_LARGE: u32 = 1;

const ANR_VK_FLAG_COOPERATIVE_MATRIX_ENABLED: u32 = 1 << 0;
const ANR_VK_FLAG_FLOAT8_ENABLED: u32 = 1 << 2;
const ANR_VK_FLAG_CUDA_LAUNCH_ENABLED: u32 = 1 << 3;
const ANR_VK_FLAG_PUSH_DESCRIPTOR_ENABLED: u32 = 1 << 4;
const ANR_VK_FLAG_STORAGE_8BIT_ENABLED: u32 = 1 << 7;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AnrExtent2D {
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AnrOffset2D {
    pub x: u32,
    pub y: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AnrRect2D {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AnrFloat2 {
    pub x: f32,
    pub y: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AnrFloat3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AnrFloat4x4 {
    pub m: [f32; 16],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AnrResource {
    pub kind: u32,
    pub native_format: u32,
    pub native_handle: *mut c_void,
    pub native_handle_u64: u64,
    pub native_view_u64: u64,
    pub width: u32,
    pub height: u32,
    pub mip_level: u32,
    pub array_layer: u32,
    pub state_or_layout: u32,
    pub aspect_mask: u32,
    pub buffer_size: u64,
}

impl Default for AnrResource {
    fn default() -> Self {
        Self {
            kind: ANR_RESOURCE_NONE,
            native_format: 0,
            native_handle: null_mut(),
            native_handle_u64: 0,
            native_view_u64: 0,
            width: 0,
            height: 0,
            mip_level: 0,
            array_layer: 0,
            state_or_layout: 0,
            aspect_mask: 0,
            buffer_size: 0,
        }
    }
}

impl AnrResource {
    pub fn vk_image(
        image: VkImage,
        view: VkImageView,
        format: VkFormat,
        width: u32,
        height: u32,
        aspect_mask: u32,
        layout: VkImageLayout,
    ) -> Self {
        if image == 0 {
            return Self::default();
        }
        Self {
            kind: ANR_RESOURCE_VULKAN_IMAGE,
            native_format: format as u32,
            native_handle: null_mut(),
            native_handle_u64: image,
            native_view_u64: view,
            width,
            height,
            mip_level: 0,
            array_layer: 0,
            state_or_layout: layout as u32,
            aspect_mask,
            buffer_size: 0,
        }
    }

    pub fn vk_buffer(buffer: VkBuffer, size_bytes: u64) -> Self {
        if buffer == 0 {
            return Self::default();
        }
        Self {
            kind: ANR_RESOURCE_VULKAN_BUFFER,
            native_format: 0,
            native_handle: null_mut(),
            native_handle_u64: buffer,
            native_view_u64: 0,
            width: 0,
            height: 0,
            mip_level: 0,
            array_layer: 0,
            state_or_layout: 0,
            aspect_mask: 0,
            buffer_size: size_bytes,
        }
    }
}

type AnrLogCallback = unsafe extern "win64" fn(u32, *const c_char, *mut c_void);

#[repr(C)]
struct AnrInitDesc {
    struct_size: u32,
    p_next: *const c_void,
    api_version: u32,
    backend: u32,
    app_id: u64,
    app_name: *const c_char,
    asset_dir: *const c_char,
    program_dir: *const c_char,
    kernel_dir: *const c_char,
    portable_kernel_dir: *const c_char,
    adapter_dir: *const c_char,
    fg_adapter_dir: *const c_char,
    path_table_path: *const c_char,
    size_table_path: *const c_char,
    log_level: u32,
    log_callback: Option<AnrLogCallback>,
    log_user_data: *mut c_void,
    d3d12_device: *mut c_void,
    vk_instance: *mut c_void,
    vk_physical_device: *mut c_void,
    vk_device: *mut c_void,
    vk_get_instance_proc_addr: *mut c_void,
    vk_get_device_proc_addr: *mut c_void,
    vk_instance_extensions: *const *const c_char,
    vk_instance_extension_count: u32,
    vk_device_extensions: *const *const c_char,
    vk_device_extension_count: u32,
    vk_flags: u32,
    flags: u32,
}

#[repr(C)]
struct AnrFeatureCaps {
    struct_size: u32,
    p_next: *mut c_void,
    feature: u32,
    supported: u32,
    max_generated_frames: u32,
    hw_flip_metering_supported: u32,
    hw_flip_metering_backend: u32,
    min_scale: f32,
    max_scale: f32,
    gpu_vendor_id: u32,
    gpu_device_id: u32,
    gpu_name: [c_char; 128],
    gpu_architecture: [c_char; 64],
    selected_path: [c_char; 64],
    reason: [c_char; 256],
}

impl Default for AnrFeatureCaps {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            p_next: null_mut(),
            feature: 0,
            supported: 0,
            max_generated_frames: 0,
            hw_flip_metering_supported: 0,
            hw_flip_metering_backend: 0,
            min_scale: 0.0,
            max_scale: 0.0,
            gpu_vendor_id: 0,
            gpu_device_id: 0,
            gpu_name: [0; 128],
            gpu_architecture: [0; 64],
            selected_path: [0; 64],
            reason: [0; 256],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AnrSrCreateParams {
    default_near_plane: f32,
    default_far_plane: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AnrFgCreateParams {
    backbuffer_format: u32,
    transfer: u32,
    nits_per_unit: f32,
    max_generated_frames: u32,
    disable_scene_cut: u32,
    cut_turn_degrees: f32,
    enable_hudless_check: u32,
    model_size_hint: u32,
}

#[repr(C)]
struct AnrCreateFeatureDesc {
    struct_size: u32,
    p_next: *const c_void,
    feature: u32,
    command_list: *mut c_void,
    render_size: AnrExtent2D,
    output_size: AnrExtent2D,
    quality_mode: u32,
    flags: u32,
    model: *const c_char,
    program_path: *const c_char,
    execution_path: *const c_char,
    sr: AnrSrCreateParams,
    fg: AnrFgCreateParams,
}

#[repr(C)]
struct AnrFeatureInfo {
    struct_size: u32,
    p_next: *mut c_void,
    feature: u32,
    render_size: AnrExtent2D,
    output_size: AnrExtent2D,
    vram_bytes: u64,
    evaluate_count: u64,
    recent_gpu_ms: f64,
    using_native_bridge: u32,
    model_name: [c_char; 64],
    path_name: [c_char; 64],
    precision: [c_char; 16],
}

impl Default for AnrFeatureInfo {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            p_next: null_mut(),
            feature: 0,
            render_size: AnrExtent2D::default(),
            output_size: AnrExtent2D::default(),
            vram_bytes: 0,
            evaluate_count: 0,
            recent_gpu_ms: 0.0,
            using_native_bridge: 0,
            model_name: [0; 64],
            path_name: [0; 64],
            precision: [0; 16],
        }
    }
}

#[repr(C)]
pub struct AnrSrEvalDesc {
    pub struct_size: u32,
    pub p_next: *const c_void,
    pub color: AnrResource,
    pub depth: AnrResource,
    pub motion_vectors: AnrResource,
    pub output: AnrResource,
    pub exposure: AnrResource,
    pub reactive_mask: AnrResource,
    pub transparency_mask: AnrResource,
    pub color_offset: AnrOffset2D,
    pub depth_offset: AnrOffset2D,
    pub motion_offset: AnrOffset2D,
    pub output_offset: AnrOffset2D,
    pub render_subrect: AnrExtent2D,
    pub jitter_offset: AnrFloat2,
    pub motion_scale: AnrFloat2,
    pub pre_exposure: f32,
    pub exposure_scale: f32,
    pub camera_near: f32,
    pub camera_far: f32,
    pub has_view_to_clip: u32,
    pub view_to_clip: AnrFloat4x4,
    pub reset: u32,
    pub has_flags_override: u32,
    pub flags_override: u32,
}

impl Default for AnrSrEvalDesc {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            p_next: null(),
            color: AnrResource::default(),
            depth: AnrResource::default(),
            motion_vectors: AnrResource::default(),
            output: AnrResource::default(),
            exposure: AnrResource::default(),
            reactive_mask: AnrResource::default(),
            transparency_mask: AnrResource::default(),
            color_offset: AnrOffset2D::default(),
            depth_offset: AnrOffset2D::default(),
            motion_offset: AnrOffset2D::default(),
            output_offset: AnrOffset2D::default(),
            render_subrect: AnrExtent2D::default(),
            jitter_offset: AnrFloat2::default(),
            motion_scale: AnrFloat2 { x: 1.0, y: 1.0 },
            pre_exposure: 1.0,
            exposure_scale: 1.0,
            camera_near: 0.0,
            camera_far: 0.0,
            has_view_to_clip: 0,
            view_to_clip: AnrFloat4x4::default(),
            reset: 0,
            has_flags_override: 0,
            flags_override: 0,
        }
    }
}

#[repr(C)]
pub struct AnrRrEvalDesc {
    pub struct_size: u32,
    pub p_next: *const c_void,
    pub base: AnrSrEvalDesc,
    pub diffuse_albedo: AnrResource,
    pub specular_albedo: AnrResource,
    pub normals: AnrResource,
    pub roughness: AnrResource,
    pub specular_hit_distance: AnrResource,
    pub specular_motion_vectors: AnrResource,
    pub diffuse_albedo_offset: AnrOffset2D,
    pub specular_albedo_offset: AnrOffset2D,
    pub normals_offset: AnrOffset2D,
    pub roughness_offset: AnrOffset2D,
    pub hit_distance_offset: AnrOffset2D,
    pub roughness_mode: u32,
    pub has_world_to_view: u32,
    pub world_to_view: AnrFloat4x4,
    pub has_view_to_clip: u32,
    pub view_to_clip: AnrFloat4x4,
}

impl Default for AnrRrEvalDesc {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            p_next: null(),
            base: AnrSrEvalDesc::default(),
            diffuse_albedo: AnrResource::default(),
            specular_albedo: AnrResource::default(),
            normals: AnrResource::default(),
            roughness: AnrResource::default(),
            specular_hit_distance: AnrResource::default(),
            specular_motion_vectors: AnrResource::default(),
            diffuse_albedo_offset: AnrOffset2D::default(),
            specular_albedo_offset: AnrOffset2D::default(),
            normals_offset: AnrOffset2D::default(),
            roughness_offset: AnrOffset2D::default(),
            hit_distance_offset: AnrOffset2D::default(),
            roughness_mode: ANR_ROUGHNESS_PACKED,
            has_world_to_view: 0,
            world_to_view: AnrFloat4x4::default(),
            has_view_to_clip: 0,
            view_to_clip: AnrFloat4x4::default(),
        }
    }
}

#[repr(C)]
struct AnrFgEvalDesc {
    struct_size: u32,
    p_next: *const c_void,
    backbuffer: AnrResource,
    depth: AnrResource,
    motion_vectors: AnrResource,
    output_interpolated: AnrResource,
    hudless: AnrResource,
    ui: AnrResource,
    output_real: AnrResource,
    output_disable_interpolation: AnrResource,
    backbuffer_offset: AnrOffset2D,
    hudless_offset: AnrOffset2D,
    depth_rect: AnrRect2D,
    motion_rect: AnrRect2D,
    multi_frame_count: u32,
    multi_frame_index: u32,
    interpolation_t: f32,
    frame_id: u64,
    motion_scale: AnrFloat2,
    jitter_offset: AnrFloat2,
    camera_near: f32,
    camera_far: f32,
    transfer: u32,
    is_hdr: u32,
    depth_inverted: u32,
    depth_infinite: u32,
    motion_jittered: u32,
    invert_x_axis: u32,
    invert_y_axis: u32,
    reset: u32,
    use_backbuffer_hud: u32,
    has_clip_matrices: u32,
    clip_to_prev_clip: AnrFloat4x4,
    prev_clip_to_clip: AnrFloat4x4,
    has_camera_basis: u32,
    camera_right: AnrFloat3,
    camera_up: AnrFloat3,
    camera_forward: AnrFloat3,
    out_interpolation_disabled: *mut u32,
}

impl Default for AnrFgEvalDesc {
    fn default() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            p_next: null(),
            backbuffer: AnrResource::default(),
            depth: AnrResource::default(),
            motion_vectors: AnrResource::default(),
            output_interpolated: AnrResource::default(),
            hudless: AnrResource::default(),
            ui: AnrResource::default(),
            output_real: AnrResource::default(),
            output_disable_interpolation: AnrResource::default(),
            backbuffer_offset: AnrOffset2D::default(),
            hudless_offset: AnrOffset2D::default(),
            depth_rect: AnrRect2D::default(),
            motion_rect: AnrRect2D::default(),
            multi_frame_count: 1,
            multi_frame_index: 1,
            interpolation_t: 0.0,
            frame_id: 0,
            motion_scale: AnrFloat2 { x: 1.0, y: 1.0 },
            jitter_offset: AnrFloat2::default(),
            camera_near: 0.1,
            camera_far: 1000.0,
            transfer: ANR_TRANSFER_AUTO,
            is_hdr: 0,
            depth_inverted: 0,
            depth_infinite: 0,
            motion_jittered: 0,
            invert_x_axis: 0,
            invert_y_axis: 0,
            reset: 0,
            use_backbuffer_hud: 0,
            has_clip_matrices: 0,
            clip_to_prev_clip: AnrFloat4x4::default(),
            prev_clip_to_clip: AnrFloat4x4::default(),
            has_camera_basis: 0,
            camera_right: AnrFloat3::default(),
            camera_up: AnrFloat3::default(),
            camera_forward: AnrFloat3::default(),
            out_interpolation_disabled: null_mut(),
        }
    }
}

type FnGetApiVersion = unsafe extern "win64" fn() -> u32;
type FnResultString = unsafe extern "win64" fn(i32) -> *const c_char;
type FnGetLastError = unsafe extern "win64" fn(*mut c_void) -> *const c_char;
type FnInit = unsafe extern "win64" fn(*const AnrInitDesc, *mut *mut c_void) -> i32;
type FnShutdown = unsafe extern "win64" fn(*mut c_void) -> i32;
type FnQueryCapabilities = unsafe extern "win64" fn(*mut c_void, u32, *mut AnrFeatureCaps) -> i32;
type FnCreateFeature =
    unsafe extern "win64" fn(*mut c_void, *const AnrCreateFeatureDesc, *mut *mut c_void) -> i32;
type FnDestroyFeature = unsafe extern "win64" fn(*mut c_void, *mut c_void) -> i32;
type FnGetFeatureInfo =
    unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut AnrFeatureInfo) -> i32;
type FnEvaluateSr =
    unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void, *const AnrSrEvalDesc) -> i32;
type FnEvaluateRr =
    unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void, *const AnrRrEvalDesc) -> i32;
type FnEvaluateFg =
    unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void, *const AnrFgEvalDesc) -> i32;
type FnGetInterface = unsafe extern "win64" fn(u32, *mut AnrInterface) -> i32;

#[repr(C)]
struct AnrInterface {
    struct_size: u32,
    api_version: u32,
    get_api_version: Option<FnGetApiVersion>,
    result_string: Option<FnResultString>,
    get_last_error: Option<FnGetLastError>,
    get_required_vulkan_extensions: *const c_void,
    init: Option<FnInit>,
    shutdown: Option<FnShutdown>,
    query_capabilities: Option<FnQueryCapabilities>,
    get_optimal_settings: *const c_void,
    create_feature: Option<FnCreateFeature>,
    destroy_feature: Option<FnDestroyFeature>,
    get_feature_info: Option<FnGetFeatureInfo>,
    evaluate_sr: Option<FnEvaluateSr>,
    evaluate_rr: Option<FnEvaluateRr>,
    evaluate_fg: Option<FnEvaluateFg>,
    evaluate: *const c_void,
    pacer_and_presenter: [*const c_void; 15],
}

const _: () = {
    assert!(size_of::<AnrResource>() == 64);
    assert!(size_of::<AnrInitDesc>() == 216);
    assert!(offset_of!(AnrInitDesc, vk_instance) == 136);
    assert!(offset_of!(AnrInitDesc, vk_flags) == 204);
    assert!(offset_of!(AnrInitDesc, flags) == 208);
    assert!(size_of::<AnrFeatureCaps>() == 568);
    assert!(offset_of!(AnrFeatureCaps, max_generated_frames) == 24);
    assert!(offset_of!(AnrFeatureCaps, selected_path) == 244);
    assert!(offset_of!(AnrFeatureCaps, reason) == 308);
    assert!(size_of::<AnrCreateFeatureDesc>() == 120);
    assert!(offset_of!(AnrCreateFeatureDesc, sr) == 80);
    assert!(offset_of!(AnrCreateFeatureDesc, fg) == 88);
    assert!(size_of::<AnrFeatureInfo>() == 216);
    assert!(offset_of!(AnrFeatureInfo, model_name) == 68);
    assert!(offset_of!(AnrFeatureInfo, path_name) == 132);
    assert!(size_of::<AnrSrEvalDesc>() == 616);
    assert!(offset_of!(AnrSrEvalDesc, color) == 16);
    assert!(offset_of!(AnrSrEvalDesc, jitter_offset) == 504);
    assert!(offset_of!(AnrSrEvalDesc, reset) == 604);
    assert!(offset_of!(AnrSrEvalDesc, flags_override) == 612);
    assert!(size_of::<AnrRrEvalDesc>() == 1200);
    assert!(offset_of!(AnrRrEvalDesc, base) == 16);
    assert!(offset_of!(AnrRrEvalDesc, diffuse_albedo) == 632);
    assert!(offset_of!(AnrRrEvalDesc, normals) == 760);
    assert!(offset_of!(AnrRrEvalDesc, specular_hit_distance) == 888);
    assert!(offset_of!(AnrRrEvalDesc, roughness_mode) == 1056);
    assert!(offset_of!(AnrRrEvalDesc, has_world_to_view) == 1060);
    assert!(offset_of!(AnrRrEvalDesc, view_to_clip) == 1132);
    assert!(size_of::<AnrFgEvalDesc>() == 840);
    assert!(offset_of!(AnrFgEvalDesc, backbuffer) == 16);
    assert!(offset_of!(AnrFgEvalDesc, multi_frame_count) == 576);
    assert!(offset_of!(AnrFgEvalDesc, motion_scale) == 600);
    assert!(offset_of!(AnrFgEvalDesc, has_clip_matrices) == 660);
    assert!(offset_of!(AnrFgEvalDesc, out_interpolation_disabled) == 832);
    assert!(size_of::<AnrInterface>() == 248);
    assert!(offset_of!(AnrInterface, init) == 40);
    assert!(offset_of!(AnrInterface, get_feature_info) == 88);
    assert!(offset_of!(AnrInterface, evaluate_sr) == 96);
    assert!(offset_of!(AnrInterface, evaluate_rr) == 104);
    assert!(offset_of!(AnrInterface, evaluate_fg) == 112);
};

struct Api {
    asset_dir: CString,
    result_string: FnResultString,
    get_last_error: FnGetLastError,
    init: FnInit,
    _shutdown: FnShutdown,
    query_capabilities: FnQueryCapabilities,
    create_feature: FnCreateFeature,
    destroy_feature: FnDestroyFeature,
    get_feature_info: FnGetFeatureInfo,
    evaluate_sr: FnEvaluateSr,
    evaluate_rr: FnEvaluateRr,
    evaluate_fg: FnEvaluateFg,
}

struct Shared {
    ctx: *mut c_void,
    fg_supported: bool,
    fg_max_generated: u32,
    sr_supported: bool,
    sr_path: String,
    sr_reason: String,
    rr_supported: bool,
    rr_path: String,
    rr_reason: String,
}

// SAFETY: AnrContext is shared across graphics/upscaler calls synchronized by callers.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

static FAILED: AtomicBool = AtomicBool::new(false);
static API: OnceLock<Api> = OnceLock::new();
static SHARED: OnceLock<Result<Shared, String>> = OnceLock::new();

// Serialize ANR native calls: creation, evaluation, and destruction share an AnrContext.
fn anr_lock() -> std::sync::MutexGuard<'static, ()> {
    static ANR: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ANR.lock().unwrap_or_else(|e| e.into_inner())
}

struct FeatureGuard {
    api: &'static Api,
    anr_ctx: *mut c_void,
    handle: *mut c_void,
    kind: &'static str,
}

impl FeatureGuard {
    fn into_raw(mut self) -> *mut c_void {
        std::mem::replace(&mut self.handle, null_mut())
    }
}

impl Drop for FeatureGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            let _lock = anr_lock();
            let _held = Held::new();
            let code = unsafe { (self.api.destroy_feature)(self.anr_ctx, self.handle) };
            tracing::info!(code, kind = self.kind, "Apex NR feature released after failed setup");
        }
    }
}

pub fn device_supported(ctx: &VkContext) -> bool {
    ctx.vulkan_memory_model
        && ctx.subgroups.control
        && (ctx.extensions.cooperative_matrix || ctx.extensions.cuda_kernel_launch)
}

pub fn available() -> bool {
    API.get().is_some() && !FAILED.load(Ordering::Acquire)
}

pub fn sr_available() -> bool {
    API.get().is_some()
        && VkContext::global().map_or(true, device_supported)
        && SHARED
            .get()
            .is_none_or(|res| res.as_ref().is_ok_and(|s| s.sr_supported))
}

pub fn rr_available() -> bool {
    API.get().is_some()
        && VkContext::global().map_or(true, device_supported)
        && SHARED
            .get()
            .is_none_or(|res| res.as_ref().is_ok_and(|s| s.rr_supported))
}

pub(super) fn failed(why: &str) {
    turn_off(&FAILED, "Apex NR", why);
}

thread_local! {
    static HELD: RefCell<Option<Vec<*mut c_void>>> = const { RefCell::new(None) };
}

struct Held;

impl Held {
    fn new() -> Self {
        HELD.set(Some(Vec::new()));
        Self
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        for memory in HELD.take().into_iter().flatten() {
            unsafe { libc::free(memory) };
        }
    }
}

pub unsafe fn free(memory: *mut c_void) {
    let held = HELD.with_borrow_mut(|held| held.as_mut().map(|held| held.push(memory)));
    if held.is_none() {
        unsafe { libc::free(memory) };
    }
}

fn c_buf_str(buf: &[c_char]) -> String {
    let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let bytes: Vec<u8> = buf[..len].iter().map(|&b| b as u8).collect();
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

unsafe extern "win64" fn anr_log(level: u32, message: *const c_char, _user_data: *mut c_void) {
    if message.is_null() {
        return;
    }
    let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    match level {
        ANR_LOG_ERROR => tracing::error!(target: "anr", "{text}"),
        ANR_LOG_WARN => tracing::warn!(target: "anr", "{text}"),
        ANR_LOG_INFO => tracing::info!(target: "anr", "{text}"),
        _ => tracing::debug!(target: "anr", "{text}"),
    }
}

fn anr_error(api: &Api, ctx: *mut c_void, code: i32) -> String {
    let result_name = unsafe { (api.result_string)(code) };
    let result_name = if result_name.is_null() {
        format!("{code}")
    } else {
        unsafe { CStr::from_ptr(result_name) }
            .to_string_lossy()
            .into_owned()
    };
    let detail = if ctx.is_null() {
        null()
    } else {
        unsafe { (api.get_last_error)(ctx) }
    };
    if detail.is_null() {
        return format!("{result_name} ({code})");
    }
    let detail = unsafe { CStr::from_ptr(detail) }.to_string_lossy();
    let detail = detail.trim();
    if detail.is_empty() {
        format!("{result_name} ({code})")
    } else {
        format!("{result_name} ({code}): {detail}")
    }
}

pub unsafe fn install(
    resolve: impl Fn(&str) -> Option<usize>,
    dir: &Path,
) -> Result<(), String> {
    if API.get().is_some() {
        return Ok(());
    }
    let get_iface = resolve("anrGetInterface")
        .ok_or_else(|| "Apex NR: missing anrGetInterface".to_owned())?;
    let get_iface = unsafe { std::mem::transmute::<usize, FnGetInterface>(get_iface) };
    let mut iface = AnrInterface {
        struct_size: size_of::<AnrInterface>() as u32,
        api_version: ANR_API_VERSION,
        get_api_version: None,
        result_string: None,
        get_last_error: None,
        get_required_vulkan_extensions: null(),
        init: None,
        shutdown: None,
        query_capabilities: None,
        get_optimal_settings: null(),
        create_feature: None,
        destroy_feature: None,
        get_feature_info: None,
        evaluate_sr: None,
        evaluate_rr: None,
        evaluate_fg: None,
        evaluate: null(),
        pacer_and_presenter: [null(); 15],
    };
    let code = unsafe { get_iface(ANR_API_VERSION, &mut iface) };
    if code != ANR_RESULT_SUCCESS {
        return Err(format!("Apex NR: anrGetInterface failed ({code})"));
    }
    let win_dir = pengvin_win32::fs::host_to_win_path(dir);
    let asset_dir =
        CString::new(win_dir).map_err(|_| "Apex NR: invalid asset directory path".to_owned())?;
    let api = Api {
        asset_dir,
        result_string: iface
            .result_string
            .ok_or("Apex NR: missing anrResultString")?,
        get_last_error: iface
            .get_last_error
            .ok_or("Apex NR: missing anrGetLastError")?,
        init: iface.init.ok_or("Apex NR: missing anrInit")?,
        _shutdown: iface.shutdown.ok_or("Apex NR: missing anrShutdown")?,
        query_capabilities: iface
            .query_capabilities
            .ok_or("Apex NR: missing anrQueryCapabilities")?,
        create_feature: iface
            .create_feature
            .ok_or("Apex NR: missing anrCreateFeature")?,
        destroy_feature: iface
            .destroy_feature
            .ok_or("Apex NR: missing anrDestroyFeature")?,
        get_feature_info: iface
            .get_feature_info
            .ok_or("Apex NR: missing anrGetFeatureInfo")?,
        evaluate_sr: iface
            .evaluate_sr
            .ok_or("Apex NR: missing anrEvaluateSr")?,
        evaluate_rr: iface
            .evaluate_rr
            .ok_or("Apex NR: missing anrEvaluateRr")?,
        evaluate_fg: iface
            .evaluate_fg
            .ok_or("Apex NR: missing anrEvaluateFg")?,
    };
    let _ = API.set(api);
    Ok(())
}

fn shared(ctx: &VkContext) -> Result<(&'static Api, &'static Shared), String> {
    let api = API.get().ok_or("Apex NR is not installed")?;
    let s = SHARED
        .get_or_init(|| {
            let mut dev_exts: Vec<*const c_char> = Vec::new();
            let mut vk_flags = 0u32;
            if ctx.extensions.cooperative_matrix {
                dev_exts.push(c"VK_KHR_cooperative_matrix".as_ptr());
                vk_flags |= ANR_VK_FLAG_COOPERATIVE_MATRIX_ENABLED;
            }
            if ctx.extensions.apex_float8 {
                dev_exts.push(c"VK_EXT_shader_float8".as_ptr());
                vk_flags |= ANR_VK_FLAG_FLOAT8_ENABLED;
            }
            if ctx.extensions.cuda_kernel_launch {
                dev_exts.push(c"VK_NV_cuda_kernel_launch".as_ptr());
                vk_flags |= ANR_VK_FLAG_CUDA_LAUNCH_ENABLED;
            }
            if ctx.extensions.push_descriptor {
                dev_exts.push(c"VK_KHR_push_descriptor".as_ptr());
                vk_flags |= ANR_VK_FLAG_PUSH_DESCRIPTOR_ENABLED;
            }
            if ctx.extensions.storage_8bit {
                dev_exts.push(c"VK_KHR_8bit_storage".as_ptr());
                vk_flags |= ANR_VK_FLAG_STORAGE_8BIT_ENABLED;
            }
            let init = AnrInitDesc {
                struct_size: size_of::<AnrInitDesc>() as u32,
                p_next: null(),
                api_version: ANR_API_VERSION,
                backend: ANR_BACKEND_VULKAN,
                app_id: 0x5045_4e47,
                app_name: c"PengVIn".as_ptr(),
                asset_dir: api.asset_dir.as_ptr(),
                program_dir: null(),
                kernel_dir: null(),
                portable_kernel_dir: null(),
                adapter_dir: null(),
                fg_adapter_dir: null(),
                path_table_path: null(),
                size_table_path: null(),
                log_level: ANR_LOG_INFO,
                log_callback: Some(anr_log),
                log_user_data: null_mut(),
                d3d12_device: null_mut(),
                vk_instance: ctx.instance as *mut c_void,
                vk_physical_device: ctx.physical_device as *mut c_void,
                vk_device: ctx.device as *mut c_void,
                vk_get_instance_proc_addr: vk_thunk::instance_proc_addr() as *mut c_void,
                vk_get_device_proc_addr: unsafe {
                    vk_thunk::device_proc_addr(std::mem::transmute(ctx.inst.get_device_proc_addr))
                        as *mut c_void
                },
                vk_instance_extensions: null(),
                vk_instance_extension_count: 0,
                vk_device_extensions: dev_exts.as_ptr(),
                vk_device_extension_count: dev_exts.len() as u32,
                vk_flags,
                flags: 0,
            };
            let _int8 = ctx
                .extensions
                .fp8_emulated
                .then(|| vk_thunk::prefer_int8(ctx.physical_device));
            let _held = Held::new();
            let mut handle: *mut c_void = null_mut();
            let code = unsafe { (api.init)(&init, &mut handle) };
            if code != ANR_RESULT_SUCCESS || handle.is_null() {
                return Err(format!(
                    "Apex NR Vulkan initialization failed: {}",
                    anr_error(api, handle, code)
                ));
            }
            let mut fg_caps = AnrFeatureCaps::default();
            let fg_code = unsafe { (api.query_capabilities)(handle, ANR_FEATURE_FG, &mut fg_caps) };
            let fg_supported = fg_code == ANR_RESULT_SUCCESS && fg_caps.supported != 0;
            let fg_max_generated = fg_caps.max_generated_frames.clamp(1, 5);
            let fg_path = c_buf_str(&fg_caps.selected_path);
            let fg_reason = c_buf_str(&fg_caps.reason);

            let mut sr_caps = AnrFeatureCaps::default();
            let sr_code = unsafe { (api.query_capabilities)(handle, ANR_FEATURE_SR, &mut sr_caps) };
            let sr_supported = sr_code == ANR_RESULT_SUCCESS && sr_caps.supported != 0;
            let sr_path = c_buf_str(&sr_caps.selected_path);
            let sr_reason = c_buf_str(&sr_caps.reason);

            let mut rr_caps = AnrFeatureCaps::default();
            let rr_code = unsafe { (api.query_capabilities)(handle, ANR_FEATURE_RR, &mut rr_caps) };
            let rr_supported = rr_code == ANR_RESULT_SUCCESS && rr_caps.supported != 0;
            let rr_path = c_buf_str(&rr_caps.selected_path);
            let rr_reason = c_buf_str(&rr_caps.reason);

            tracing::info!(
                gpu = %c_buf_str(&fg_caps.gpu_name),
                arch = %c_buf_str(&fg_caps.gpu_architecture),
                fg = fg_supported,
                fg_max = fg_max_generated,
                fg_path = %fg_path,
                fg_reason = %fg_reason,
                sr = sr_supported,
                sr_path = %sr_path,
                sr_reason = %sr_reason,
                rr = rr_supported,
                rr_path = %rr_path,
                rr_reason = %rr_reason,
                "Apex NR 0.2.0 initialized on Vulkan"
            );
            Ok(Shared {
                ctx: handle,
                fg_supported,
                fg_max_generated,
                sr_supported,
                sr_path,
                sr_reason,
                rr_supported,
                rr_path,
                rr_reason,
            })
        })
        .as_ref()
        .map_err(Clone::clone)?;
    Ok((api, s))
}

pub(super) fn multi_frame_max(ctx: &VkContext) -> Result<u32, String> {
    let (_, s) = shared(ctx)?;
    if !s.fg_supported {
        return Err("Apex NR FG unavailable on this device".to_owned());
    }
    Ok(s.fg_max_generated)
}

pub(super) struct Engine {
    api: &'static Api,
    anr_ctx: *mut c_void,
    handle: *mut c_void,
    size: [u32; 2],
    format: VkFormat,
    render: [u32; 2],
    pq: bool,
    cut: Option<cut::Cut>,
    frame_id: u64,
}

// SAFETY: owned and driven solely by the presenter thread.
unsafe impl Send for Engine {}

impl Engine {
    pub(super) fn new(
        ctx: &'static VkContext,
        size: [u32; 2],
        format: VkFormat,
        render: [u32; 2],
        pq: bool,
    ) -> Result<Self, String> {
        let (api, s) = shared(ctx)?;
        if !s.fg_supported {
            return Err("Apex NR FG unavailable on this device".to_owned());
        }
        let cut = cut::Cut::new(ctx, format)
            .inspect_err(|why| {
                tracing::warn!(%why, "Apex NR: scene cuts are not held back from generated frames")
            })
            .ok();
        let started = Instant::now();
        let desc = AnrCreateFeatureDesc {
            struct_size: size_of::<AnrCreateFeatureDesc>() as u32,
            p_next: null(),
            feature: ANR_FEATURE_FG,
            command_list: null_mut(),
            // FG: {0, 0} uses full output_size as internal FG resolution (passing SR's render_size shrinks FG internally).
            render_size: AnrExtent2D { width: 0, height: 0 },
            output_size: AnrExtent2D {
                width: size[0],
                height: size[1],
            },
            quality_mode: 3,
            flags: ANR_FLAG_DISABLE_AUTO_HUD | if pq { ANR_FLAG_IS_HDR } else { 0 },
            model: null(),
            program_path: null(),
            execution_path: null(),
            sr: AnrSrCreateParams {
                default_near_plane: 0.1,
                default_far_plane: 10000.0,
            },
            fg: AnrFgCreateParams {
                backbuffer_format: format as u32,
                transfer: if pq { ANR_TRANSFER_PQ } else { ANR_TRANSFER_SRGB },
                nits_per_unit: 80.0,
                max_generated_frames: s.fg_max_generated,
                disable_scene_cut: 0,
                cut_turn_degrees: 45.0,
                enable_hudless_check: 0,
                model_size_hint: ANR_MODEL_SIZE_LARGE,
            },
        };
        let mut guard: Option<FeatureGuard> = None;
        let mut code = -1;
        let submitted = ctx.submit_one_shot(ctx.graphics_queue(), |cmd| {
            let mut desc = desc;
            desc.command_list = super::super::tape::driver(cmd) as *mut c_void;
            let mut handle: *mut c_void = null_mut();
            {
                let _lock = anr_lock();
                let _held = Held::new();
                code = unsafe { (api.create_feature)(s.ctx, &desc, &mut handle) };
            }
            if code == ANR_RESULT_SUCCESS && !handle.is_null() {
                guard = Some(FeatureGuard {
                    api,
                    anr_ctx: s.ctx,
                    handle,
                    kind: "FG",
                });
            }
            if let Some(cut) = &cut {
                cut.clear(cmd);
            }
            Ok(())
        });
        if let Err(why) = submitted {
            return Err(format!("Apex NR FG creation submission failed: {why}"));
        }
        let Some(guard) = guard else {
            return Err(format!(
                "Apex NR FG creation failed: {}",
                anr_error(api, s.ctx, code)
            ));
        };
        let handle = guard.into_raw();
        let mut info = AnrFeatureInfo::default();
        {
            let _lock = anr_lock();
            let _ = unsafe { (api.get_feature_info)(s.ctx, handle, &mut info) };
        }
        tracing::info!(
            ?size,
            format,
            ?render,
            pq,
            model = %c_buf_str(&info.model_name),
            path = %c_buf_str(&info.path_name),
            precision = %c_buf_str(&info.precision),
            vram_mib = info.vram_bytes >> 20,
            ms = started.elapsed().as_millis() as u64,
            "Apex NR 0.2.0 FG feature created"
        );
        Ok(Self {
            api,
            anr_ctx: s.ctx,
            handle,
            size,
            format,
            render,
            pq,
            cut,
            frame_id: 0,
        })
    }

    pub(super) fn fits(&self, size: [u32; 2], format: VkFormat, render: [u32; 2], pq: bool) -> bool {
        self.size == size && self.format == format && self.pq == pq && self.render == render
    }

    pub(super) fn generate(
        &mut self,
        cmd: VkCommandBuffer,
        g: &Generation,
        back: &OwnImage,
        out: &OwnImage,
        generated: &[VkImage],
        mut emit: impl FnMut(usize, VkImage, bool),
    ) -> usize {
        let count = generated.len().max(1);
        let v = &g.values;
        let flags = g.values.upscaler_flags;
        let mv_size = if flags & FFX_DISPLAY_RESOLUTION_MOTION_VECTORS != 0 {
            back.size
        } else {
            v.render
        };
        let depth_aspect = match g.inputs.depth.format {
            VK_FORMAT_D32_SFLOAT | VK_FORMAT_D32_SFLOAT_S8_UINT => VK_IMAGE_ASPECT_DEPTH_BIT,
            _ => VK_IMAGE_ASPECT_COLOR_BIT,
        };
        let (near, far) = planes(v.near, v.far)
            .filter(|(_, far)| far.is_finite())
            .unwrap_or((v.near, v.far));
        self.frame_id += 1;
        let frame_id = self.frame_id;
        let back_res = AnrResource::vk_image(
            back.image,
            back.view,
            back.format,
            back.size[0],
            back.size[1],
            VK_IMAGE_ASPECT_COLOR_BIT,
            VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
        );
        let back_offset = AnrOffset2D {
            x: g.picture.at[0],
            y: g.picture.at[1],
        };
        let mut desc = AnrFgEvalDesc {
            backbuffer: back_res,
            depth: AnrResource::vk_image(
                g.inputs.depth.image,
                g.inputs.depth.view,
                g.inputs.depth.format,
                g.inputs.depth.size[0],
                g.inputs.depth.size[1],
                depth_aspect,
                VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
            ),
            motion_vectors: AnrResource::vk_image(
                g.inputs.motion.image,
                g.inputs.motion.view,
                g.inputs.motion.format,
                g.inputs.motion.size[0],
                g.inputs.motion.size[1],
                VK_IMAGE_ASPECT_COLOR_BIT,
                VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
            ),
            output_interpolated: AnrResource::vk_image(
                out.image,
                out.view,
                out.format,
                out.size[0],
                out.size[1],
                VK_IMAGE_ASPECT_COLOR_BIT,
                VK_IMAGE_LAYOUT_GENERAL,
            ),
            hudless: back_res,
            output_disable_interpolation: self
                .cut
                .as_ref()
                .map_or_else(AnrResource::default, |cut| AnrResource::vk_buffer(cut.buffer(), 16)),
            backbuffer_offset: back_offset,
            hudless_offset: back_offset,
            depth_rect: AnrRect2D {
                x: 0,
                y: 0,
                width: v.render[0].min(g.inputs.depth.size[0]),
                height: v.render[1].min(g.inputs.depth.size[1]),
            },
            motion_rect: AnrRect2D {
                x: 0,
                y: 0,
                width: mv_size[0].min(g.inputs.motion.size[0]),
                height: mv_size[1].min(g.inputs.motion.size[1]),
            },
            multi_frame_count: count as u32,
            multi_frame_index: 1,
            frame_id,
            motion_scale: AnrFloat2 {
                x: v.motion_scale[0],
                y: v.motion_scale[1],
            },
            jitter_offset: AnrFloat2 {
                x: v.jitter[0],
                y: v.jitter[1],
            },
            camera_near: near,
            camera_far: far,
            transfer: if self.pq {
                ANR_TRANSFER_PQ
            } else {
                ANR_TRANSFER_SRGB
            },
            is_hdr: u32::from(self.pq),
            depth_inverted: u32::from(flags & FFX_DEPTH_INVERTED != 0),
            depth_infinite: u32::from(flags & FFX_DEPTH_INFINITE != 0),
            motion_jittered: u32::from(flags & FFX_MOTION_VECTORS_JITTER_CANCELLATION != 0),
            reset: u32::from(v.reset),
            use_backbuffer_hud: 0,
            has_clip_matrices: 1,
            clip_to_prev_clip: AnrFloat4x4 {
                m: g.camera.clip_to_prev_clip.as_flattened().try_into().unwrap(),
            },
            prev_clip_to_clip: AnrFloat4x4 {
                m: g.camera.prev_clip_to_clip.as_flattened().try_into().unwrap(),
            },
            has_camera_basis: u32::from(v.camera.is_some()),
            camera_right: v.camera.map_or_else(AnrFloat3::default, |pose| AnrFloat3 {
                x: pose[2][0],
                y: pose[2][1],
                z: pose[2][2],
            }),
            camera_up: v.camera.map_or_else(AnrFloat3::default, |pose| AnrFloat3 {
                x: pose[1][0],
                y: pose[1][1],
                z: pose[1][2],
            }),
            camera_forward: v.camera.map_or_else(AnrFloat3::default, |pose| AnrFloat3 {
                x: pose[3][0],
                y: pose[3][1],
                z: pose[3][2],
            }),
            ..Default::default()
        };

        transition(cmd, back, &g.inputs, true);
        let mut made = count;
        for k in 0..count {
            if k < made {
                desc.multi_frame_index = k as u32 + 1;
                let code = {
                    let _lock = anr_lock();
                    let _held = Held::new();
                    unsafe {
                        (self.api.evaluate_fg)(
                            self.anr_ctx,
                            self.handle,
                            super::super::tape::driver(cmd) as *mut c_void,
                            &desc,
                        )
                    }
                };
                if code != ANR_RESULT_SUCCESS || k + 1 == count {
                    transition(cmd, back, &g.inputs, false);
                }
                if code != ANR_RESULT_SUCCESS {
                    made = k;
                    failed(&format!(
                        "anrEvaluateFg failed: {}",
                        anr_error(self.api, self.anr_ctx, code)
                    ));
                } else {
                    if let (Some(cut), true) = (&self.cut, k < generated.len()) {
                        let held = if k + 1 == count {
                            VK_IMAGE_LAYOUT_GENERAL
                        } else {
                            VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL
                        };
                        cut.record(cmd, (back.view, held), out);
                    }
                    if v.reset && k == 0 {
                        tracing::info!(
                            values = ?g.values,
                            camera = ?g.camera,
                            frames = generated.len(),
                            "Apex NR FG: restarting interpolation history"
                        );
                    }
                }
            }
            if let Some(&image) = generated.get(k) {
                emit(k, image, k < made);
            }
        }
        made.min(generated.len())
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            let _lock = anr_lock();
            let _held = Held::new();
            let code = unsafe { (self.api.destroy_feature)(self.anr_ctx, self.handle) };
            tracing::info!(code, "Apex NR FG feature released");
        }
    }
}

fn transition(cmd: VkCommandBuffer, back: &OwnImage, inputs: &Inputs, entering: bool) {
    let barriers = [back, &inputs.depth, &inputs.motion].map(|image| {
        let (old, new) = if entering {
            (VK_IMAGE_LAYOUT_GENERAL, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL)
        } else {
            (VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, VK_IMAGE_LAYOUT_GENERAL)
        };
        image_barrier(image.image, image.range(), old, new)
    });
    barrier(back.ctx, cmd, &barriers);
}

// ------------------------------------------------------------------------- Super Resolution (SR)

pub struct SrSession {
    api: &'static Api,
    anr_ctx: *mut c_void,
    handle: *mut c_void,
    pub path_name: String,
    pub model_name: String,
}

// SAFETY: callers serialize command buffer recording and drop after GPU retirement.
unsafe impl Send for SrSession {}
unsafe impl Sync for SrSession {}

impl SrSession {
    pub fn new(
        ctx: &'static VkContext,
        render: [u32; 2],
        output: [u32; 2],
        quality_mode: u32,
        flags: u32,
    ) -> Result<Self, String> {
        let (api, s) = shared(ctx)?;
        if !s.sr_supported {
            let reason = if s.sr_reason.is_empty() {
                "requires cooperative matrix support (AMD RDNA 3+, NVIDIA RTX 20+, or Intel Arc)"
            } else {
                &s.sr_reason
            };
            return Err(format!("Apex NR SR unavailable on this device: {reason}"));
        }
        let started = Instant::now();
        let desc = AnrCreateFeatureDesc {
            struct_size: size_of::<AnrCreateFeatureDesc>() as u32,
            p_next: null(),
            feature: ANR_FEATURE_SR,
            command_list: null_mut(),
            render_size: AnrExtent2D {
                width: render[0],
                height: render[1],
            },
            output_size: AnrExtent2D {
                width: output[0],
                height: output[1],
            },
            quality_mode,
            flags: flags | ANR_FLAG_DYNAMIC_RES,
            model: null(),
            program_path: null(),
            execution_path: null(),
            sr: AnrSrCreateParams {
                default_near_plane: 0.1,
                default_far_plane: 10000.0,
            },
            fg: AnrFgCreateParams {
                backbuffer_format: 0,
                transfer: ANR_TRANSFER_AUTO,
                nits_per_unit: 80.0,
                max_generated_frames: 5,
                disable_scene_cut: 0,
                cut_turn_degrees: 45.0,
                enable_hudless_check: 0,
                model_size_hint: 0,
            },
        };
        let create_flags = desc.flags;
        let mut guard: Option<FeatureGuard> = None;
        let mut code = -1;
        let submitted = ctx.submit_one_shot(ctx.graphics_queue(), |cmd| {
            let mut desc = desc;
            desc.command_list = super::super::tape::driver(cmd) as *mut c_void;
            let mut handle: *mut c_void = null_mut();
            {
                let _lock = anr_lock();
                let _held = Held::new();
                code = unsafe { (api.create_feature)(s.ctx, &desc, &mut handle) };
            }
            if code == ANR_RESULT_SUCCESS && !handle.is_null() {
                guard = Some(FeatureGuard {
                    api,
                    anr_ctx: s.ctx,
                    handle,
                    kind: "SR",
                });
            }
            Ok(())
        });
        if let Err(why) = submitted {
            return Err(format!("Apex NR SR creation submission failed: {why}"));
        }
        let Some(guard) = guard else {
            return Err(format!(
                "Apex NR SR creation failed: {}",
                anr_error(api, s.ctx, code)
            ));
        };
        let handle = guard.into_raw();
        let mut info = AnrFeatureInfo::default();
        {
            let _lock = anr_lock();
            let _ = unsafe { (api.get_feature_info)(s.ctx, handle, &mut info) };
        }
        let model_name = c_buf_str(&info.model_name);
        let precision = c_buf_str(&info.precision);
        let full_path = c_buf_str(&info.path_name);
        let path_name = if !precision.is_empty() {
            precision.to_ascii_uppercase()
        } else {
            s.sr_path
                .strip_prefix("vulkan-portable-")
                .or_else(|| s.sr_path.strip_prefix("vulkan-"))
                .unwrap_or(&s.sr_path)
                .to_owned()
        };
        tracing::info!(
            ?render,
            ?output,
            quality_mode,
            flags = format_args!("{create_flags:#x}"),
            model = %model_name,
            path = %full_path,
            precision = %precision,
            vram_mib = info.vram_bytes >> 20,
            ms = started.elapsed().as_millis() as u64,
            "Apex NR 0.2.0 SR feature created"
        );
        Ok(Self {
            api,
            anr_ctx: s.ctx,
            handle,
            path_name,
            model_name,
        })
    }

    /// # Safety
    /// `cmd` must be a valid recording command buffer belonging to this Vulkan device, and every
    /// Vulkan resource referenced by `desc` plus this session must stay alive and in the declared
    /// layouts until the recorded GPU work completes.
    pub unsafe fn evaluate(&self, cmd: VkCommandBuffer, desc: &AnrSrEvalDesc) -> Result<(), String> {
        let _lock = anr_lock();
        let _held = Held::new();
        let code = unsafe {
            (self.api.evaluate_sr)(
                self.anr_ctx,
                self.handle,
                super::super::tape::driver(cmd) as *mut c_void,
                desc,
            )
        };
        if code != ANR_RESULT_SUCCESS {
            return Err(format!(
                "anrEvaluateSr failed: {}",
                anr_error(self.api, self.anr_ctx, code)
            ));
        }
        Ok(())
    }
}

impl Drop for SrSession {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            let _lock = anr_lock();
            let _held = Held::new();
            let code = unsafe { (self.api.destroy_feature)(self.anr_ctx, self.handle) };
            tracing::info!(code, "Apex NR SR feature released");
        }
    }
}

// ------------------------------------------------------------------------- Ray Reconstruction (RR)

pub struct RrSession {
    api: &'static Api,
    anr_ctx: *mut c_void,
    handle: *mut c_void,
    pub path_name: String,
    pub model_name: String,
}

// SAFETY: callers serialize command buffer recording and drop after GPU retirement.
unsafe impl Send for RrSession {}
unsafe impl Sync for RrSession {}

impl RrSession {
    pub fn new(
        ctx: &'static VkContext,
        render: [u32; 2],
        output: [u32; 2],
        quality_mode: u32,
        flags: u32,
    ) -> Result<Self, String> {
        let (api, s) = shared(ctx)?;
        if !s.rr_supported {
            let reason = if s.rr_reason.is_empty() {
                "requires cooperative matrix support (AMD RDNA 3+, NVIDIA RTX 20+, or Intel Arc)"
            } else {
                &s.rr_reason
            };
            return Err(format!("Apex NR RR unavailable on this device: {reason}"));
        }
        let started = Instant::now();
        let desc = AnrCreateFeatureDesc {
            struct_size: size_of::<AnrCreateFeatureDesc>() as u32,
            p_next: null(),
            feature: ANR_FEATURE_RR,
            command_list: null_mut(),
            render_size: AnrExtent2D {
                width: render[0],
                height: render[1],
            },
            output_size: AnrExtent2D {
                width: output[0],
                height: output[1],
            },
            quality_mode,
            flags: flags | ANR_FLAG_DYNAMIC_RES | ANR_FLAG_ROUGHNESS_PERCEPTUAL,
            model: null(),
            program_path: null(),
            execution_path: null(),
            sr: AnrSrCreateParams {
                default_near_plane: 0.1,
                default_far_plane: 10000.0,
            },
            fg: AnrFgCreateParams {
                backbuffer_format: 0,
                transfer: ANR_TRANSFER_AUTO,
                nits_per_unit: 80.0,
                max_generated_frames: 5,
                disable_scene_cut: 0,
                cut_turn_degrees: 45.0,
                enable_hudless_check: 0,
                model_size_hint: 0,
            },
        };
        let create_flags = desc.flags;
        let mut guard: Option<FeatureGuard> = None;
        let mut code = -1;
        let submitted = ctx.submit_one_shot(ctx.graphics_queue(), |cmd| {
            let mut desc = desc;
            desc.command_list = super::super::tape::driver(cmd) as *mut c_void;
            let mut handle: *mut c_void = null_mut();
            {
                let _lock = anr_lock();
                let _held = Held::new();
                code = unsafe { (api.create_feature)(s.ctx, &desc, &mut handle) };
            }
            if code == ANR_RESULT_SUCCESS && !handle.is_null() {
                guard = Some(FeatureGuard {
                    api,
                    anr_ctx: s.ctx,
                    handle,
                    kind: "RR",
                });
            }
            Ok(())
        });
        if let Err(why) = submitted {
            return Err(format!("Apex NR RR creation submission failed: {why}"));
        }
        let Some(guard) = guard else {
            return Err(format!(
                "Apex NR RR creation failed: {}",
                anr_error(api, s.ctx, code)
            ));
        };
        let handle = guard.into_raw();
        let mut info = AnrFeatureInfo::default();
        {
            let _lock = anr_lock();
            let _ = unsafe { (api.get_feature_info)(s.ctx, handle, &mut info) };
        }
        let model_name = c_buf_str(&info.model_name);
        let precision = c_buf_str(&info.precision);
        let full_path = c_buf_str(&info.path_name);
        let path_name = if !precision.is_empty() {
            precision.to_ascii_uppercase()
        } else {
            s.rr_path
                .strip_prefix("vulkan-portable-")
                .or_else(|| s.rr_path.strip_prefix("vulkan-"))
                .unwrap_or(&s.rr_path)
                .to_owned()
        };
        tracing::info!(
            ?render,
            ?output,
            quality_mode,
            flags = format_args!("{create_flags:#x}"),
            model = %model_name,
            path = %full_path,
            precision = %precision,
            vram_mib = info.vram_bytes >> 20,
            ms = started.elapsed().as_millis() as u64,
            "Apex NR 0.2.0 RR feature created"
        );
        Ok(Self {
            api,
            anr_ctx: s.ctx,
            handle,
            path_name,
            model_name,
        })
    }

    /// # Safety
    /// `cmd` must be a valid recording command buffer belonging to this Vulkan device, and every
    /// Vulkan resource referenced by `desc` plus this session must stay alive and in the declared
    /// layouts until the recorded GPU work completes.
    pub unsafe fn evaluate(&self, cmd: VkCommandBuffer, desc: &AnrRrEvalDesc) -> Result<(), String> {
        let _lock = anr_lock();
        let _held = Held::new();
        let code = unsafe {
            (self.api.evaluate_rr)(
                self.anr_ctx,
                self.handle,
                super::super::tape::driver(cmd) as *mut c_void,
                desc,
            )
        };
        if code != ANR_RESULT_SUCCESS {
            return Err(format!(
                "anrEvaluateRr failed: {}",
                anr_error(self.api, self.anr_ctx, code)
            ));
        }
        Ok(())
    }
}

impl Drop for RrSession {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            let _lock = anr_lock();
            let _held = Held::new();
            let code = unsafe { (self.api.destroy_feature)(self.anr_ctx, self.handle) };
            tracing::info!(code, "Apex NR RR feature released");
        }
    }
}
