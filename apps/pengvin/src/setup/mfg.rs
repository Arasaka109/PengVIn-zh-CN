//! The FSR multi-frame generation shim (`MFG_DLL`), built from the sources beside this file and the stock pass190
//! shaders of AMD's frame generation DLL, which the FSR step fetches: the shaders it edits stay AMD's, cut from the
//! user's own copy rather than carried here.

use pengvin_core::config::en;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use pengvin_hle::modules::fidelityfx::{FRAMEGEN_DLL, MFG_DLL};

use super::tool::{self, tool};
use crate::run::Reporter;
use crate::run::failure::{At, Failure};

const SOURCES: [(&str, &str); 3] = [
    ("shim_vk.c", include_str!("mfg/shim_vk.c")),
    ("build_variants_vk.py", include_str!("mfg/build_variants_vk.py")),
    ("make_pass190_spv.py", include_str!("mfg/make_pass190_spv.py")),
];

const BUILD: &[tool::Need] = &[
    tool("python3", "python", "python3", "python3"),
    tool("spirv-as", "spirv-tools", "spirv-tools", "spirv-tools"),
    tool("x86_64-w64-mingw32-gcc", "mingw-w64-gcc", "mingw64-gcc", "gcc-mingw-w64-x86-64"),
    tool::header("vulkan/vulkan.h", "vulkan-headers", "vulkan-headers", "libvulkan-dev"),
];

/// Beside the shim: the sources it was built from, so a change to them builds it again.
const STAMP: &str = "amd_fidelityfx_framegeneration_vk_mfg.source";

fn source() -> String {
    tool::sha1(&SOURCES.map(|(_, text)| text.as_bytes()))
}

pub fn files(dir: &Path) -> [PathBuf; 2] {
    [dir.join(MFG_DLL), dir.join(STAMP)]
}

pub fn installed(dir: &Path) -> bool {
    dir.join(MFG_DLL).is_file() && fs::read_to_string(dir.join(STAMP)).is_ok_and(|stamp| stamp == source())
}

