//! What stands between an NVIDIA card and NVK sharing the title's memory with it.

use std::fs::OpenOptions;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use super::driver::{Gpu, NVIDIA};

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
            Self::Standard => "NVK will copy the title's memory: it needs the Nouveau module that \
                               patches/nvidia/build-nouveau.sh builds, and the card runs the standard one."
                .to_owned(),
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

fn module(sysfs: &Path, dev: &Path) -> Module {
    let Ok(link) = sysfs.join("driver").read_link() else {
        return Module::Unbound;
    };
    let name = link.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    if name != "nouveau" {
        return Module::Other(name);
    }
    let node = std::fs::read_dir(sysfs.join("drm")).ok().and_then(|entries| {
        entries.flatten().map(|entry| entry.file_name()).find(|name| name.to_string_lossy().starts_with("renderD"))
    });
    let Some(file) = node.and_then(|node| OpenOptions::new().read(true).write(true).open(dev.join(node)).ok()) else {
        return Module::Unreadable;
    };
    match pengvin_linux::drm::nouveau_place_version(file.as_raw_fd()) {
        Ok(_) => Module::Patched,
        Err(libc::EINVAL) => Module::Standard,
        Err(_) => Module::Unreadable,
    }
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

    /// The driver a card is on, if the switch may move it: a card that another driver holds, such as `vfio-pci`, is
    /// left alone.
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
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoCard => f.write_str("There is no NVIDIA card to switch."),
            Self::Already(Driver::Nvidia) => f.write_str("Every NVIDIA card already runs NVIDIA's driver."),
            Self::Already(_) => f.write_str("Every NVIDIA card already runs Nouveau."),
            Self::NoDesktopNvk => f.write_str(
                "The desktop cannot draw on Nouveau without your distribution's NVK driver: install it first \
                 (vulkan-nouveau, or mesa-vulkan-drivers).",
            ),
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
    for driver in cards.iter().chain([&to]) {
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
fn desktop_nvk(dirs: &[&str]) -> bool {
    dirs.iter().filter_map(|dir| std::fs::read_dir(dir).ok()).flatten().flatten().any(|entry| {
        std::fs::read_to_string(entry.path()).is_ok_and(|manifest| manifest.contains("libvulkan_nouveau"))
    })
}

/// The kernel a module was built for, from its vermagic.
fn built_for(module: &str) -> Option<String> {
    let out = std::process::Command::new("modinfo").args(["-F", "vermagic", module]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.split_whitespace().next().filter(|_| out.status.success()).map(str::to_owned)
}

/// The system service the switch runs as.
const UNIT: &str = "pengvin-driver";
/// Where `pengvin driver keep` leaves its answer for the switch that waits for it.
const KEEP: &str = "/run/pengvin-driver-keep";
/// Where `pengvin driver nvidia` asks a waiting switch to go back at once.
const BACK: &str = "/run/pengvin-driver-back";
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
    let cards = cards.iter().map(|(slot, driver)| format!("{slot}={}", driver.name())).collect::<Vec<_>>().join(" ");
    let root = quoted(root);
    let waits = u8::from(to != Driver::Nvidia);
    let to = to.name();
    let dm = u8::from(display_manager);
    format!(
        r#"set -u
root={root}
cards="{cards}"
keep="$root{KEEP}"
back="$root{BACK}"
log() {{ echo "pengvin driver: $*"; }}
slots() {{ for c in $cards; do echo "$c" | sed 's/=.*//'; done; }}
had() {{ for c in $cards; do echo "$c" | sed 's/.*=//'; done; }}
driver() {{ l=$(readlink "$root/sys/bus/pci/devices/$1/driver" 2>/dev/null) && basename "$l"; }}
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
close() {{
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
restore() {{
    drop || log "a driver did not unload: $(holders | tr '\n' ' ')"
    for d in nvidia file nouveau; do had | grep -qx "$d" && load "$d"; done
    wait_bound
    log "the NVIDIA cards run: $(for s in $(slots); do echo "$s $(driver "$s" || echo none)"; done | tr '\n' ' ')"
}}
move() {{
    if drop && load "$1" && reach "$1"; then log "the NVIDIA cards run $(driver "$(slots | head -n 1)")"; return 0; fi
    log "the switch failed, so each card goes back to the driver it had"
    close
    restore
    return 1
}}
services="nvidia-persistenced nvidia-powerd"
around() {{
    for unit in $services; do systemctl stop "$unit" 2>/dev/null; done
    [ {dm} = 0 ] || systemctl stop display-manager
    close
    consoles 0
    settle
    "$@"
    result=$?
    consoles 1
    if any_on nvidia; then for unit in $services; do systemctl is-enabled -q "$unit" 2>/dev/null && systemctl start "$unit"; done; fi
    [ {dm} = 0 ] || systemctl start display-manager
    return $result
}}
sessions() {{ loginctl list-sessions --no-legend 2>/dev/null | while read -r id _; do echo "$id"; done | tr '\n' ' '; }}
rm -f "$keep" "$back"
before=$(sessions)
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
around restore
"#
    )
}

fn sudo(args: &[&str]) -> bool {
    std::process::Command::new("sudo").args(args).status().is_ok_and(|status| status.success())
}

fn pending() -> bool {
    std::process::Command::new("systemctl").args(["is-active", "-q", UNIT]).status().is_ok_and(|status| status.success())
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
    // The service runs in /, so a relative path would name another file there.
    let module = match args.module.as_deref().map(std::fs::canonicalize) {
        Some(Ok(file)) if file.is_file() => Some(file),
        Some(_) => {
            eprintln!("There is no Nouveau module at {}.", args.module.unwrap_or_default().display());
            return std::process::ExitCode::from(2);
        }
        None => None,
    };
    let gpus = super::driver::gpus();
    let cards: Vec<(&Gpu, Driver)> = gpus
        .iter()
        .filter(|gpu| gpu.vendor == NVIDIA)
        .filter_map(|gpu| Some((gpu, Driver::of(&module_of(gpu))?)))
        .collect();
    let slots: Vec<String> = cards
        .iter()
        .filter_map(|(gpu, _)| gpu.sysfs.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    if slots.len() != cards.len() || !slots.iter().all(|slot| slot_name(slot)) {
        eprintln!("An NVIDIA card has a PCI address PengVIn cannot read.");
        return std::process::ExitCode::from(2);
    }
    let had: Vec<Driver> = cards.iter().map(|(_, driver)| *driver).collect();
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default().trim().to_owned();
    let machine = Machine {
        desktop_nvk: desktop_nvk(&SYSTEM_ICD_DIRS),
        missing: ["nvidia_drm", "nvidia_uvm", "nouveau"].into_iter().filter(|name| built_for(name).is_none()).collect(),
        kernels: module.as_ref().map(|file| (built_for(&file.to_string_lossy()).unwrap_or_default(), kernel)),
    };
    if let Some(refusal) = refusal(&had, to, &machine) {
        eprintln!("{refusal}");
        return std::process::ExitCode::from(2);
    }
    // A card on a module file goes back to that file only when it is the one given; otherwise to the standard one.
    let back: Vec<(&str, Driver)> = slots
        .iter()
        .zip(&had)
        .map(|(slot, driver)| (slot.as_str(), if *driver == Driver::File && module.is_none() { Driver::Nouveau } else { *driver }))
        .collect();
    let display_manager = std::process::Command::new("systemctl")
        .args(["cat", "display-manager.service"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    let script = script("", &back, to, module.as_deref(), display_manager, KEEP_SECONDS);
    if args.dry_run {
        print!("{script}");
        return std::process::ExitCode::SUCCESS;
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
    let unit = format!("--unit={UNIT}");
    if sudo(&["systemd-run", &unit, "--collect", "--quiet", "/bin/sh", "-c", &script]) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_driver_bound_to_the_card_decides_what_is_asked() {
        let cases = [
            ("no driver", None, Module::Unbound),
            ("NVIDIA's driver", Some("nvidia"), Module::Other("nvidia".to_owned())),
            ("passed through", Some("vfio-pci"), Module::Other("vfio-pci".to_owned())),
            ("Nouveau without a render node", Some("nouveau"), Module::Unreadable),
        ];
        for (name, driver, want) in cases {
            let dir = tempfile::tempdir().unwrap();
            let sysfs = dir.path().join("0000:01:00.0");
            std::fs::create_dir_all(sysfs.join("drm")).unwrap();
            if let Some(driver) = driver {
                std::os::unix::fs::symlink(format!("../../../bus/pci/drivers/{driver}"), sysfs.join("driver")).unwrap();
            }
            assert_eq!(module(&sysfs, &dir.path().join("dev")), want, "{name}");
        }
    }

    #[test]
    fn a_card_another_driver_holds_is_left_alone() {
        assert_eq!(Driver::of(&Module::Other("vfio-pci".to_owned())), None);
        assert_eq!(Driver::of(&Module::Unbound), Some(Driver::Unbound));
        assert_eq!(Driver::of(&Module::Patched), Some(Driver::File));
    }

    #[test]
    fn a_switch_is_refused_when_it_cannot_end_on_the_asked_driver() {
        use Driver::*;
        let ready = || Machine { desktop_nvk: true, missing: vec![], kernels: None };
        let cases = [
            ("no card", vec![], Nouveau, ready(), Some(Refusal::NoCard)),
            ("already Nouveau", vec![Nouveau], Nouveau, ready(), Some(Refusal::Already(Nouveau))),
            ("on the patched module, the standard asked", vec![File], Nouveau, ready(), Some(Refusal::Already(Nouveau))),
            ("already NVIDIA", vec![Nvidia, Nvidia], Nvidia, ready(), Some(Refusal::Already(Nvidia))),
            ("standard to patched", vec![Nouveau], File, ready(), None),
            ("to Nouveau", vec![Nvidia], Nouveau, ready(), None),
            ("two cards, one left behind", vec![File, Nvidia], Nouveau, ready(), None),
            ("back to NVIDIA", vec![File], Nvidia, ready(), None),
            ("from no driver", vec![Unbound], Nvidia, ready(), None),
            (
                "NVIDIA's driver gone after a kernel update",
                vec![Nvidia],
                Nouveau,
                Machine { missing: vec!["nvidia_drm", "nvidia_uvm"], ..ready() },
                Some(Refusal::Missing(vec!["nvidia_drm", "nvidia_uvm"])),
            ),
            (
                "Nouveau gone",
                vec![Nvidia],
                Nouveau,
                Machine { missing: vec!["nouveau"], ..ready() },
                Some(Refusal::Missing(vec!["nouveau"])),
            ),
            ("Nouveau gone, the file given", vec![Nvidia], File, Machine { missing: vec!["nouveau"], ..ready() }, None),
            (
                "a file for another kernel",
                vec![Nvidia],
                File,
                Machine { kernels: Some(("7.3.0".to_owned(), "7.4.0".to_owned())), ..ready() },
                Some(Refusal::OtherKernel { file: "7.3.0".to_owned(), kernel: "7.4.0".to_owned() }),
            ),
            ("without the system's NVK", vec![Nvidia], Nouveau, Machine { desktop_nvk: false, ..ready() }, Some(Refusal::NoDesktopNvk)),
            ("back to NVIDIA without it", vec![Nouveau], Nvidia, Machine { desktop_nvk: false, ..ready() }, None),
        ];
        for (name, cards, to, machine, want) in cases {
            assert_eq!(refusal(&cards, to, &machine), want, "{name}");
        }
    }

    #[test]
    fn only_pci_slot_names_reach_the_script() {
        for (name, want) in [("0000:01:00.0", true), ("0000:01:00.0; reboot", false), ("", false), ("$(id)", false)] {
            assert_eq!(slot_name(name), want, "{name:?}");
        }
    }

    #[test]
    fn the_switch_script_is_valid_shell_with_awkward_paths() {
        let cards = [("0000:01:00.0", Driver::Nvidia), ("0000:02:00.0", Driver::Unbound)];
        for to in [Driver::Nouveau, Driver::File, Driver::Nvidia] {
            for module in [None, Some(Path::new("/tmp/it's here/nouveau.ko"))] {
                for display_manager in [true, false] {
                    let script = script("", &cards, to, module, display_manager, KEEP_SECONDS);
                    let checked = std::process::Command::new("sh").args(["-n", "-c", &script]).status().unwrap();
                    assert!(checked.success(), "{to:?} {module:?}:\n{script}");
                    // systemd-run replaces ${...} in the command line with its own variables before the shell sees it.
                    assert!(!script.contains("${"), "{to:?} {module:?}: ${{ in\n{script}");
                }
            }
        }
    }

    /// One card of the made-up machine: where it starts, and the drivers that take it.
    struct Card {
        on: Option<&'static str>,
        takes: &'static [&'static str],
    }

    /// What happens on the made-up machine after the desktop starts again.
    #[derive(Clone, Copy, PartialEq)]
    enum After {
        /// The login screen shows, and someone logs in.
        Login,
        /// A session starts by itself, without a login screen.
        Autologin,
        Nobody,
        Keep,
        /// `pengvin driver nvidia` from a text console.
        Back,
    }

    struct Run {
        /// Each card's driver at the end, `nouveau-file` for the module from a file.
        on: Vec<String>,
        calls: String,
        ok: bool,
    }

    /// Runs the switch on a made-up machine. Loading a driver binds the cards without one that it takes, and
    /// unloading it unbinds its cards; `rmmod` refuses while a leftover desktop holds the card node `/dev/dri/card1`,
    /// and `modprobe` fails for the drivers in `broken`.
    fn run_switch(cards: &[Card], to: Driver, broken: &[&str], held: bool, after: After, display_manager: bool) -> Run {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let slots: Vec<String> = (1..=cards.len()).map(|i| format!("0000:0{i}:00.0")).collect();
        let mut takes = String::new();
        for (slot, card) in slots.iter().zip(cards) {
            let device = root.join("sys/bus/pci/devices").join(slot);
            std::fs::create_dir_all(device.join("drm/card1")).unwrap();
            std::fs::create_dir_all(device.join("drm/renderD128")).unwrap();
            if let Some(driver) = card.on {
                std::os::unix::fs::symlink(format!("drivers/{driver}"), device.join("driver")).unwrap();
                let module = if driver == "nvidia" { "nvidia_drm" } else { driver };
                std::fs::create_dir_all(root.join("sys/module").join(module)).unwrap();
            }
            takes += &format!("{slot}:{} ", card.takes.join(","));
        }
        let bin = root.join("bin");
        std::fs::create_dir(&bin).unwrap();
        let stub = |name: &str, body: &str| {
            let path = bin.join(name);
            std::fs::write(&path, format!("#!/bin/sh\nroot='{}'\nlog=\"$root/calls\"\n{body}\n", root.display())).unwrap();
            std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        };
        let broken = broken.join(" ");
        // bind DRIVER binds every card without a driver that takes DRIVER.
        let bind = format!(
            r#"bind() {{ for t in {takes}; do s=$(echo "$t" | sed 's/:[a-z,]*$//'); case ,$(echo "$t" | sed 's/.*://'), in *,$1,*) [ -e "$root/sys/bus/pci/devices/$s/driver" ] || ln -s "drivers/$1" "$root/sys/bus/pci/devices/$s/driver" ;; esac; done; }}
unbind() {{ for d in "$root"/sys/bus/pci/devices/*; do [ "$(basename "$(readlink "$d/driver")")" = "$1" ] && rm "$d/driver"; done; }}"#
        );
        stub(
            "modprobe",
            &format!(
                r#"echo "modprobe $*" >> "$log"
{bind}
case "$*" in
    nouveau) case ' {broken} ' in *' nouveau '*) exit 1 ;; esac; mkdir -p "$root/sys/module/nouveau"; bind nouveau ;;
    nvidia_drm) case ' {broken} ' in *' nvidia '*) exit 1 ;; esac; mkdir -p "$root/sys/module/nvidia_drm" "$root/sys/module/nvidia"; bind nvidia ;;
    nvidia_uvm) mkdir -p "$root/sys/module/nvidia_uvm" ;;
esac
exit 0"#
            ),
        );
        stub(
            "insmod",
            &format!(
                r#"echo "insmod $*" >> "$log"
{bind}
[ -e "$root/sys/module/nouveau" ] && exit 1
mkdir -p "$root/sys/module/nouveau" && touch "$root/sys/module/nouveau/file" && bind nouveau"#
            ),
        );
        stub("modinfo", "true");
        let desktop = root.join("proc/4242");
        // A program that uses no card, looked at before the desktop.
        std::fs::create_dir_all(root.join("proc/100/fd")).unwrap();
        std::fs::write(root.join("proc/100/comm"), "editor\n").unwrap();
        std::os::unix::fs::symlink("/dev/null", root.join("proc/100/fd/0")).unwrap();
        if held {
            std::fs::create_dir_all(desktop.join("fd")).unwrap();
            std::fs::write(desktop.join("comm"), "Hyprland\n").unwrap();
            std::os::unix::fs::symlink("/dev/dri/card1", desktop.join("fd/3")).unwrap();
        }
        stub(
            "rmmod",
            &format!(
                r#"echo "rmmod $*" >> "$log"
{bind}
[ -e "$root/sys/module/$1" ] || exit 1
case $1 in nouveau|nvidia_drm) [ -e '{desktop}' ] && exit 1 ;; esac
rm -rf "$root/sys/module/$1"
case $1 in nouveau) unbind nouveau ;; nvidia_drm) unbind nvidia ;; esac
exit 0"#,
                desktop = desktop.display()
            ),
        );
        stub("kill", &format!("rm -rf '{}'", desktop.display()));
        stub(
            "systemctl",
            r#"echo "systemctl $*" >> "$log"
case "$*" in "start display-manager") touch "$root/started" ;; *is-enabled*|*is-active*) exit 1 ;; esac
exit 0"#,
        );
        // Sessions show up a moment after the desktop starts: the login screen first, then the person.
        let sessions = match after {
            After::Login => r#"[ "$n" -ge 2 ] && echo 8; [ "$n" -ge 4 ] && echo 9"#,
            After::Autologin => r#"[ "$n" -ge 2 ] && echo 9"#,
            _ => "true",
        };
        stub(
            "loginctl",
            &format!(
                r#"case "$1" in
    list-sessions) echo 3; [ -e "$root/started" ] || exit 0; echo x >> "$root/looks"; n=$(wc -l < "$root/looks"); {sessions} ;;
    show-session) case "$2 $*" in 8*Class*) echo greeter ;; 8*Type*) echo wayland ;; *Class*) echo user ;; *Type*) echo wayland ;; esac ;;
esac
exit 0"#
            ),
        );
        let answer = match after {
            After::Keep => "touch \"$root/run/pengvin-driver-keep\"",
            After::Back => "touch \"$root/run/pengvin-driver-back\"",
            _ => "true",
        };
        stub("sleep", &format!("[ \"$1\" = 1 ] && {answer}\nexit 0"));
        std::fs::create_dir_all(root.join("run")).unwrap();
        let had: Vec<(&str, Driver)> = slots
            .iter()
            .zip(cards)
            .map(|(slot, card)| {
                let driver = match card.on {
                    Some("nvidia") => Driver::Nvidia,
                    Some("nouveau") => Driver::Nouveau,
                    _ => Driver::Unbound,
                };
                (slot.as_str(), driver)
            })
            .collect();
        let module = Path::new("/lib/nouveau.ko");
        // Long enough for the login screen and the login the made-up machine shows.
        let script = script(&root.to_string_lossy(), &had, to, Some(module), display_manager, 8);
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
        let ok = std::process::Command::new("sh").args(["-c", &script]).env("PATH", path).status().unwrap().success();
        let file = root.join("sys/module/nouveau/file").exists();
        let on = slots
            .iter()
            .map(|slot| {
                let link = std::fs::read_link(root.join("sys/bus/pci/devices").join(slot).join("driver"));
                match link.map(|target| target.file_name().unwrap().to_string_lossy().into_owned()) {
                    Ok(name) if name == "nouveau" && file => "nouveau-file".to_owned(),
                    Ok(name) => name,
                    Err(_) => "none".to_owned(),
                }
            })
            .collect();
        Run { on, calls: std::fs::read_to_string(root.join("calls")).unwrap_or_default(), ok }
    }

    const ANY: &[&str] = &["nvidia", "nouveau"];
    const OLD: &[&str] = &["nouveau"];

    type Case = (&'static str, Vec<Card>, Driver, &'static [&'static str], bool, After, Vec<&'static str>, bool);

    fn one(on: Option<&'static str>) -> Vec<Card> {
        vec![Card { on, takes: ANY }]
    }

    /// Each switch ends with the cards on a working driver and the desktop started again.
    fn check(cases: Vec<Case>) {
        for (name, cards, to, broken, held, after, want, succeeds) in cases {
            let run = run_switch(&cards, to, broken, held, after, true);
            assert_eq!((run.on.clone(), run.ok), (want.iter().map(|s| s.to_string()).collect(), succeeds), "{name}:\n{}", run.calls);
            let last = run.calls.lines().filter(|line| line.contains("display-manager")).last();
            assert_eq!(last, Some("systemctl start display-manager"), "{name}:\n{}", run.calls);
        }
    }

    #[test]
    fn a_switch_to_nouveau_stays_when_someone_keeps_it() {
        use After::*;
        check(vec![
            ("someone logs in", one(Some("nvidia")), Driver::File, &[], false, Login, vec!["nouveau-file"], true),
            ("kept by hand", one(Some("nvidia")), Driver::Nouveau, &[], false, Keep, vec!["nouveau"], true),
            ("a desktop holds only the card node", one(Some("nvidia")), Driver::Nouveau, &[], true, Login, vec!["nouveau"], true),
        ]);
    }

    #[test]
    fn a_switch_to_nouveau_nobody_keeps_goes_back() {
        use After::*;
        check(vec![
            ("autologin does not keep it", one(Some("nvidia")), Driver::Nouveau, &[], false, Autologin, vec!["nvidia"], true),
            ("nobody logs in", one(Some("nvidia")), Driver::Nouveau, &[], false, Nobody, vec!["nvidia"], true),
            ("asked to go back from a console", one(Some("nvidia")), Driver::File, &[], false, Back, vec!["nvidia"], true),
        ]);
    }

    #[test]
    fn a_switch_that_fails_leaves_each_card_on_the_driver_it_had() {
        use After::*;
        check(vec![
            ("Nouveau does not load", one(Some("nvidia")), Driver::Nouveau, &["nouveau"], false, Login, vec!["nvidia"], false),
            ("NVIDIA does not load", one(Some("nouveau")), Driver::Nvidia, &["nvidia"], false, Nobody, vec!["nouveau"], false),
            ("back to NVIDIA does not wait", one(Some("nouveau")), Driver::Nvidia, &[], true, Nobody, vec!["nvidia"], true),
        ]);
    }

    #[test]
    fn cards_without_a_driver_or_too_old_for_nvidia_still_switch() {
        use After::*;
        check(vec![
            ("from no driver to NVIDIA", one(None), Driver::Nvidia, &[], false, Nobody, vec!["nvidia"], true),
            ("from no driver to Nouveau", one(None), Driver::Nouveau, &[], false, Login, vec!["nouveau"], true),
            ("standard Nouveau to the patched one", one(Some("nouveau")), Driver::File, &[], false, Login, vec!["nouveau-file"], true),
            (
                "a card too old for NVIDIA's driver, to Nouveau",
                vec![Card { on: Some("nvidia"), takes: ANY }, Card { on: Some("nouveau"), takes: OLD }],
                Driver::Nouveau,
                &[],
                false,
                Login,
                vec!["nouveau", "nouveau"],
                true,
            ),
            (
                "a card too old for NVIDIA's driver, back",
                vec![Card { on: Some("nouveau"), takes: ANY }, Card { on: Some("nouveau"), takes: OLD }],
                Driver::Nvidia,
                &[],
                false,
                Nobody,
                vec!["nvidia", "nouveau"],
                true,
            ),
        ]);
    }

    #[test]
    fn without_a_display_manager_only_keep_keeps_the_switch() {
        let card = || vec![Card { on: Some("nvidia"), takes: ANY }];
        for (after, want) in [(After::Keep, "nouveau"), (After::Login, "nvidia")] {
            let run = run_switch(&card(), Driver::Nouveau, &[], false, after, false);
            assert_eq!(run.on, vec![want.to_owned()], "{}", run.calls);
            assert!(!run.calls.contains("display-manager"), "{}", run.calls);
        }
    }
}
