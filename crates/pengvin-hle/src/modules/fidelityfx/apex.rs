use super::win::{heap_alloc, module_a, process_heap};
use pengvin_gpu::vk::dlssg::apex;
use pengvin_loader::{ImportResolver, Provenance, Resolution};
use pengvin_pe::ImportSymbol;
use pengvin_win32 as win;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static OFFERED: OnceLock<PathBuf> = OnceLock::new();
static ATTACHED: OnceLock<Result<(), String>> = OnceLock::new();

pub fn offer(dir: &Path) {
    if let Ok(abs) = std::path::absolute(dir) {
        let _ = OFFERED.set(abs);
        pengvin_gpu::external::apex::offer();
    }
}

pub fn request(dir: &Path) {
    offer(dir);
    pengvin_gpu::external::apex::request();
}

pub(super) fn offered_dir() -> Option<&'static Path> {
    OFFERED.get().map(PathBuf::as_path)
}

pub fn attach(dir: &Path) -> Result<(), String> {
    ATTACHED
        .get_or_init(|| attach_once(dir))
        .clone()
}

fn attach_once(dir: &Path) -> Result<(), String> {
    if !apex::has_models(dir) {
        return Err(format!(
            "Apex NR 0.2.0 models missing from {}",
            dir.display()
        ));
    }
    let resolver = Compat(crate::HleResolver::default());
    let (base, modules) =
        unsafe { pengvin_loader::load_late(apex::DLL, dir, &|_| false, &resolver, false) }
            .map_err(|e| e.to_string())?
            .ok_or("missing Apex NR provider")?;
    let module = modules
        .iter()
        .find(|m| m.base == base)
        .ok_or("another anr.dll is already loaded")?;
    if !module.bound.missing.is_empty() {
        return Err(format!(
            "Apex NR missing imports: {:?}",
            module.bound.missing
        ));
    }
    crate::runtime::set_image_path(base, &dir.join(apex::DLL));
    unsafe {
        apex::install(
            |name| pengvin_loader::proc_address(base, name, &|_, _| None),
            dir,
        )
    }
}

struct Compat(crate::HleResolver);

impl ImportResolver for Compat {
    fn accepts_late_image(&self, image: &[u8]) -> bool {
        apex::verify(image)
    }

    fn resolve(&self, dll: &str, symbol: &ImportSymbol) -> Resolution {
        if dll.eq_ignore_ascii_case("d3d12.dll") || dll.eq_ignore_ascii_case("dxgi.dll") {
            return Resolution::Found {
                address: unsupported_hresult as *const () as usize,
                provenance: Provenance::Hle,
            };
        }
        let name = symbol.to_string();
        let address = match name.as_str() {
            "GetModuleHandleExA" => module_a as *const (),
            "GetProcessHeap" => process_heap as *const (),
            "HeapAlloc" => heap_alloc as *const (),
            "HeapFree" => heap_free as *const (),
            "HeapSize" => heap_size as *const (),
            "HeapReAlloc" => heap_resize as *const (),
            "VirtualProtect" => super::win::vprotect as *const (),
            "FindClose" => win::fs::FindClose as *const (),
            "CreateWaitableTimerW" => create_waitable_timer as *const (),
            "SetWaitableTimer" => win::sync::SetWaitableTimer as *const (),
            "AreFileApisANSI" => ansi as *const (),
            "GetEnvironmentStringsW" => environment as *const (),
            "FreeEnvironmentStringsW" => free_environment as *const (),
            "CreateToolhelp32Snapshot" | "GetTimeZoneInformation" => invalid as *const (),
            "FreeLibraryAndExitThread" => exit_thread as *const (),
            "GetUserDefaultLCID" => locale as *const (),
            "DisplayConfigGetDeviceInfo"
            | "GetDisplayConfigBufferSizes"
            | "QueryDisplayConfig" => win32_not_supported as *const (),
            "GetAsyncKeyState"
            | "GetKeyNameTextA"
            | "MapVirtualKeyA"
            | "GetConsoleMode"
            | "GetConsoleOutputCP"
            | "GetConsoleScreenBufferInfo"
            | "ReadConsoleW"
            | "WriteConsoleA"
            | "WriteConsoleW"
            | "SetConsoleCtrlHandler"
            | "SetConsoleTextAttribute"
            | "SetStdHandle"
            | "EnumSystemLocalesW"
            | "GetDateFormatW"
            | "GetTimeFormatW"
            | "GetLocaleInfoW"
            | "IsValidLocale"
            | "IsValidCodePage"
            | "CompareStringW"
            | "LCMapStringW"
            | "GetShortPathNameW"
            | "GetSystemDirectoryW"
            | "GetThreadTimes"
            | "K32EnumProcessModules"
            | "Module32FirstW"
            | "Module32NextW"
            | "HeapQueryInformation"
            | "FindResourceW"
            | "LoadResource"
            | "LockResource"
            | "SizeofResource" => unsupported as *const (),
            _ => return self.0.resolve(dll, symbol),
        };
        Resolution::Found {
            address: address as usize,
            provenance: Provenance::Hle,
        }
    }
}

extern "win64" fn unsupported() -> usize {
    win::thread::set_last_error(50);
    0
}
extern "win64" fn unsupported_hresult() -> u32 {
    0x8000_4001 // E_NOTIMPL
}
extern "win64" fn win32_not_supported() -> u32 {
    50 // ERROR_NOT_SUPPORTED
}
extern "win64" fn invalid() -> usize {
    win::thread::set_last_error(50);
    usize::MAX
}
extern "win64" fn ansi() -> i32 {
    1
}
extern "win64" fn locale() -> u32 {
    0x409
}
extern "win64" fn environment() -> *mut u16 {
    unsafe { libc::calloc(2, 2).cast() }
}
unsafe extern "win64" fn free_environment(p: *mut c_void) -> i32 {
    unsafe { libc::free(p) };
    1
}
extern "win64" fn exit_thread(_: usize, code: u32) -> ! {
    win::thread::ExitThread(code)
}
unsafe extern "win64" fn create_waitable_timer(
    attrs: *const c_void,
    manual_reset: i32,
    name: *const u16,
) -> *mut c_void {
    let flags = if manual_reset != 0 { 1 } else { 0 };
    unsafe { win::sync::CreateWaitableTimerExW(attrs, name, flags, 0x1F_0003) }
}
unsafe extern "win64" fn heap_free(heap: usize, _: u32, p: *mut c_void) -> i32 {
    if heap != process_heap() {
        return 0;
    }
    unsafe { apex::free(p) };
    1
}
unsafe extern "win64" fn heap_size(heap: usize, _: u32, p: *mut c_void) -> usize {
    if heap != process_heap() || p.is_null() {
        return usize::MAX;
    }
    unsafe { libc::malloc_usable_size(p) }
}
unsafe extern "win64" fn heap_resize(
    heap: usize,
    flags: u32,
    p: *mut c_void,
    n: usize,
) -> *mut c_void {
    if heap != process_heap() || p.is_null() || flags & 16 != 0 {
        return std::ptr::null_mut();
    }
    let old = if flags & 8 != 0 {
        unsafe { libc::malloc_usable_size(p) }
    } else {
        0
    };
    let grown = unsafe { libc::realloc(p, n.max(1)) };
    if !grown.is_null() && flags & 8 != 0 && n > old {
        unsafe { std::ptr::write_bytes(grown.cast::<u8>().add(old), 0, n - old) };
    }
    grown
}
