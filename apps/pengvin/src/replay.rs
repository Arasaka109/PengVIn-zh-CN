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

fn vmaf_command(generated: &Path, reference: &Path) -> Command {
    let mut command = Command::new("ffmpeg");
    command
        .args(["-hide_banner", "-i"])
        .arg(generated)
        .arg("-i")
        .arg(reference)
        // libvmaf treats a dash in log_path as a literal file name. The score is on stderr.
        .args(["-lavfi", "libvmaf", "-f", "null", "-"]);
    command
}

fn compute_vmaf_ffmpeg(gen_mp4: &Path, gt_mp4: &Path) -> Option<f64> {
    let output = vmaf_command(gen_mp4, gt_mp4).output().ok()?;
    if !output.status.success() {
        return None;
    }
    vmaf_score(&output.stderr)
}

fn vmaf_score(stderr: &[u8]) -> Option<f64> {
    String::from_utf8_lossy(stderr)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_scoring_uses_stderr_without_writing_a_filter_log() {
        let cmd = vmaf_command(Path::new("generated frames.mp4"), Path::new("reference.mp4"));
        let args: Vec<_> = cmd.get_args().collect();
        assert!(!args.iter().any(|arg| arg.to_string_lossy().contains("log_path=")));
        assert!(args.windows(3).any(|a| a == ["-f", "null", "-"]));
        let stderr = b"[libvmaf @ 0x123] VMAF score: 77.032152\n[libvmaf] VMAF score: nan\n";
        assert_eq!(vmaf_score(stderr), Some(77.032152));
        assert_eq!(vmaf_score(b"VMAF score: inf\n"), None);
    }
}
