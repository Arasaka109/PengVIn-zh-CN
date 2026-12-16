//! `pengvin upscaler-replay`: offline deterministic A/B comparison of upscaler backends
//! (`bilinear`, `dlss:m`, `dlss:k`, `dlss:l`, `dlss:j`, `dlss:e`, `dlss:f`) on identical
//! captured `.pvup` pre-upscale HDR frames.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use clap::Parser;
use pengvin_gpu::external::capture::{FileHeader, Reader};
use pengvin_gpu::external::replay::{UpscalerReport, UpscalerSpec, run_backend};
use pengvin_gpu::vk::context::VkContext;
use pengvin_gpu::vk::dlssg::replay::diff_heatmap_rgba;

#[derive(Parser, Debug)]
pub struct Args {
    /// Path to a `.pvup` capture file recorded with `--capture-upscaler` or `--set dev.upscaler_capture=<file>`.
    pub capture: PathBuf,
    /// Comma-separated list of upscalers to compare (e.g. `bilinear,dlss:m,dlss:k`).
    #[arg(long, default_value = "bilinear,dlss:m")]
    pub backends: String,
    /// Output directory for `report.json`, sample PNGs, diff heatmaps, and optional MP4 videos.
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Encode per-backend MP4 videos and a side-by-side comparison video (requires `ffmpeg`).
    #[arg(long)]
    pub video: bool,
    /// Output FPS for exported comparison videos.
    #[arg(long, default_value_t = 30.0)]
    pub fps: f64,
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

fn compute_vmaf_ffmpeg(gen_mp4: &Path, ref_mp4: &Path) -> Option<f64> {
    let output = Command::new("ffmpeg")
        .args(["-hide_banner", "-i"])
        .arg(gen_mp4)
        .arg("-i")
        .arg(ref_mp4)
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

fn print_summary(header: &FileHeader, reports: &[(UpscalerReport, Option<f64>)]) {
    println!(
        "\nUpscaler Replay Summary ({}x{} -> {}x{}, {} captured frames):",
        header.render_size[0],
        header.render_size[1],
        header.output_size[0],
        header.output_size[1],
        header.frame_count
    );
    println!(
        "{:<16} | {:>9} | {:>9} | {:>9} | {:>9} | {:>10} | {:>8} | {:>7} | {:>8} | {:>8}",
        "Backend", "Init (ms)", "GPU mean", "GPU p50", "GPU p99", "Ref PSNR", "Ref SSIM", "VMAF", "Ref MAE", "Temp MAE"
    );
    println!("{}", "-".repeat(120));
    for (r, vmaf) in reports {
        let psnr = r.ref_psnr_db.map_or_else(|| "—".into(), |v| format!("{v:.2} dB"));
        let ssim = r.ref_ssim.map_or_else(|| "—".into(), |v| format!("{v:.4}"));
        let vmaf_s = vmaf.map_or_else(|| "—".into(), |v| format!("{v:.2}"));
        let mae = r.ref_mae.map_or_else(|| "—".into(), |v| format!("{v:.2}"));
        let tmae = r.temporal_mae.map_or_else(|| "—".into(), |v| format!("{v:.2}"));
        println!(
            "{:<16} | {:>9.1} | {:>7.2} ms | {:>7.2} ms | {:>7.2} ms | {:>10} | {:>8} | {:>7} | {:>8} | {:>8}",
            r.spec.display_name(),
            r.init_ms,
            r.gpu_ms_mean,
            r.gpu_ms_p50,
            r.gpu_ms_p99,
            psnr,
            ssim,
            vmaf_s,
            mae,
            tmae
        );
    }
}

pub fn run(args: Args) -> Result<()> {
    let specs: Vec<UpscalerSpec> = args
        .backends
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| UpscalerSpec::parse(s).map_err(anyhow::Error::msg))
        .collect::<Result<_>>()?;
    if specs.is_empty() {
        bail!("--backends must list at least one upscaler (e.g. bilinear,dlss:m)");
    }

    let (header, frames) = Reader::read_all(&args.capture).map_err(anyhow::Error::msg)?;
    if frames.is_empty() {
        bail!("capture {} has 0 frames", args.capture.display());
    }
    println!(
        "Loaded {} frames ({}x{} -> {}x{}) from {}",
        frames.len(),
        header.render_size[0],
        header.render_size[1],
        header.output_size[0],
        header.output_size[1],
        args.capture.display()
    );

    let resolved = crate::settings::resolve(None, None, &[]).map_err(|e| anyhow::anyhow!("{e}"))?;
    let dlss_dir = resolved.settings.paths.dlss();
    let dlss_path = dlss_dir.is_dir().then_some(dlss_dir.as_path());

    let ctx = VkContext::global().map_err(|e| anyhow::anyhow!("VkContext::global: {e}"))?;
    let out_dir = args
        .out
        .clone()
        .unwrap_or_else(|| args.capture.with_extension("upscaler-replay"));
    std::fs::create_dir_all(&out_dir).with_context(|| format!("creating {}", out_dir.display()))?;
    let frames_dir = out_dir.join("frames");
    std::fs::create_dir_all(&frames_dir)?;

    let [ow, oh] = header.output_size;
    let sample_step = frames.len() / 2;
    let vid_fps = args.fps.max(1.0);
    let ref_mp4 = out_dir.join("reference.mp4");
    let mut saved_ref_png = false;
    let mut reports = Vec::new();

    for &spec in &specs {
        println!("Replaying {} ...", spec.display_name());
        let mp4_path = out_dir.join(format!("{}.mp4", spec.label()));
        let mut pipe = Some(FfmpegPipe::spawn(&mp4_path, ow, oh, vid_fps)?);
        let mut ref_pipe = if !ref_mp4.exists() {
            Some(FfmpegPipe::spawn(&ref_mp4, ow, oh, vid_fps)?)
        } else {
            None
        };

        let report = run_backend(ctx, &header, &frames, spec, dlss_path, |step| {
            if let Some(p) = &mut pipe {
                p.write_frame(step.output_rgba).map_err(|e| e.to_string())?;
            }
            if let Some(rp) = &mut ref_pipe {
                rp.write_frame(step.reference_rgba).map_err(|e| e.to_string())?;
            }
            if step.step == sample_step {
                let png = frames_dir.join(format!("{}_step{:04}.png", spec.label(), step.step));
                let _ = save_rgba_png(&png, ow, oh, step.output_rgba);
                let heatmap = diff_heatmap_rgba(step.output_rgba, step.reference_rgba);
                let hm_png = frames_dir.join(format!("{}_step{:04}_heatmap.png", spec.label(), step.step));
                let _ = save_rgba_png(&hm_png, ow, oh, &heatmap);
                if !saved_ref_png {
                    let ref_png = frames_dir.join(format!("reference_step{:04}.png", step.step));
                    let _ = save_rgba_png(&ref_png, ow, oh, step.reference_rgba);
                    saved_ref_png = true;
                }
            }
            Ok(())
        })
        .map_err(anyhow::Error::msg)?;

        if let Some(p) = pipe {
            p.finish()?;
        }
        if let Some(rp) = ref_pipe {
            rp.finish()?;
        }
        let vmaf = if mp4_path.is_file() && ref_mp4.is_file() {
            let score = compute_vmaf_ffmpeg(&mp4_path, &ref_mp4);
            if !args.video {
                let _ = std::fs::remove_file(&mp4_path);
            }
            score
        } else {
            None
        };
        reports.push((report, vmaf));
    }

    if !args.video {
        let _ = std::fs::remove_file(&ref_mp4);
    }

    print_summary(&header, &reports);

    let json_reports: Vec<_> = reports
        .iter()
        .map(|(r, vmaf)| {
            serde_json::json!({
                "backend": r.spec.label(),
                "display_name": r.spec.display_name(),
                "init_ms": r.init_ms,
                "frames_evaluated": r.frames_evaluated,
                "gpu_ms_mean": r.gpu_ms_mean,
                "gpu_ms_p50": r.gpu_ms_p50,
                "gpu_ms_p95": r.gpu_ms_p95,
                "gpu_ms_p99": r.gpu_ms_p99,
                "ref_psnr_db": r.ref_psnr_db,
                "ref_ssim": r.ref_ssim,
                "ref_vmaf": vmaf,
                "ref_mae": r.ref_mae,
                "temporal_mae": r.temporal_mae,
            })
        })
        .collect();
    let report_path = out_dir.join("report.json");
    std::fs::write(
        &report_path,
        serde_json::to_string_pretty(&serde_json::json!({
            "capture": args.capture,
            "render_size": header.render_size,
            "output_size": header.output_size,
            "frame_count": header.frame_count,
            "backends": json_reports,
        }))?,
    )?;
    println!("\nReport written to {}", report_path.display());
    Ok(())
}
