//! What stands between an NVIDIA card and NVK sharing the title's memory with it.

use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use object::Object;
use pengvin_core::config::en;

use super::driver::{Gpu, NVIDIA};
use crate::setup::tool;

/// The kernel side of an NVIDIA card, as NVK sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Module {
    /// The patched Nouveau module drives the card.
    Patched,
    /// The standard Nouveau module drives the card.
    Standard,
    /// Another kernel driver drives the card, named as the kernel names it.
    Other(String),
    /// No kernel driver drives the card.
    Unbound,
    /// Nouveau drives the card, but its render node did not answer.
    Unreadable,
}

impl Module {
    /// One sentence on what this means for running the title on NVK.
    pub fn advice(&self) -> String {
        match self {
            Self::Patched => "NVK can share the title's memory with this card.".to_owned(),
            Self::Standard => "NVK needs the patched Nouveau module to share the title's memory.".to_owned(),
            Self::Other(name) if name == "nvidia" => "The card runs NVIDIA's own driver: NVK needs the Nouveau module.".to_owned(),
            Self::Other(name) => format!("The card runs the {name} kernel driver: NVK needs the Nouveau module."),
            Self::Unbound => "No kernel driver runs the card: NVK needs the Nouveau module.".to_owned(),
            Self::Unreadable => "The card runs Nouveau, but PengVIn could not ask which module it is.".to_owned(),
        }
    }
}

/// The kernel side of an NVIDIA card.
pub fn of(gpu: &Gpu) -> Module {
    module(&gpu.sysfs, Path::new("/dev/dri"))
}

/// Whether the Nouveau module in the kernel is the one in `file`.
pub fn runs(file: &Path) -> bool {
    let Ok(notes) = std::fs::read("/sys/module/nouveau/notes/.note.gnu.build-id") else {
        return false;
    };
    let Ok(module) = std::fs::read(file) else {
        return false;
    };
    let id = object::File::parse(&*module).ok().and_then(|module| module.build_id().ok()?.map(<[u8]>::to_vec));
    id.is_some_and(|id| !id.is_empty() && notes.ends_with(&id))
}

fn module(sysfs: &Path, dev: &Path) -> Module {
    let Ok(link) = sysfs.join("driver").read_link() else {
        return Module::Unbound;
    };
    let name = link.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    if name != "nouveau" {
        return Module::Other(name);
    }
    let Some(file) = render_node(sysfs, dev) else {
        return Module::Unreadable;
    };
    match pengvin_linux::drm::nouveau_place_version(file.as_raw_fd()) {
        Ok(_) => Module::Patched,
        Err(libc::EINVAL) => Module::Standard,
        Err(_) => Module::Unreadable,
    }
}

fn render_node(sysfs: &Path, dev: &Path) -> Option<File> {
    let mut entries = std::fs::read_dir(sysfs.join("drm")).ok()?.flatten().map(|entry| entry.file_name());
    let node = entries.find(|name| name.to_string_lossy().starts_with("renderD"))?;
    OpenOptions::new().read(true).write(true).open(dev.join(node)).ok()
}

pub fn lost_work(gpu: &Gpu) -> bool {
    gpu.vendor == NVIDIA
        && render_node(&gpu.sysfs, Path::new("/dev/dri"))
            .and_then(|card| pengvin_linux::drm::nouveau_lost_channels(card.as_raw_fd()))
            .is_some_and(|channels| channels > 0)
}

/// The kernel driver a card runs, or should run, as the switch names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Driver {
    Nvidia,
    /// The Nouveau module of the running kernel.
    Nouveau,
    /// A Nouveau module from a file, such as the patched one.
    File,
    Unbound,
}