pub fn build(dir: &Path, reporter: &Reporter) -> Result<(), Failure> {
    if installed(dir) {
        reporter.note(&format!("FSR multi-frame generation: current in {}", dir.display()));
        return Ok(());
    }
    tool::require("FSR multi-frame generation", BUILD)?;
    let temp = tempfile::tempdir_in(dir).at(dir.display())?;
    let work = temp.path();
    reporter.installing(en("Building FSR multi-frame generation…"));
    for (name, text) in SOURCES {
        fs::write(work.join(name), text).at(name)?;
    }
    // The system's Vulkan headers, alone: mingw must not see the rest of the host's include directory.
    // shortcut: assumes the headers in /usr/include, where every distro the BUILD packages name puts them.
    let include = work.join("include");
    fs::create_dir(&include).at(include.display())?;
    for headers in ["vulkan", "vk_video"] {
        std::os::unix::fs::symlink(Path::new("/usr/include").join(headers), include.join(headers)).at(headers)?;
    }
    let run = |cmd: &mut Command| tool::shows(cmd.current_dir(work), reporter).map_err(Failure::Build);
    run(Command::new("python3").arg("build_variants_vk.py").arg(dir.join(FRAMEGEN_DLL)).arg("."))?;
    run(Command::new("x86_64-w64-mingw32-gcc").args([
        "-O2", "-std=c11", "-isystem", "include", "-ffreestanding", "-fno-stack-protector", "-fno-builtin",
        "-mno-stack-arg-probe", "-shared", "-nostdlib", "-Wl,-e,DllMain", "-o", MFG_DLL, "shim_vk.c", "-lkernel32",
    ]))?;
    fs::rename(work.join(MFG_DLL), dir.join(MFG_DLL)).at(MFG_DLL)?;
    fs::write(dir.join(STAMP), source()).at(STAMP)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process::Command;

    use super::SOURCES;

    /// Minimal anchor skeleton matching the SSA lines `make_pass190_spv.py` edits.
    const PASS190_ANCHORS: &str = "\
%mlfi_4k_pass190 = OpFunction %void None %113
  %163 = OpAccessChain %_ptr_Uniform_v2float %CsFrameInterpolationConstants %int_8
  %183 = OpLabel
  %188 = OpCompositeExtract %int %147 0
  %189 = OpConvertSToF %float %188
  %194 = OpCompositeExtract %int %147 1
  %195 = OpConvertSToF %float %194
  %361 = OpImageGather %v4uint %360 %162 %int_0 ConstOffset %66
  %366 = OpImageGather %v4uint %365 %162 %int_1 ConstOffset %66
  %376 = OpFMul %v2float %162 %375
  %391 = OpImageGather %v4uint %390 %162 %int_0 ConstOffset %66
  %396 = OpImageGather %v4uint %395 %162 %int_1 ConstOffset %66
  %406 = OpFMul %v2float %162 %405
  %422 = OpFMul %v2float %162 %421
  %455 = OpFMul %v2float %162 %454
  %483 = OpFConvert %v2half %162
  %498 = OpFSub %v2float %162 %481
  %510 = OpFSub %v2float %162 %450
  %520 = OpFAdd %v2float %162 %489
  %530 = OpFAdd %v2float %162 %495
  %549 = OpFConvert %float %548
  %553 = OpVectorTimesScalar %v3float %541 %552
  %557 = OpVectorTimesScalar %v3float %545 %556
  %562 = OpVectorTimesScalar %v3float %527 %561
  %567 = OpVectorTimesScalar %v3float %537 %566
  %572 = OpVectorTimesScalar %v3float %571 %549
  %577 = OpVectorTimesScalar %v3float %576 %549
  %578 = OpFAdd %v3float %573 %577
";

    #[test]
    fn pass190_warp_moves_network_reads_to_midpoint_and_selects_nearer_fallback() {
        let dir = tempfile::tempdir().expect("tempdir");
        let script = dir.path().join("make_pass190_spv.py");
        let input = dir.path().join("in.spvasm");
        let make_src = SOURCES.iter().find(|(name, _)| *name == "make_pass190_spv.py").unwrap().1;
        fs::write(&script, make_src).expect("write script");
        fs::write(&input, PASS190_ANCHORS).expect("write anchor fixture");

        let cases = [
            ("t=1/3 warped", "0.3333333333333333", 2, 1, 3, Some(("%r_input_rgb0", "-0.166666672", "-0.333333343"))),
            ("t=2/3 warped", "0.6666666666666666", 2, 2, 3, Some(("%r_input_rgb1", "0.166666672", "0.333333343"))),
            ("t=1/2 unwarped", "0.5", 1, 2, 0, None),
        ];

        for (label, t, lean, decisive, warp, expected_warp) in cases {
            let output = dir.path().join(format!("{}.spvasm", label.replace(['=', '/', ' '], "_")));
            let status = Command::new("python3")
                .args([
                    script.to_str().unwrap(),
                    input.to_str().unwrap(),
                    output.to_str().unwrap(),
                    t,
                    &format!("--lean={lean}"),
                    &format!("--decisive={decisive}"),
                    &format!("--warp={warp}"),
                ])
                .output()
                .expect("run python3");
            assert!(status.status.success(), "{label}: {}", String::from_utf8_lossy(&status.stderr));
            let asm = fs::read_to_string(&output).expect("read generated spvasm");

            if let Some((near_rgb, c_val, near_val)) = expected_warp {
                assert!(asm.contains(&format!("%mfg_c_c = OpConstant %float {c_val}")), "{label}: wrong c constant");
                assert!(asm.contains(&format!("%mfg_c_near = OpConstant %float {near_val}")), "{label}: wrong near constant");
                assert!(asm.contains(&format!("%mfg_fbi = OpLoad %type_2d_image {near_rgb}")), "{label}: wrong nearer-frame image");
                // Warp must sit inside the interpolation branch (%n183), before %n188, not before %n163.
                let pos_183 = asm.find("%n183 = OpLabel").expect("label %n183");
                let pos_warp = asm.find("%mfg_wi0 = OpLoad").expect("warp block");
                let pos_188 = asm.find("%n188 = OpCompositeExtract").expect("anchor %n188");
                assert!(pos_183 < pos_warp && pos_warp < pos_188, "{label}: warp block placed outside %183");
                // All network/splat reads and unscaled flow offsets must use %mfg_wqf / %mfg_wqpx.
                for line in [
                    "%n189 = OpCompositeExtract %float %mfg_wqpx 0",
                    "%n195 = OpCompositeExtract %float %mfg_wqpx 1",
                    "%n361 = OpImageGather %v4uint %n360 %mfg_wqf %int_0 ConstOffset %n66",
                    "%n422 = OpFMul %v2float %mfg_wqf %n421",
                    "%n455 = OpFMul %v2float %mfg_wqf %n454",
                    "%n483 = OpFConvert %v2half %mfg_wqf",
                    "%n498 = OpFSub %v2float %mfg_wqf %n481",
                    "%n510 = OpFSub %v2float %mfg_wqf %n450",
                    "%n520 = OpFAdd %v2float %mfg_wqf %n489",
                    "%n530 = OpFAdd %v2float %mfg_wqf %n495",
                    "%n578 = OpExtInst %v3float %n1 FMix %mfg_col %mfg_fb %mfg_rw3",
                ] {
                    assert!(asm.contains(line), "{label}: missing `{line}`");
                }
                assert!(!asm.contains("%mfg_s0 = OpVectorTimesScalar"), "{label}: warped path must not scale flows");
                assert!(!asm.contains("%162"), "{label}: bare numbered SSA id survived renumbering");
            } else {
                assert!(!asm.contains("%mfg_wqf"), "{label}: unwarped path must not emit warp");
                assert!(!asm.contains("%mfg_fb"), "{label}: unwarped path must not emit fallback blend");
                assert!(asm.contains("%mfg_s0 = OpVectorTimesScalar %v2float %450 %mfg_c_k0"), "{label}: missing flow scaling");
            }
        }

        let bad = Command::new("python3")
            .args([script.to_str().unwrap(), input.to_str().unwrap(), dir.path().join("bad.spvasm").to_str().unwrap(), "0.33", "--warp=-1"])
            .output()
            .expect("run python3 with negative warp");
        assert!(!bad.status.success(), "negative --warp must fail");
    }
}
