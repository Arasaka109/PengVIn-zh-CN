use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::Command;

use pengvin_gpu::vk::dlssnr;

use super::{sdk, tool};
use crate::run::Reporter;
use crate::run::failure::{At, Failure};

const COMMIT: &str = "94190508acf079c8aa330c7bd2d778fdc0ca24b9";
const SOURCE_SHA: &str = "d03920f721ed1ca0aaf71a8c6d0bfd49ba9fe33deee4091aed1ed5af194003c8";
const RELEASE_SHA: &str = "d68af89d679b77299e7554256717c7a66b256a7e439983c9b2631f5022764b13";
const BRIDGE: &str = include_str!("../../../../crates/pengvin-vk/src/vk/dlssnr/bridge.cpp");
const NEEDS: &[tool::Need] = &[
    tool::tool("tar", "tar", "tar", "tar"),
    tool::tool("python3", "python", "python3", "python3"),
    tool::tool("c++", "gcc", "gcc-c++", "g++"),
    tool::header(
        "vulkan/vulkan.h",
        "vulkan-headers",
        "vulkan-headers",
        "libvulkan-dev",
    ),
    tool::module(
        "vulkan",
        "vulkan-icd-loader",
        "vulkan-loader-devel",
        "libvulkan-dev",
    ),
];

fn build_stamp(model_hash: &str, bridge: &str) -> String {
    tool::sha256(format!("{model_hash}\n{SOURCE_SHA}\n{RELEASE_SHA}\n{bridge}").as_bytes())
}

pub fn install(dir: &Path, model: &Path, reporter: &Reporter) -> Result<(), Failure> {
    let model = model.canonicalize().at(model.display())?;
    if !model.is_file() {
        return Err(Failure::Config(format!(
            "DLSSNR-AMD model input is not a file: {}",
            model.display()
        )));
    }
    let stamp = build_stamp(&tool::sha256_of(&model).at(model.display())?, BRIDGE);
    if dlssnr::installed(dir)
        && fs::read_to_string(dir.join("build.sha256")).is_ok_and(|hash| hash == stamp)
    {
        reporter.note(&format!("DLSSNR-AMD: current in {}", dir.display()));
        return Ok(());
    }
    tool::require("build DLSSNR-AMD", NEEDS)?;
    let parent = dir.parent().expect("DLSSNR-AMD lives under deps");
    let work = tempfile::tempdir_in(parent).at(parent.display())?;
    let source = work.path().join("source.tar.gz");
    let release = work.path().join("release.tar.gz");
    let ready = work.path().join("install");
    fs::create_dir(&ready).at(ready.display())?;
    let base = "https://gitlab.com/mochizuki0323/DLSSNR-AMD";
    let version = dlssnr::RELEASE;
    let archive = format!("DLSSNR-AMD-Vulkan-Linux-{version}-x86_64.tar.gz");
    reporter.installing("Downloading DLSSNR-AMD…");
    sdk::fetch(
        &format!("{base}/-/archive/{COMMIT}/DLSSNR-AMD-{COMMIT}.tar.gz"),
        SOURCE_SHA,
        &source,
        reporter,
    )?;
    sdk::fetch(
        &format!(
            "https://gitlab.com/api/v4/projects/88319462/packages/generic/dlssnr-amd/{version}/{archive}"
        ),
        RELEASE_SHA,
        &release,
        reporter,
    )?;
    let core = format!("DLSSNR-AMD-{COMMIT}/linux/src/core");
    let license = format!("DLSSNR-AMD-{COMMIT}/LICENSE");
    let target = format!("DLSSNR-AMD-{COMMIT}/linux/build/arch/rdna4.sh");
    tool::shows(
        Command::new("tar")
            .arg("-xf")
            .arg(source)
            .args(["--strip-components=1", "-C"])
            .arg(work.path())
            .args([core, license, target]),
        reporter,
    )
    .map_err(Failure::Build)?;
    tool::shows(
        Command::new("tar")
            .arg("-xf")
            .arg(release)
            .arg("-C")
            .arg(&ready)
            .args(["./dlssnr-amd/shaders", "./model-tools"]),
        reporter,
    )
    .map_err(Failure::Build)?;

    reporter.installing("Extracting the DLSSNR-AMD model…");
    tool::shows(
        Command::new("bash")
            .arg(ready.join("model-tools/extract_model.sh"))
            .arg(model)
            .arg(ready.join("dlssnr-amd")),
        reporter,
    )
    .map_err(Failure::Build)?;
    fs::remove_dir_all(ready.join("model-tools")).at(ready.display())?;
    fs::rename(work.path().join("LICENSE"), ready.join("LICENSE")).at(ready.display())?;
    let bridge = work.path().join("bridge.cpp");
    fs::write(&bridge, BRIDGE).at(bridge.display())?;
    reporter.installing("Building the DLSSNR-AMD Vulkan adapter…");
    tool::shows(
        Command::new("bash")
            .current_dir(work.path())
            .args([
                "-c",
                "set -eu; source linux/build/arch/rdna4.sh; exec c++ \"${NR_PRODUCT_DEFINES[@]}\" \"$@\"",
                "build-dlssnr",
                "-std=c++17",
                "-O2",
                "-DNDEBUG",
                "-DNR_NO_MAIN=1",
                "-Ilinux/src/core",
                "-fPIC",
                "-fvisibility=hidden",
                "-shared",
                "-Wl,-z,defs",
            ])
            .arg(bridge)
            .args([
                "linux/src/core/nr_runtime.cpp",
                "linux/src/core/nr_native_plan.cpp",
                "-o",
            ])
            .arg(ready.join(dlssnr::LIBRARY))
            .args(["-lvulkan", "-pthread"]),
        reporter,
    )
    .map_err(Failure::Build)?;
    fs::write(ready.join("build.sha256"), stamp).at(ready.display())?;
    if !dlssnr::installed(&ready) || crate::run::child::stopped() {
        return Err(Failure::Build(
            "DLSSNR-AMD installation did not complete".into(),
        ));
    }
    if dir.try_exists().at(dir.display())? {
        let from = CString::new(ready.as_os_str().as_bytes())
            .map_err(|why| Failure::Config(why.to_string()))?;
        let to = CString::new(dir.as_os_str().as_bytes())
            .map_err(|why| Failure::Config(why.to_string()))?;
        // SAFETY: both paths are terminated and on the same filesystem under the setup lock.
        if unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_EXCHANGE,
            )
        } != 0
        {
            return Err(std::io::Error::last_os_error()).at(dir.display());
        }
    } else {
        fs::rename(&ready, dir).at(dir.display())?;
    }
    reporter.note(&format!("DLSSNR-AMD: installed in {}", dir.display()));
    Ok(())
}

#[test]
fn replacing_the_adapter_invalidates_setup_even_with_the_same_model() {
    let installed = build_stamp("model A", BRIDGE);
    assert_ne!(installed, build_stamp("model A", "previous adapter"));
    assert_ne!(installed, build_stamp("model B", BRIDGE));
}
