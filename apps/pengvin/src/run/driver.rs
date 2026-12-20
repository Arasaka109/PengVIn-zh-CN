use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use pengvin_gpu::settings::Card;
use pengvin_gpu::vk::host::{MenuFacts, Rdna};

use crate::settings::{Family, Settings, Vulkan};

pub const AMD: u32 = 0x1002;
const NVIDIA: u32 = 0x10de;
const NVIDIA_VERSION: &str = "/proc/driver/nvidia/version";
const NVIDIA_ICD: &str = "/usr/share/vulkan/icd.d/nvidia_icd.json";
const VM_UPDATE_MODE: &str = "/sys/module/amdgpu/parameters/vm_update_mode";

pub use pengvin_core::gpu::{Gpu, gpus};
pub(crate) fn discrete_rdna2(gpu: &Gpu) -> bool {
    gpu.vendor == AMD && gpu.device_id().is_some_and(MenuFacts::discrete_rdna2)
}

pub(crate) fn rdna4(gpu: &Gpu) -> bool {
    gpu.device_id()
        .is_some_and(|id| MenuFacts::resolve(gpu.vendor, id, "").rdna == Rdna::Rdna4)
}

pub(crate) fn rdna3(gpu: &Gpu) -> bool {
    gpu.device_id()
        .is_some_and(|id| MenuFacts::resolve(gpu.vendor, id, "").rdna == Rdna::Rdna3)
}

pub(crate) fn nvidia_version_text() -> Option<String> {
    std::fs::read_to_string(NVIDIA_VERSION).ok()
}

fn nvidia_version() -> Option<String> {
    let text = nvidia_version_text()?;
    let line = text
        .lines()
        .find_map(|line| line.strip_prefix("NVRM version:"))
        .or_else(|| text.lines().find(|line| !line.trim().is_empty()))?;
    Some(line.trim().to_owned()).filter(|line| !line.is_empty())
}

#[derive(Debug, Clone)]
pub struct Driver {
    pub family: Family,
    pub icd: Option<PathBuf>,
    pub reason: String,
}

struct Ngx {
    driver: u32,
    core: bool,
    cards: Vec<(u32, bool)>,
}

impl Ngx {
    fn probe(gpus: &[Gpu]) -> Self {
        let driver = std::fs::read_to_string("/sys/module/nvidia/version").ok()
            .and_then(|v| v.split('.').next()?.parse().ok()).unwrap_or_default();
        let cards = gpus.iter().filter(|gpu| gpu.vendor == NVIDIA).filter_map(|gpu| {
            let device = gpu.device_id()?;
            let info = Path::new("/proc/driver/nvidia/gpus").join(gpu.sysfs.file_name()?).join("information");
            let rtx = std::fs::read_to_string(info).is_ok_and(|text| {
                text.lines().any(|line| line.starts_with("Model:") && line.contains("RTX"))
            });
            Some((device, rtx))
        }).collect();
        Self { driver, core: pengvin_gpu::vk::ngx::core_available(), cards }
    }

    fn supports(&self, wanted: Option<Card>) -> bool {
        // SR 310.9.16 requires driver 470.0. Without a pin, any visible NVIDIA card may be selected.
        self.core && self.driver >= 470 && match wanted {
            Some(card) => card.vendor == NVIDIA && self.cards.contains(&(card.device, true)),
            None => !self.cards.is_empty() && self.cards.iter().all(|&(_, rtx)| rtx),
        }
    }
}

impl Driver {
    pub fn is_proprietary_nvidia(&self, settings: &Settings) -> bool {
        if settings.driver.gpu.is_some_and(|card| card.vendor != NVIDIA) {
            return false;
        }
        let nvidia = |path: &Path| icd_library(path).is_some_and(|lib| lib.ends_with("libGLX_nvidia.so.0"));
        let all_nvidia = |paths: &str| !paths.is_empty() && std::env::split_paths(paths).all(|path| nvidia(&path));
        let override_paths = |name: &str| settings.driver.env.iter().find_map(|(key, value)| (key.as_str() == name).then_some(value));
        if override_paths("VK_ADD_DRIVER_FILES").is_some_and(|paths| !all_nvidia(paths)) {
            return false;
        }
        // The launcher sets VK_DRIVER_FILES from the chosen ICD before applying driver.env.
        if let Some(paths) = override_paths("VK_DRIVER_FILES") {
            return all_nvidia(paths);
        }
        if let Some(path) = &self.icd {
            return nvidia(path);
        }
        override_paths("VK_ICD_FILENAMES").is_some_and(|paths| all_nvidia(paths))
    }