impl Driver {
    fn name(self) -> &'static str {
        match self {
            Self::Nvidia => "nvidia",
            Self::Nouveau => "nouveau",
            Self::File => "file",
            Self::Unbound => "none",
        }
    }

    fn rollback(self) -> Self {
        match self {
            Self::File => Self::Nouveau,
            driver => driver,
        }
    }

    /// The driver a card is on, if the switch may move it: a card that another driver holds, such as `vfio-pci`, or
    /// an unbound card reserved with `driver_override` in sysfs, is left alone.
    fn of(module: &Module) -> Option<Self> {
        match module {
            Module::Patched => Some(Self::File),
            Module::Standard | Module::Unreadable => Some(Self::Nouveau),
            Module::Other(name) if name == "nvidia" => Some(Self::Nvidia),
            Module::Other(_) => None,
            Module::Unbound => Some(Self::Unbound),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum Choice {
    /// Put the NVIDIA cards on Nouveau, which NVK runs on.
    Nouveau,
    /// Put the NVIDIA cards back on NVIDIA's own driver.
    Nvidia,
    /// Keep the switch to Nouveau just made. Without this, or a login, it goes back after three minutes.
    Keep,
}

#[derive(clap::Args)]
pub struct Args {
    #[arg(value_enum)]
    to: Choice,
    /// Load this Nouveau module instead of the standard one, such as the patched one that
    /// patches/nvidia/build-nouveau.sh builds.
    #[arg(long, value_name = "FILE")]
    module: Option<PathBuf>,
    /// Show the steps, and change nothing.
    #[arg(long)]
    dry_run: bool,
}

/// Why the cards cannot be switched.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Refusal {
    NoCard,
    Already(Driver),
    NoDesktopNvk,
    Missing(Vec<&'static str>),
    OtherKernel { file: String, kernel: String },
    Unsigned,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoCard => f.write_str("There is no NVIDIA card to switch."),
            Self::Already(Driver::Nvidia) => f.write_str("Every NVIDIA card already runs NVIDIA's driver."),
            Self::Already(_) => f.write_str("Every NVIDIA card already runs Nouveau."),
            Self::NoDesktopNvk => f.write_str(en(
                "The desktop needs your distribution’s NVK driver first: install vulkan-nouveau, or mesa-vulkan-drivers.",
            )),
            Self::Unsigned => f.write_str(en("Secure Boot blocks the module PengVIn builds. Turn it off in the BIOS.")),
            Self::Missing(modules) => write!(
                f,
                "The running kernel has no {} module, as after a kernel update: restart the computer first.",
                modules.join(", ")
            ),
            Self::OtherKernel { file, kernel } => {
                write!(f, "The module was built for kernel {file}, and this one is {kernel}: build it again.")
            }
        }
    }
}

/// What a switch needs from the machine, read before anyone is logged out.
struct Machine {
    desktop_nvk: bool,
    /// Kernel modules of the running kernel that are not installed.
    missing: Vec<&'static str>,
    /// The kernel the `--module` file was built for, and the running one.
    kernels: Option<(String, String)>,
    /// The kernel only loads modules signed by its distribution.
    signed_only: bool,
}

fn signed_only() -> bool {
    let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
    let locked = read("/sys/kernel/security/lockdown");
    read("/sys/module/module/parameters/sig_enforce").trim() == "Y" || !locked.is_empty() && !locked.contains("[none]")
}

