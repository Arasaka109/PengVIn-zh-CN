//! `pengvin fg-replay`: offline deterministic A/B comparison of Vulkan frame generation backends
//! (Intel XeFG, NVIDIA DLSS-G Full/Lite) on identical captured `.pvfg` gameplay frames.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use clap::Parser;
use pengvin_gpu::vk::context::VkContext;
use pengvin_gpu::vk::dlssg::capture::{FileHeader, Reader};
use pengvin_gpu::vk::dlssg::replay::{BackendReport, BackendSpec, diff_heatmap_rgba, run_backend};
use pengvin_gpu::vk::dlssg::{self, Mode, Shown};

#[derive(Parser, Debug)]
pub struct Args {
    /// Path to a `.pvfg` capture file recorded with `--set dev.fg_capture=<file>`.
    pub capture: PathBuf,
    /// Comma-separated list of backends to compare (e.g. `xefg:2,dlssg:2,dlssg-lite:2,dlssg:3`).
    #[arg(long, default_value = "xefg:2,dlssg:2")]
    pub backends: String,
    /// Step stride through the captured frames (`1` = normal replay, `2` = feed even frames to 2x FG and score against real odd ground-truth frames).
    #[arg(long, default_value_t = 1)]
    pub stride: usize,
    /// Output directory for `report.json`, sample PNGs, and optional MP4 comparison videos.
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Encode per-backend MP4 videos and a side-by-side comparison video (requires `ffmpeg`).
    #[arg(long)]
    pub video: bool,
    /// Native capture frame rate (FPS) used to compute real-time playback speed when the `.pvfg`
    /// header has no recorded duration (defaults to 30.0 FPS).
    #[arg(long)]
    pub source_fps: Option<f64>,
    /// Playback speed multiplier for exported videos (`1.0` = real-time, `0.5` = 2x slow-motion).
    #[arg(long, default_value_t = 1.0)]
    pub speed: f64,
    /// Optional explicit output FPS override for exported comparison videos.
    #[arg(long)]
    pub fps: Option<f64>,
}

fn configure_vulkan_env(settings: &crate::settings::Settings) {
    let dlssg_dir = settings.paths.dlssg();
    let nvxrt = dlssg_dir.join("nvxrt");
    if nvxrt.is_dir() {
        let mut paths = vec![nvxrt];
        if let Some(prev) = std::env::var_os("VK_ADD_LAYER_PATH") {
            paths.extend(std::env::split_paths(&prev));
        }
        if let Ok(joined) = std::env::join_paths(paths) {
            // SAFETY: called before Vulkan or worker threads start.
            unsafe { std::env::set_var("VK_ADD_LAYER_PATH", joined) };
        }
        let cache = crate::setup::dlssg_cache(settings);
        // SAFETY: called before Vulkan or worker threads start.
        unsafe { std::env::set_var("NVXRT_CACHE", cache) };
    }
}

struct FfmpegPipe {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
}

impl FfmpegPipe {
    fn spawn(out_mp4: &Path, width: u32, height: u32, fps: f64) -> Result<Self> {
        let fps_str = format!("{fps:.3}");
        let mut child = Command::new("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-s",
                &format!("{width}x{height}"),
                "-r",
                &fps_str,
                "-i",
                "-",
                "-c:v",
                "libx264",
                "-preset",
                "fast",
                "-crf",
                "14",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(out_mp4)
            .stdin(Stdio::piped())
            .spawn()
            .with_context(|| format!("failed to start ffmpeg for {}", out_mp4.display()))?;
        let stdin = child.stdin.take();
        Ok(Self { child, stdin })
    }

    fn write_frame(&mut self, rgba: &[u8]) -> Result<()> {
        if let Some(stdin) = &mut self.stdin {
            stdin.write_all(rgba).context("writing frame to ffmpeg")?;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        drop(self.stdin.take());
        let status = self.child.wait().context("waiting for ffmpeg")?;
        if !status.success() {
            bail!("ffmpeg exited with {status}");
        }
        Ok(())
    }
}

fn save_rgba_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
    let mut child = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            &format!("{width}x{height}"),
            "-i",
            "-",
            "-vf",
            "format=rgb24",
            "-frames:v",
            "1",
        ])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to start ffmpeg for {}", path.display()))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(rgba).context("writing PNG frame to ffmpeg")?;
    }
    let status = child.wait()?;
    if !status.success() {
        bail!("ffmpeg PNG export exited with {status}");
    }
    Ok(())
}