    pub fn dlss_files(&self, settings: &Settings, gpus: &[Gpu]) -> pengvin_gpu::external::dlss::Files {
        static NGX: OnceLock<Ngx> = OnceLock::new();
        let native = self.family == Family::Nvidia && !settings.driver.overrides_icd()
            && self.is_proprietary_nvidia(settings)
            && NGX.get_or_init(|| Ngx::probe(gpus)).supports(settings.driver.gpu);
        settings.dlss_files(native)
    }

    pub fn supports_ray_regeneration(&self, gpus: &[Gpu]) -> bool {
        self.family == Family::Radv && gpus.iter().any(rdna4)
    }

    pub fn choose(settings: &Settings, gpus: &[Gpu]) -> Self {
        let preferred = Self::preferred(settings, gpus);
        if settings.driver.vulkan != Vulkan::Auto
            || settings.driver.gpu.is_some()
            || settings.driver.overrides_icd()
            || preferred.family != Family::Radv
            || preferred.icd.as_ref().is_none_or(|icd| icd.is_file())
        {
            return preferred;
        }
        let bound = gpus.iter().any(|gpu| {
            gpu.vendor == NVIDIA
                && gpu.sysfs.join("driver").read_link().is_ok_and(|path| path.ends_with("nvidia"))
        });
        let fallback = Self::nvidia("patched RADV missing, NVIDIA driver available");
        if bound && fallback.icd.is_some() { fallback } else { preferred }
    }

    fn nvidia(reason: &str) -> Self {
        Self {
            family: Family::Nvidia,
            icd: Some(PathBuf::from(NVIDIA_ICD)).filter(|icd| icd.is_file()),
            reason: reason.to_owned(),
        }
    }

    pub fn preferred(settings: &Settings, gpus: &[Gpu]) -> Self {
        let named = |family, icd, reason: &str| Self {
            family,
            icd,
            reason: reason.to_owned(),
        };
        let has_nvidia = || gpus.iter().any(|gpu| gpu.vendor == NVIDIA) || nvidia_version().is_some();
        let patched = Some(settings.paths.radv_icd());
        match &settings.driver.vulkan {
            Vulkan::Radv => named(Family::Radv, patched, "driver.vulkan"),
            Vulkan::Host if has_nvidia() => Self::nvidia("driver.vulkan"),
            Vulkan::Host => named(Family::Radv, patched, "no NVIDIA GPU for driver.vulkan = host"),
            Vulkan::Manifest { icd, family } => named(*family, Some(icd.to_path_buf()), "driver.vulkan"),
            Vulkan::Auto => {
                match settings.driver.gpu.map(|card| card.vendor) {
                    Some(NVIDIA) => return Self::nvidia("driver.gpu"),
                    Some(AMD) => return named(Family::Radv, patched, "driver.gpu"),
                    _ => {}
                }
                let boot = gpus.iter().find(|gpu| gpu.boot).map(|gpu| gpu.vendor);
                let largest = gpus
                    .iter()
                    .filter(|gpu| gpu.memory > 0)
                    .max_by_key(|gpu| gpu.memory)
                    .map(|gpu| gpu.vendor);
                match (boot, largest) {
                    (Some(NVIDIA), _) => Self::nvidia("primary NVIDIA GPU"),
                    (Some(AMD), _) => named(Family::Radv, patched, "primary AMD GPU"),
                    (_, Some(NVIDIA)) => Self::nvidia("largest GPU is NVIDIA"),
                    (_, Some(AMD)) => named(Family::Radv, patched, "largest GPU is AMD"),
                    _ if has_nvidia() => Self::nvidia("NVIDIA GPU detected"),
                    _ => named(Family::Radv, patched, "no NVIDIA GPU detected"),
                }
            }
        }
    }

    pub fn problem(&self, settings: &Settings) -> Option<String> {
        let icd = self.icd.as_ref()?;
        if icd.is_file() {
            return None;
        }
        Some(match (&settings.driver.vulkan, self.family) {
            (Vulkan::Manifest { .. }, _) => format!("no Vulkan driver manifest at {}", icd.display()),
            (_, Family::Radv) => format!("no patched RADV at {}: pengvin setup builds it", icd.display()),
            _ => format!("no Vulkan driver manifest at {}", icd.display()),
        })
    }