/// Unloading a driver takes it from every card it runs, so all the NVIDIA cards it may move switch together.
fn refusal(cards: &[Driver], to: Driver, machine: &Machine) -> Option<Refusal> {
    let already = |card: &Driver| match to {
        Driver::Nouveau => matches!(card, Driver::Nouveau | Driver::File),
        // A file may be a newer build of the module the cards run, so it is always loaded again.
        Driver::File => false,
        _ => *card == to,
    };
    // The switch goes back to the driver each card had, so those have to be there too.
    let mut needed: Vec<&'static str> = Vec::new();
    for driver in cards.iter().copied().map(Driver::rollback).chain([to]) {
        let modules: &[&str] = match driver {
            Driver::Nvidia => &["nvidia_drm", "nvidia_uvm"],
            Driver::Nouveau => &["nouveau"],
            Driver::File | Driver::Unbound => &[],
        };
        needed.extend(modules.iter().filter(|module| machine.missing.contains(module)));
    }
    needed.sort_unstable();
    needed.dedup();
    if cards.is_empty() {
        Some(Refusal::NoCard)
    } else if cards.iter().all(already) {
        Some(Refusal::Already(to))
    } else if !needed.is_empty() {
        Some(Refusal::Missing(needed))
    } else if let Some((file, kernel)) = machine.kernels.as_ref().filter(|(file, kernel)| file != kernel) {
        Some(Refusal::OtherKernel { file: file.clone(), kernel: kernel.clone() })
    } else if to == Driver::File && machine.signed_only {
        Some(Refusal::Unsigned)
    } else if to != Driver::Nvidia && !machine.desktop_nvk {
        // On recent cards Mesa's OpenGL for Nouveau runs on NVK, so without it the desktop starts with a dark screen.
        Some(Refusal::NoDesktopNvk)
    } else {
        None
    }
}

fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Where the Vulkan loader finds the system's drivers, which the desktop uses.
const SYSTEM_ICD_DIRS: [&str; 3] = ["/etc/vulkan/icd.d", "/usr/local/share/vulkan/icd.d", "/usr/share/vulkan/icd.d"];

/// Whether the system has NVK for the desktop, not only PengVIn's own build.
fn desktop_nvk(host: &Path) -> bool {
    let dirs = SYSTEM_ICD_DIRS.map(|dir| host.join(dir.trim_start_matches('/')));
    dirs.iter().filter_map(|dir| std::fs::read_dir(dir).ok()).flatten().flatten().any(|entry| {
        std::fs::read_to_string(entry.path()).is_ok_and(|manifest| manifest.contains("libvulkan_nouveau"))
    })
}

/// The kernel a module was built for, from its vermagic.
fn built_for(module: &str) -> Option<String> {
    let out = tool::on_host("modinfo").args(["-F", "vermagic", module]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.split_whitespace().next().filter(|_| out.status.success()).map(str::to_owned)
}

/// The system service the switch runs as.
const UNIT: &str = "pengvin-driver";
/// Where `pengvin driver keep` leaves its answer for the switch that waits for it.
const KEEP: &str = "/run/pengvin-driver-keep";
/// Where `pengvin driver nvidia` asks a waiting switch to go back at once.
const BACK: &str = "/run/pengvin-driver-back";
const UNDONE: &str = "/run/pengvin-driver-undone";
const HIDDEN: &str = "/run/pengvin-driver-hidden";
/// How long a switch to Nouveau waits for a login, or `pengvin driver keep`, before it goes back.
const KEEP_SECONDS: u32 = 180;

/// A PCI slot name as sysfs writes it, such as `0000:01:00.0`, safe to put in a shell script as it is.
fn slot_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
}