fn build_side_by_side_video(out_dir: &Path, a: &BackendSpec, b: &BackendSpec, fps: f64) -> Result<PathBuf> {
    let mp4_a = out_dir.join(format!("{}.mp4", a.label()));
    let mp4_b = out_dir.join(format!("{}.mp4", b.label()));
    let out = out_dir.join(format!("compare_{}_vs_{}.mp4", a.label(), b.label()));
    let fps_str = format!("{fps:.3}");
    let filter = format!(
        "[0:v]drawbox=x=12:y=12:w=260:h=44:color=black@0.65:t=fill,drawtext=text='{}':x=24:y=22:fontsize=26:fontcolor=white[va];\
         [1:v]drawbox=x=12:y=12:w=260:h=44:color=black@0.65:t=fill,drawtext=text='{}':x=24:y=22:fontsize=26:fontcolor=white[vb];\
         [va][vb]hstack=inputs=2[v]",
        a.display_name(),
        b.display_name()
    );
    let status = Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-i"])
        .arg(&mp4_a)
        .arg("-i")
        .arg(&mp4_b)
        .args([
            "-filter_complex",
            &filter,
            "-map",
            "[v]",
            "-r",
            &fps_str,
            "-c:v",
            "libx264",
            "-preset",
            "fast",
            "-crf",
            "14",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&out)
        .status()
        .context("failed to run ffmpeg for side-by-side comparison")?;
    if !status.success() {
        // Fallback without drawtext if ffmpeg lacks libfreetype.
        let status2 = Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-i"])
            .arg(&mp4_a)
            .arg("-i")
            .arg(&mp4_b)
            .args(["-filter_complex", "[0:v][1:v]hstack=inputs=2[v]", "-map", "[v]", "-c:v", "libx264", "-preset", "fast", "-crf", "14", "-pix_fmt", "yuv420p"])
            .arg(&out)
            .status()
            .context("failed to run ffmpeg hstack fallback")?;
        if !status2.success() {
            bail!("ffmpeg hstack exited with {status2}");
        }
    }
    Ok(out)
}

fn compute_vmaf_ffmpeg(gen_mp4: &Path, gt_mp4: &Path) -> Option<f64> {
    let output = Command::new("ffmpeg")
        .args(["-hide_banner", "-i"])
        .arg(gen_mp4)
        .arg("-i")
        .arg(gt_mp4)
        .args(["-lavfi", "libvmaf=log_fmt=json:log_path=-", "-f", "null", "-"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    for line in stderr.lines().rev() {
        if let Some(pos) = line.find("VMAF score:") {
            let rest = line[pos + "VMAF score:".len()..].trim();
            if let Ok(val) = rest.split_whitespace().next().unwrap_or("").parse::<f64>()
                && val.is_finite()
            {
                return Some(val);
            }
        }
    }
    None
}

fn print_summary(header: &FileHeader, stride: usize, reports: &[(BackendReport, Option<f64>)]) {
    println!(
        "\nFG Replay Summary ({}x{}, render {}x{}, {} captured frames, stride {}):",
        header.width, header.height, header.depth_size[0], header.depth_size[1], header.frame_count, stride
    );
    println!(
        "{:<14} | {:>9} | {:>9} | {:>9} | {:>9} | {:>9} | {:>10} | {:>8} | {:>7} | {:>8}",
        "Backend", "Init (ms)", "GPU mean", "GPU p50", "GPU p95", "GPU p99", "GT PSNR", "GT SSIM", "VMAF", "GT MAE"
    );
    println!("{}", "-".repeat(115));
    for (r, vmaf) in reports {
        let psnr = r.gt_psnr_db.map_or_else(|| "—".into(), |v| format!("{v:.2} dB"));
        let ssim = r.gt_ssim.map_or_else(|| "—".into(), |v| format!("{v:.4}"));
        let vmaf_s = vmaf.map_or_else(|| "—".into(), |v| format!("{v:.2}"));
        let mae = r.gt_mae.map_or_else(|| "—".into(), |v| format!("{v:.2}"));
        println!(
            "{:<14} | {:>9.1} | {:>7.2} ms | {:>7.2} ms | {:>7.2} ms | {:>7.2} ms | {:>10} | {:>8} | {:>7} | {:>8}",
            r.spec.display_name(),
            r.init_ms,
            r.gpu_ms_mean,
            r.gpu_ms_p50,
            r.gpu_ms_p95,
            r.gpu_ms_p99,
            psnr,
            ssim,
            vmaf_s,
            mae
        );
    }
}

pub fn run(args: Args) -> Result<()> {
    let specs: Vec<BackendSpec> = args
        .backends
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| BackendSpec::parse(s).map_err(anyhow::Error::msg))
        .collect::<Result<_>>()?;
    if specs.is_empty() {
        bail!("--backends must list at least one backend (e.g. xefg:2,dlssg:2)");
    }

    let (header, frames) = Reader::read_all(&args.capture).map_err(anyhow::Error::msg)?;
    if frames.len() < 3 {
        bail!("capture {} has only {} frames (need at least 3)", args.capture.display(), frames.len());
    }
    println!(
        "Loaded {} frames ({}x{}, depth {}x{}, motion {}x{}) from {}",
        frames.len(),
        header.width,
        header.height,
        header.depth_size[0],
        header.depth_size[1],
        header.motion_size[0],
        header.motion_size[1],
        args.capture.display()
    );

    let resolved = crate::settings::resolve(None, None, &[]).map_err(|e| anyhow::anyhow!("{e}"))?;
    let settings = &resolved.settings;
    configure_vulkan_env(settings);

    let need_xefg = specs.iter().any(|s| s.mode == Mode::Xefg);
    let need_dlssg = specs.iter().any(|s| matches!(s.mode, Mode::Full | Mode::Lite));
    let need_apex = specs.iter().any(|s| s.mode == Mode::Apex);

    let xefg_dir = settings.paths.xefg();
    let dlssg_dir = settings.paths.dlssg();
    let apex_dir = settings.paths.apex_nr();

    let mut gpu = pengvin_gpu::settings::Settings::for_tools();
    if need_xefg && xefg_dir.is_dir() {
        gpu.xefg = Some(dlssg::xefg::Asked { folder: xefg_dir.clone(), enabled: false, shown: Shown::new(6).unwrap() });
    }
    if need_dlssg && dlssg_dir.is_dir() {
        gpu.dlssg = Some(dlssg::Asked { mode: Mode::Full, shown: Shown::new(6).unwrap(), folder: dlssg_dir.clone() });
    }
    if need_apex && apex_dir.is_dir() {
        gpu.apex_nr = Some(dlssg::Asked { mode: Mode::Apex, shown: Shown::new(6).unwrap(), folder: apex_dir.clone() });
    }
    pengvin_gpu::settings::install(gpu);

    // Initialize minimal Windows TEB/PEB when loading Windows PE FG DLLs (XeFG / Apex NR).
    let _teb = if need_xefg || need_apex {
        // SAFETY: no PE images loaded yet; initializes process PEB and main thread TEB.
        unsafe { pengvin_loader::teb_peb::set_up_standalone()? };
        let marker = 0usize;
        let sp = (&raw const marker) as usize;
        Some(pengvin_loader::teb_peb::TebPeb::enter(sp.saturating_sub(4 * 1024 * 1024), sp + 64 * 1024)?)
    } else {
        None
    };

    if need_xefg || need_apex {
        // Windows FG DLLs dynamically import MSVC runtime DLLs; preload them from the title folder if available.
        if let Some(game_dir) = &settings.game {
            let resolver = pengvin_hle::HleResolver::new(pengvin_hle::HostPolicy::none());
            for runtime_dll in ["vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll"] {
                if game_dir.as_ref().join(runtime_dll).is_file() {
                    let _ = unsafe {
                        pengvin_loader::load_late(runtime_dll, game_dir.as_ref(), &|_| false, &resolver, false)
                    };
                }
            }
        }
    }
    if need_xefg {
        pengvin_hle::modules::fidelityfx::xess::attach_fg(&xefg_dir).map_err(anyhow::Error::msg)?;
    }
    if need_apex {
        pengvin_hle::modules::fidelityfx::apex::attach(&apex_dir).map_err(anyhow::Error::msg)?;
    }

    let ctx = VkContext::global().map_err(|e| anyhow::anyhow!("VkContext::global: {e}"))?;
    let out_dir = args.out.clone().unwrap_or_else(|| args.capture.with_extension("replay"));
    std::fs::create_dir_all(&out_dir).with_context(|| format!("creating {}", out_dir.display()))?;
    let frames_dir = out_dir.join("frames");
    std::fs::create_dir_all(&frames_dir)?;

    let sample_step = (frames.len() / args.stride.max(1)) / 2;
    let mut reports = Vec::new();
    let mut saved_gt_png = false;

    let source_fps = args
        .source_fps
        .or_else(|| header.captured_fps())
        .unwrap_or(30.0)
        .max(1.0);
    let speed = args.speed.max(0.05);
    let backend_fps = |spec: BackendSpec| -> f64 {
        if let Some(explicit) = args.fps {
            return explicit.max(1.0);
        }
        let frames_per_step = if args.stride == 1 {
            spec.multiplier as f64
        } else {
            (spec.multiplier - 1) as f64
        };
        ((source_fps / args.stride.max(1) as f64) * frames_per_step * speed).max(1.0)
    };

    for &spec in &specs {
        let vid_fps = backend_fps(spec);
        if args.video {
            println!("Replaying {} (video {:.2} fps, speed {:.2}x) ...", spec.display_name(), vid_fps, speed);
        } else {
            println!("Replaying {} ...", spec.display_name());
        }
        let mp4_path = out_dir.join(format!("{}.mp4", spec.label()));
        let want_vmaf = args.stride == spec.multiplier && args.stride >= 2;
        let mut pipe = if args.video || want_vmaf {
            Some(FfmpegPipe::spawn(&mp4_path, header.width, header.height, vid_fps)?)
        } else {
            None
        };
        let gt_mp4_path = out_dir.join(format!("ground_truth_{}x.mp4", spec.multiplier));
        let mut gt_pipe = if want_vmaf {
            Some(FfmpegPipe::spawn(&gt_mp4_path, header.width, header.height, vid_fps)?)
        } else {
            None
        };
        let report = run_backend(ctx, &header, &frames, spec, args.stride, |step| {
            if want_vmaf {
                if let (Some(p), Some(gp)) = (&mut pipe, &mut gt_pipe) {
                    for (gen_img, gt_img) in step.generated_rgba.iter().zip(step.ground_truth_rgba.iter()) {
                        p.write_frame(gen_img).map_err(|e| e.to_string())?;
                        gp.write_frame(gt_img).map_err(|e| e.to_string())?;
                    }
                }
            } else if let Some(p) = &mut pipe {
                for gen_img in step.generated_rgba {
                    p.write_frame(gen_img).map_err(|e| e.to_string())?;
                }
                if args.stride == 1 {
                    p.write_frame(step.real_rgba).map_err(|e| e.to_string())?;
                }
            }
            if step.step == sample_step
                && let Some(gen0) = step.generated_rgba.first()
            {
                let png = frames_dir.join(format!("{}_step{:04}.png", spec.label(), step.step));
                let _ = save_rgba_png(&png, header.width, header.height, gen0);
                if let Some(gt) = step.ground_truth_rgba.first() {
                    let heatmap = diff_heatmap_rgba(gen0, gt);
                    let hm_png = frames_dir.join(format!("{}_step{:04}_heatmap.png", spec.label(), step.step));
                    let _ = save_rgba_png(&hm_png, header.width, header.height, &heatmap);
                    if !saved_gt_png {
                        let gt_png = frames_dir.join(format!("ground_truth_step{:04}.png", step.step));
                        let _ = save_rgba_png(&gt_png, header.width, header.height, gt);
                        saved_gt_png = true;
                    }
                }
            }
            Ok(())
        })
        .map_err(anyhow::Error::msg)?;
        if let Some(p) = pipe {
            p.finish()?;
        }
        if let Some(gp) = gt_pipe {
            gp.finish()?;
        }
        let vmaf = if want_vmaf && mp4_path.is_file() && gt_mp4_path.is_file() {
            let score = compute_vmaf_ffmpeg(&mp4_path, &gt_mp4_path);
            if !args.video {
                let _ = std::fs::remove_file(&mp4_path);
                let _ = std::fs::remove_file(&gt_mp4_path);
            }
            score
        } else {
            None
        };
        reports.push((report, vmaf));
    }

    print_summary(&header, args.stride, &reports);

    let json_reports: Vec<_> = reports
        .iter()
        .map(|(r, vmaf)| {
            serde_json::json!({
                "backend": r.spec.label(),
                "display_name": r.spec.display_name(),
                "multiplier": r.spec.multiplier,
                "init_ms": r.init_ms,
                "frames_evaluated": r.frames_evaluated,
                "generated_frames": r.generated_frames,
                "gpu_ms_mean": r.gpu_ms_mean,
                "gpu_ms_p50": r.gpu_ms_p50,
                "gpu_ms_p95": r.gpu_ms_p95,
                "gpu_ms_p99": r.gpu_ms_p99,
                "gt_psnr_db": r.gt_psnr_db,
                "gt_ssim": r.gt_ssim,
                "gt_vmaf": vmaf,
                "gt_mae": r.gt_mae,
                "gt_samples": r.gt_samples,
            })
        })
        .collect();
    let report_path = out_dir.join("report.json");
    std::fs::write(
        &report_path,
        serde_json::to_string_pretty(&serde_json::json!({
            "capture": args.capture,
            "width": header.width,
            "height": header.height,
            "depth_size": header.depth_size,
            "motion_size": header.motion_size,
            "frame_count": header.frame_count,
            "stride": args.stride,
            "backends": json_reports,
        }))?,
    )?;
    println!("\nReport written to {}", report_path.display());

    if args.video && specs.len() >= 2 {
        let cmp_fps = backend_fps(specs[0]).max(backend_fps(specs[1]));
        let cmp = build_side_by_side_video(&out_dir, &specs[0], &specs[1], cmp_fps)?;
        println!("Side-by-side video: {} ({:.2} fps)", cmp.display(), cmp_fps);
    }

    Ok(())
}