    pub fn env(&self, settings: &Settings) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        let mut set = |key: &str, value: String| {
            env.insert(key.to_owned(), value);
        };
        if let Some(icd) = &self.icd {
            set("VK_DRIVER_FILES", icd.to_string_lossy().into_owned());
        }
        match self.family {
            Family::Radv => {
                set("MESA_SHADER_CACHE_DIR", settings.paths.mesa_cache().to_string_lossy().into_owned());
                set("MESA_SHADER_CACHE_MAX_SIZE", "32G".to_owned());
                set("RADV_EXPERIMENTAL", "transfer_queue".to_owned());
                set("radv_gfx12_hiz_wa", "partial".to_owned());
                set("RADV_PERFTEST", "localbos".to_owned());
            }
            Family::Nvidia => {
                let cache = settings.paths.nvidia_cache().to_string_lossy().into_owned();
                set("__GL_SHADER_DISK_CACHE", "1".to_owned());
                set("__GL_SHADER_DISK_CACHE_PATH", cache);
                set("__GL_SHADER_DISK_CACHE_SKIP_CLEANUP", "1".to_owned());
                set("__GL_SHADER_DISK_CACHE_MAX_SIZE", "10737418240".to_owned());
                set("__GL_SHADER_DISK_CACHE_SIZE", "12884901887".to_owned());
            }
        }
        for (key, value) in &settings.driver.env {
            set(key.as_str(), value.clone());
        }
        env
    }

    pub fn cache(&self, settings: &Settings) -> PathBuf {
        match self.family {
            Family::Radv => settings.paths.mesa_cache(),
            Family::Nvidia => settings.paths.nvidia_cache(),
        }
    }

    pub fn identity(&self, gpus: &[Gpu]) -> std::io::Result<String> {
        if self.family == Family::Nvidia
            && let Some(version) = nvidia_version()
        {
            let devices: Vec<String> = gpus
                .iter()
                .filter(|gpu| gpu.vendor == NVIDIA)
                .map(|gpu| format!("{}:{}", gpu.device, gpu.revision))
                .collect();
            return Ok(format!("nvidia {version} {}", devices.join(",")));
        }
        self.icd_identity()
    }

    pub(crate) fn icd_identity(&self) -> std::io::Result<String> {
        let Some(library) = self.icd.as_deref().and_then(library_of) else {
            let manifest = self.icd.as_deref().unwrap_or(Path::new("system"));
            return Ok(format!("{} {}", pengvin_core::config::name(&self.family), manifest.display()));
        };
        let mut hasher = blake3::Hasher::new();
        hasher.update_reader(std::fs::File::open(&library)?)?;
        Ok(format!("library {}", hasher.finalize().to_hex()))
    }
}

fn icd_library(manifest: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(manifest).ok()?;
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(PathBuf::from(json.get("ICD")?.get("library_path")?.as_str()?))
}

fn library_of(manifest: &Path) -> Option<PathBuf> {
    let library = icd_library(manifest)?;
    if library.is_absolute() {
        Some(library)
    } else if library.components().count() > 1 {
        Some(manifest.parent()?.join(library))
    } else {
        None
    }
}

pub fn cpu_page_tables() -> Option<i32> {
    let mode: i32 = std::fs::read_to_string(VM_UPDATE_MODE).ok()?.trim().parse().ok()?;
    (mode > 0 && mode & 1 == 1).then_some(mode)
}

pub fn mangohud_layer() -> bool {
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| pengvin_core::paths::home().join(".local/share"));
    let extra = std::env::var_os("VK_ADD_IMPLICIT_LAYER_PATH").unwrap_or_default();
    std::env::split_paths(&extra)
        .chain([
            data_home.join("vulkan/implicit_layer.d"),
            PathBuf::from("/etc/vulkan/implicit_layer.d"),
            PathBuf::from("/usr/share/vulkan/implicit_layer.d"),
        ])
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flat_map(|entries| entries.flatten())
        .any(|entry| {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            name.contains("mangohud") && name.ends_with(".json")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_dlss_requires_a_supported_driver_core_and_selected_rtx() {
        let rtx = Card { vendor: NVIDIA, device: 0x2684 };
        let gtx = Card { vendor: NVIDIA, device: 0x1f82 };
        let mut ngx = Ngx { driver: 470, core: true, cards: vec![(rtx.device, true)] };
        assert!(ngx.supports(None));
        ngx.cards.push((gtx.device, false));
        assert!(!ngx.supports(None));
        assert!(!ngx.supports(Some(gtx)));
        assert!(ngx.supports(Some(rtx)));
        ngx.core = false;
        assert!(!ngx.supports(Some(rtx)));
        ngx.core = true;
        ngx.driver = 469;
        assert!(!ngx.supports(Some(rtx)));
    }
}
