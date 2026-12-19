use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use anyhow::{Context, Result, bail};
use pengvin_gpu::vk::dlssg::replay::diff_heatmap_rgba;

pub struct Export<'a> {
    out: &'a Path,
    size: [u32; 2],
    keep: bool,
    sample: usize,
    saved_reference: bool,
}

impl<'a> Export<'a> {
    pub fn new(out: &'a Path, size: [u32; 2], keep: bool, sample: usize) -> Result<Self> {
        std::fs::create_dir_all(out.join("frames"))
            .with_context(|| format!("creating {}", out.display()))?;
        Ok(Self {
            out,
            size,
            keep,
            sample,
            saved_reference: false,
        })
    }

    pub fn sample(
        &mut self,
        step: usize,
        label: &str,
        rgba: &[u8],
        reference: Option<(&str, &[u8])>,
    ) {
        if step != self.sample {
            return;
        }
        let [width, height] = self.size;
        let frames = self.out.join("frames");
        let save = |name: &str, suffix: &str, pixels: &[u8]| {
            let path = frames.join(format!("{name}_step{step:04}{suffix}.png"));
            image::save_buffer(path, pixels, width, height, image::ColorType::Rgba8)
        };
        let _ = save(label, "", rgba);
        if let Some((name, other)) = reference {
            let _ = save(label, "_heatmap", &diff_heatmap_rgba(rgba, other));
            if !self.saved_reference {
                self.saved_reference = save(name, "", other).is_ok();
            }
        }
    }

    pub fn video(&self, label: &str, fps: f64) -> Result<Video> {
        let [width, height] = self.size;
        let scratch = (!self.keep)
            .then(|| tempfile::tempdir_in(self.out))
            .transpose()?;
        let dir = scratch.as_ref().map_or(self.out, tempfile::TempDir::path);
        let path = dir.join(format!("{label}.mp4"));
        let fps_str = format!("{fps:.3}");
        let child = Command::new("ffmpeg")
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
            .arg(&path)
            .stdin(Stdio::piped())
            .spawn()
            .with_context(|| format!("failed to start ffmpeg for {}", path.display()))?;
        Ok(Video {
            child,
            path,
            _scratch: scratch,
        })
    }
}

pub struct Video {
    child: Child,
    path: PathBuf,
    _scratch: Option<tempfile::TempDir>,
}

impl Video {
    pub fn frame(&mut self, rgba: &[u8]) -> Result<(), String> {
        self.child
            .stdin
            .as_mut()
            .ok_or("writing frame to ffmpeg")?
            .write_all(rgba)
            .map_err(|_| "writing frame to ffmpeg".to_owned())
    }

    fn finish(&mut self) -> Result<()> {
        let status = self.child.wait().context("waiting for ffmpeg")?;
        if !status.success() {
            bail!("ffmpeg exited with {status}");
        }
        Ok(())
    }

    pub fn score(mut self, reference: Option<&mut Self>) -> Result<Option<f64>> {
        self.finish()?;
        let Some(reference) = reference else {
            return Ok(None);
        };
        reference.finish()?;
        Ok(compute_vmaf_ffmpeg(&self.path, &reference.path))
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        let _ = self.child.wait();
    }
}

fn compute_vmaf_ffmpeg(gen_mp4: &Path, gt_mp4: &Path) -> Option<f64> {
    let output = Command::new("ffmpeg")
        .args(["-hide_banner", "-i"])
        .arg(gen_mp4)
        .arg("-i")
        .arg(gt_mp4)
        .args([
            "-lavfi",
            "libvmaf=log_fmt=json:log_path=-",
            "-f",
            "null",
            "-",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .rev()
        .find_map(|line| {
            let (_, value) = line.split_once("VMAF score:")?;
            value
                .split_whitespace()
                .next()?
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
        })
}