/// The switch, run as root by a system service so it outlives the desktop it stops. `around` stops the desktop,
/// closes what still uses the cards, such as a desktop that runs as a user service and outlives the display manager,
/// and always starts the desktop again. When the cards do not reach the new driver, each goes back to the one it had.
/// A card that NVIDIA's driver refuses, such as one too old for it, goes back to Nouveau.
///
/// Other programs can load NVIDIA's driver at any moment. Such a load can block the unloading of that driver or make
/// loading it fail, so on the way back to it Nouveau is unloaded first, and going back is tried a few times.
///
/// A switch to Nouveau then waits: a login after the login screen showed keeps it, as does `pengvin driver keep`.
/// Without either within `KEEP_SECONDS`, as when the screen stays dark or the session started by itself, or when
/// `pengvin driver nvidia` asks, it goes back the same way. A switch to NVIDIA's driver, which every restart loads
/// anyway, does not wait. `cards` pairs each card with the driver it goes back to. `root` is empty on a real machine,
/// and `wait` is `KEEP_SECONDS` there.
fn script(root: &str, cards: &[(&str, Driver)], to: Driver, module: Option<&Path>, display_manager: bool, wait: u32) -> String {
    let file = match module {
        Some(file) => {
            let file = quoted(&file.to_string_lossy());
            format!("modprobe -a $(modinfo -F depends {file} | tr , ' ') && insmod {file}")
        }
        None => "false".to_owned(),
    };
    let cards = cards.iter().map(|(slot, driver)| format!("{slot}={}", driver.rollback().name())).collect::<Vec<_>>().join(" ");
    let root = quoted(root);
    let waits = u8::from(to != Driver::Nvidia);
    let to = to.name();
    let dm = u8::from(display_manager);
    let icds = SYSTEM_ICD_DIRS.join(" ");
    format!(
        r#"set -u
root={root}
cards="{cards}"
keep="$root{KEEP}"
back="$root{BACK}"
undone="$root{UNDONE}"
hidden="$root{HIDDEN}"
log() {{ echo "pengvin driver: $*"; }}
slots() {{ for c in $cards; do echo "$c" | sed 's/=.*//'; done; }}
had() {{ for c in $cards; do echo "$c" | sed 's/.*=//'; done; }}
driver() {{ l=$(readlink "$root/sys/bus/pci/devices/$1/driver" 2>/dev/null) && basename "$l"; }}
now() {{ for s in $(slots); do echo "$s $(driver "$s" || echo none)"; done | tr '\n' ' '; }}
claim() {{ for c in $cards; do case ${{1:-$(echo "$c" | sed 's/.*=//')}} in nouveau|file) d=nouveau ;; *) d= ;; esac; echo "$d" > "$root/sys/bus/pci/devices/$(echo "$c" | sed 's/=.*//')/driver_override"; done; }}
bound() {{ for s in $(slots); do [ -n "$(driver "$s")" ] || return 1; done; }}
wait_bound() {{ for _ in $(seq 25); do bound && return 0; sleep 0.4; done; return 1; }}
on() {{ for s in $(slots); do [ "$(driver "$s")" = "$1" ] || return 1; done; }}
any_on() {{ for s in $(slots); do [ "$(driver "$s")" = "$1" ] && return 0; done; return 1; }}
loaded() {{ [ -e "$root/sys/module/$1" ]; }}
consoles() {{ for v in "$root"/sys/class/vtconsole/vtcon*; do grep -q 'frame buffer' "$v/name" 2>/dev/null && echo "$1" > "$v/bind"; done; }}
settle() {{ for m in nvidia_drm nouveau; do for _ in $(seq 25); do [ "$(cat "$root/sys/module/$m/refcnt" 2>/dev/null || echo 0)" = 0 ] && break; sleep 0.4; done; done; }}
nodes() {{ for s in $(slots); do for n in "$root/sys/bus/pci/devices/$s/drm/"card* "$root/sys/bus/pci/devices/$s/drm/"renderD*; do [ -e "$n" ] && echo "/dev/dri/$(basename "$n")"; done; done; }}
uses() {{ for fd in "$1"/fd/*; do t=$(readlink "$fd" 2>/dev/null) || continue; case $t in /dev/nvidia*) return 0 ;; esac; for x in $2; do [ "$t" = "$x" ] && return 0; done; done; return 1; }}
holders() {{ n=$(nodes); for p in "$root"/proc/[0-9]*; do case $(cat "$p/comm" 2>/dev/null) in systemd|systemd-logind) continue ;; esac; [ "$(basename "$p")" = $$ ] || ! uses "$p" "$n" || basename "$p"; done; }}
stopped_sys=""
stop_owners() {{
    for p in $1; do
        cg=$(sed -n 's/^0:://p' "$root/proc/$p/cgroup" 2>/dev/null) || continue
        case $cg in
            /system.slice/*.service)
                unit=${{cg##*/}}
                case $unit in {UNIT}.service|display-manager.service|nvidia-persistenced.service|nvidia-powerd.service) continue ;; esac
                case " $stopped_sys " in *" $unit "*) continue ;; esac
                log "stopping service $unit"
                systemctl stop "$unit" 2>/dev/null && stopped_sys="$stopped_sys $unit"
                ;;
            /user.slice/user-*.slice/user@*.service/*.service)
                uid=${{cg#/user.slice/user-}}
                uid=${{uid%%.slice/*}}
                unit=${{cg##*/}}
                log "stopping user $uid service $unit"
                systemctl --machine="${{uid}}@.host" --user stop "$unit" 2>/dev/null
                ;;
        esac
    done
}}
close() {{
    pids=$(holders)
    [ -n "$pids" ] || return 0
    stop_owners "$pids"
    pids=$(holders)
    [ -n "$pids" ] || return 0
    log "closing what still uses the cards: $(for p in $pids; do cat "$root/proc/$p/comm" 2>/dev/null; done | tr '\n' ' ')"
    env kill $pids 2>/dev/null
    for _ in $(seq 25); do [ -n "$(holders)" ] || return 0; sleep 0.4; done
    env kill -9 $(holders) 2>/dev/null
}}
probe() {{ for s in $(slots); do [ -n "$(driver "$s")" ] || echo "$s" > "$root/sys/bus/pci/drivers_probe" 2>/dev/null; done; }}
load() {{ case $1 in nvidia) modprobe nvidia_drm && modprobe nvidia_uvm ;; nouveau) modprobe nouveau ;; file) {file} ;; none) true ;; esac && probe; }}
drop() {{ for m in nvidia_drm nvidia_modeset nvidia_uvm nvidia nouveau; do if loaded "$m"; then rmmod "$m" || return 1; fi; done; }}
reach() {{
    wait_bound
    if [ "$1" = nvidia ] && ! bound; then
        for s in $(slots); do [ -n "$(driver "$s")" ] || log "NVIDIA's driver did not take $s, so it goes back to Nouveau"; done
        load nouveau
        wait_bound
    fi
    case $1 in nvidia) bound && any_on nvidia ;; *) on nouveau ;; esac
}}
returned() {{
    for c in $cards; do case $c in *=none) ;; *) [ "$(driver "${{c%=*}}")" = "${{c#*=}}" ] || return 1 ;; esac; done
    ! any_on nvidia || {{ loaded nvidia_drm && loaded nvidia_uvm; }}
}}
restore() {{
    claim ""
    for n in 1 2 3 4 5; do
        if had | grep -qx nvidia && loaded nouveau; then rmmod nouveau; fi
        drop || [ $n != 5 ] || log "a driver did not unload: $(holders | tr '\n' ' ')"
        for d in nvidia nouveau; do had | grep -qx "$d" && load "$d"; done
        [ $n != 1 ] || wait_bound
        returned && break
        sleep 0.4
    done
    [ -n "$reason" ] && any_on nvidia && echo "$reason" > "$undone"
    log "the NVIDIA cards run: $(now)"
}}
move() {{
    claim "$1"
    if drop && load "$1" && reach "$1"; then log "the NVIDIA cards run $(driver "$(slots | head -n 1)")"; return 0; fi
    log "the switch failed with the cards on: $(now), so each goes back to the driver it had"
    close
    restore
    return 1
}}
hide() {{
    for icds in {icds}; do for d in "$root$icds" "$root${{icds%icd.d}}implicit_layer.d"; do
        files=$(grep -ls libGLX_nvidia "$d"/*.json) || continue
        mkdir -p "$hidden$d/new" "$hidden$d/work"
        chcon --reference="$d" "$hidden$d/new" 2>/dev/null
        if mount -t overlay pengvin-driver -o "lowerdir=$d,upperdir=$hidden$d/new,workdir=$hidden$d/work" "$d"; then
            rm -f $files
        else
            rm -rf "$hidden$d"
            for f in $files; do mount --bind /dev/null "$f"; done
        fi
        log "hiding NVIDIA's Vulkan from the desktop: $(echo $files)"
    done; done
}}
show() {{
    for icds in {icds}; do for d in "$root$icds" "$root${{icds%icd.d}}implicit_layer.d"; do
        for f in "$d"/*.json; do [ -c "$f" ] && umount -l "$f"; done
        [ -d "$hidden$d" ] && umount -l "$d" 2>/dev/null
    done; done
    rm -rf "$hidden"
}}
services="nvidia-persistenced nvidia-powerd"
around() {{
    stopped_sys=""
    for unit in $services; do systemctl stop "$unit" 2>/dev/null; done
    [ {dm} = 0 ] || systemctl stop display-manager
    close
    consoles 0
    settle
    "$@"
    result=$?
    consoles 1
    if any_on nvidia; then show; else hide; fi
    if any_on nvidia; then for unit in $services; do systemctl is-enabled -q "$unit" 2>/dev/null && systemctl start "$unit"; done; fi
    for unit in $stopped_sys; do systemctl start "$unit" 2>/dev/null; done
    [ {dm} = 0 ] || systemctl start display-manager
    return $result
}}
sessions() {{ loginctl list-sessions --no-legend 2>/dev/null | while read -r id _; do echo "$id"; done | tr '\n' ' '; }}
rm -f "$keep" "$back" "$undone"
before=$(sessions)
reason=failed
around move {to} || exit 1
[ {waits} = 1 ] || exit 0
greeted=0
why="nobody logged in after the login screen within {wait} seconds"
for _ in $(seq {wait}); do
    sleep 1
    if [ -e "$keep" ]; then rm -f "$keep"; log "kept"; exit 0; fi
    if [ -e "$back" ]; then rm -f "$back"; why="asked to go back"; break; fi
    for id in $(sessions); do
        case " $before " in *" $id "*) continue ;; esac
        case $(loginctl show-session "$id" -p Class --value) in
            greeter) greeted=1 ;;
            user) if [ $greeted = 1 ]; then case $(loginctl show-session "$id" -p Type --value) in wayland|x11) log "kept: someone logged in to the desktop"; exit 0 ;; esac; fi ;;
        esac
    done
done
log "$why, so each card goes back to the driver it had"
[ "$why" = "asked to go back" ] && reason= || reason=late
around restore
"#
    )
}

/// A switch that nothing seen on this computer rules out.
struct Prepared {
    script: String,
    had: Vec<Driver>,
    display_manager: bool,
}

impl Prepared {
    fn command(&self) -> [&str; 7] {
        ["systemd-run", "--unit=pengvin-driver", "--collect", "--quiet", "/bin/sh", "-c", &self.script]
    }
}

/// Whether sysfs has a `driver_override` reserving this PCI device for another driver (for example `vfio-pci`
/// for a VM). Linux prints `(null)` when no override is set; `nouveau` and `nvidia` stay switchable so an
/// interrupted switch can still recover.
fn reserved_override(sysfs: &Path) -> bool {
    std::fs::read_to_string(sysfs.join("driver_override")).ok().is_some_and(|text| {
        let name = text.trim();
        !name.is_empty() && !matches!(name, "(null)" | "nouveau" | "nvidia")
    })
}

fn prepare(to: Driver, module: Option<&Path>) -> Result<Prepared, String> {
    // The service runs in /, so a relative path would name another file there.
    let module = match module.map(|file| (file, std::fs::canonicalize(file))) {
        Some((_, Ok(file))) if file.is_file() => Some(file),
        Some((file, _)) => return Err(format!("There is no Nouveau module at {}.", file.display())),
        None => None,
    };
    let gpus = super::driver::gpus();
    let cards: Vec<(&Gpu, Driver)> = gpus
        .iter()
        .filter(|gpu| gpu.vendor == NVIDIA)
        .filter_map(|gpu| {
            let module = module_of(gpu);
            if module == Module::Unbound && reserved_override(&gpu.sysfs) {
                return None;
            }
            Some((gpu, Driver::of(&module)?))
        })
        .collect();
    let slots: Vec<String> = cards
        .iter()
        .filter_map(|(gpu, _)| gpu.sysfs.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    if slots.len() != cards.len() || !slots.iter().all(|slot| slot_name(slot)) {
        return Err("An NVIDIA card has a PCI address PengVIn cannot read.".to_owned());
    }
    let had: Vec<Driver> = cards.iter().map(|(_, driver)| *driver).collect();
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default().trim().to_owned();
    let machine = Machine {
        desktop_nvk: desktop_nvk(&tool::host()),
        missing: ["nvidia_drm", "nvidia_uvm", "nouveau"].into_iter().filter(|name| built_for(name).is_none()).collect(),
        kernels: module.as_ref().map(|file| (built_for(&file.to_string_lossy()).unwrap_or_default(), kernel)),
        signed_only: signed_only(),
    };
    if let Some(refusal) = refusal(&had, to, &machine) {
        return Err(refusal.to_string());
    }
    let back: Vec<_> = slots.iter().map(String::as_str).zip(had.iter().copied()).collect();
    let display_manager = tool::on_host("systemctl")
        .args(["cat", "display-manager.service"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    // systemd fills in `${...}` in a service's command itself, unless each dollar sign is doubled.
    let script = script("", &back, to, module.as_deref(), display_manager, KEEP_SECONDS).replace('$', "$$");
    Ok(Prepared { script, had, display_manager })
}

pub enum Asked {
    Done,
    Dismissed,
    Failed(String),
}

/// Asks for the administrator's password in a window, then moves the cards to the Nouveau module in `module`, or back
/// to NVIDIA's driver without one. The desktop ends a moment later.
pub fn ask(module: Option<&Path>) -> Asked {
    let waiting = pending();
    if waiting && module.is_some() {
        return Asked::Failed(en("A switch is still waiting for you to log in.").to_owned());
    }
    let mut command = tool::on_host("pkexec");
    if waiting {
        command.args(["touch", BACK]);
    } else {
        match prepare(if module.is_some() { Driver::File } else { Driver::Nvidia }, module) {
            Ok(prepared) if !prepared.display_manager => {
                return Asked::Failed(en("This PC has no login screen to come back to. Use “pengvin driver” from a console.").to_owned());
            }
            Ok(prepared) => command.args(prepared.command()),
            Err(why) => return Asked::Failed(why),
        };
    }
    as_root(command)
}

/// Keeps the switch that is waiting, for a desktop that came back without a login screen.
pub fn keep() -> Asked {
    let mut command = tool::on_host("pkexec");
    command.args(["touch", KEEP]);
    as_root(command)
}

fn as_root(mut command: Command) -> Asked {
    const DISMISSED: i32 = 126;
    const REFUSED: i32 = 127;
    let output = match command.stdin(Stdio::null()).output() {
        Ok(output) => output,
        Err(error) => return Asked::Failed(error.to_string()),
    };
    match output.status.code() {
        Some(0) => Asked::Done,
        Some(DISMISSED) => Asked::Dismissed,
        Some(REFUSED) => Asked::Failed(en("This desktop didn’t ask for your password.").to_owned()),
        _ => {
            let said = String::from_utf8_lossy(&output.stderr);
            tracing::warn!(status = %output.status, said = %said.trim(), "the driver switch did not start");
            Asked::Failed(said.lines().next().unwrap_or(en("The switch did not start.")).to_owned())
        }
    }
}

fn sudo(args: &[&str]) -> bool {
    tool::on_host("sudo").args(args).status().is_ok_and(|status| status.success())
}

pub fn undone() -> Option<&'static str> {
    match std::fs::read_to_string(tool::host().join(UNDONE.trim_start_matches('/'))).ok()?.trim() {
        "late" => Some(en("Nobody kept the driver within 3 minutes, so NVIDIA’s came back.")),
        "failed" => Some(en("The switch failed, so NVIDIA’s driver came back.")),
        _ => None,
    }
}

/// Whether a switch to Nouveau waits to be kept.
pub fn pending() -> bool {
    tool::on_host("systemctl").args(["is-active", "-q", UNIT]).status().is_ok_and(|status| status.success())
}

/// Switches the NVIDIA cards between NVIDIA's driver and Nouveau without a reboot: the desktop is stopped and
/// started again, so the person logs in again on the same screen.
pub fn switch(args: Args) -> std::process::ExitCode {
    use std::io::Write;
    let to = match (args.to, &args.module) {
        (Choice::Keep, _) => {
            if !pending() {
                eprintln!("No switch is waiting to be kept.");
                return std::process::ExitCode::from(2);
            }
            if sudo(&["touch", KEEP]) {
                return std::process::ExitCode::SUCCESS;
            }
            eprintln!("The switch could not be kept, so it goes back after three minutes.");
            return std::process::ExitCode::from(10);
        }
        (Choice::Nvidia, _) if pending() => {
            if sudo(&["touch", BACK]) {
                println!("The cards go back to the driver they had. Log in again once the login screen shows.");
                return std::process::ExitCode::SUCCESS;
            }
            eprintln!("The waiting switch could not be asked to go back.");
            return std::process::ExitCode::from(10);
        }
        (_, _) if pending() => {
            eprintln!("A switch is still waiting: keep it with `pengvin driver keep`, or undo it with `pengvin driver nvidia`.");
            return std::process::ExitCode::from(2);
        }
        (Choice::Nvidia, _) => Driver::Nvidia,
        (Choice::Nouveau, Some(_)) => Driver::File,
        (Choice::Nouveau, None) => Driver::Nouveau,
    };
    let prepared = match prepare(to, args.module.as_deref()) {
        Ok(prepared) => prepared,
        Err(why) => {
            eprintln!("{why}");
            return std::process::ExitCode::from(2);
        }
    };
    let Prepared { script, had, display_manager } = &prepared;
    if args.dry_run {
        print!("{script}");
        return std::process::ExitCode::SUCCESS;
    }
    if had.contains(&Driver::File) {
        eprintln!("If the switch fails, PengVIn loads the Nouveau module installed for this kernel.");
    }
    let question = match (to, display_manager) {
        (Driver::Nvidia, _) => {
            "Programs using the NVIDIA cards close, and you are logged out, while the cards switch. Continue? [y/N] "
        }
        (_, true) => {
            "Programs using the NVIDIA cards close, and you are logged out, while the cards switch. Log in again within \
             three minutes to keep the switch; otherwise the cards switch back. If the desktop does not work, run \
             `pengvin driver nvidia` from a text console (Ctrl+Alt+F3), or restart the computer. Continue? [y/N] "
        }
        (_, false) => {
            "Programs using the NVIDIA cards close, including a desktop started from a console, while the cards \
             switch. Run `pengvin driver keep` within three minutes to keep the switch; otherwise the cards switch \
             back. Continue? [y/N] "
        }
    };
    print!("{question}");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() || !answer.trim().eq_ignore_ascii_case("y") {
        return std::process::ExitCode::SUCCESS;
    }
    if sudo(&prepared.command()) {
        println!("Switching. `journalctl -u {UNIT}` shows how it went.");
        std::process::ExitCode::SUCCESS
    } else {
        eprintln!("The switch did not start.");
        std::process::ExitCode::from(10)
    }
}

fn module_of(gpu: &Gpu) -> Module {
    module(&gpu.sysfs, Path::new("/dev/dri"))
}
