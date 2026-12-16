use crate::{
    executor::{regular, supervised},
    model, sandbox, storage,
};
use anyhow::{Context, Result, ensure};
use pengvin_core::radv::{COMMIT, OPTIONS};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, SystemTime},
};
use tokio::{process::Command, sync::watch};

const BINARY_LIMIT: u64 = 128 << 20;

pub fn recipe() -> String {
    model::digest(format!("radv-1 {COMMIT} {}", OPTIONS.join(" ")).as_bytes())
}

pub fn available(profile: &sandbox::Profile) -> bool {
    !profile.nvidia
        && profile.deps.join("mesa/.git/objects").is_dir()
        && profile.deps.join("venv/bin/python").is_file()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub upstream: String,
    pub recipe: String,
    pub patches: Vec<String>,
}

impl Plan {
    pub fn new(patches: Vec<String>) -> Self {
        Self {
            upstream: COMMIT.into(),
            recipe: recipe(),
            patches,
        }
    }
    pub fn valid(&self, variants: usize) -> bool {
        model::hex(&self.upstream, 40)
            && model::hex(&self.recipe, 64)
            && self.patches.len() == variants
            && self.patches.iter().all(|v| model::hex(v, 64))
    }
    pub fn key(&self, variant: usize) -> String {
        model::digest(format!("{}:{}", self.recipe, self.patches[variant]).as_bytes())
    }
    pub fn cached(&self, variant: usize) -> Option<Artifact> {
        if self.recipe != recipe() || self.upstream != COMMIT {
            return None;
        }
        let folder = cache().join(self.key(variant));
        let binary = folder.join("libvulkan_radeon.so");
        let digest = checksum(&binary).ok()?;
        if fs::read_to_string(folder.join("checksum")).ok()? != digest {
            return None;
        }
        let _ = File::open(&folder).and_then(|f| f.set_modified(SystemTime::now()));
        Some(Artifact { binary, digest })
    }
    pub async fn build(
        &self,
        variant: usize,
        profile: &sandbox::Profile,
        tree: &Path,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Artifact> {
        ensure!(
            self.recipe == recipe() && self.upstream == COMMIT && available(profile),
            "this RADV toolchain is unavailable"
        );
        let patch = tree.join("patches/mesa.patch");
        let mut data = Vec::new();
        regular(&patch, model::EXPANDED_LIMIT as u64)?.read_to_end(&mut data)?;
        ensure!(
            model::digest(&data) == self.patches[variant],
            "Mesa patch does not match the plan"
        );
        let key = self.key(variant);
        let folder = cache();
        storage::folder(&folder)?;
        let draft = tempfile::tempdir_in(&folder)?;
        let archive = draft.path().join("mesa.tar");
        let mut child = Command::new("git")
            .args(["--no-lazy-fetch", "-C"])
            .arg(profile.deps.join("mesa"))
            .args(["archive", "--format=tar", COMMIT])
            .stdin(Stdio::null())
            .stdout(File::create(&archive)?)
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        supervised(
            &mut child,
            cancel,
            Duration::from_secs(120),
            Some(draft.path()),
            async { Ok(()) },
        )
        .await
        .context("Mesa sources unavailable")?;
        let root = draft.path().join("work");
        storage::folder(&root)?;
        let mut worker = sandbox::radv(&root, &archive, &patch, profile, &key)?.spawn()?;
        supervised(
            &mut worker,
            cancel,
            Duration::from_secs(2400),
            Some(&root),
            async { Ok(()) },
        )
        .await
        .context("RADV compilation failed")?;
        let built = root.join("libvulkan_radeon.so");
        let digest = checksum(&built)?;
        let stage = tempfile::tempdir_in(&folder)?;
        fs::copy(&built, stage.path().join("libvulkan_radeon.so"))?;
        fs::write(stage.path().join("checksum"), &digest)?;
        let dest = folder.join(&key);
        if dest.exists() {
            fs::remove_dir_all(&dest)?;
        }
        fs::rename(stage.path(), &dest)?;
        Ok(Artifact {
            binary: dest.join("libvulkan_radeon.so"),
            digest,
        })
    }
}

fn cache() -> PathBuf {
    storage::cache().join("radv")
}

pub fn prune(active: &Plan) {
    let protected = (0..active.patches.len())
        .map(|i| active.key(i))
        .collect::<Vec<_>>();
    let mut entries = fs::read_dir(cache())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            if !model::hex(&name, 64) || protected.contains(&name) {
                return None;
            }
            Some((e.metadata().ok()?.modified().ok()?, e.path()))
        })
        .collect::<Vec<_>>();
    entries.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    for (_, path) in entries
        .into_iter()
        .skip(12usize.saturating_sub(protected.len()))
    {
        let _ = fs::remove_dir_all(path);
    }
}

fn checksum(path: &Path) -> Result<String> {
    let mut file = regular(path, BINARY_LIMIT)?;
    let mut header = [0; 4];
    file.read_exact(&mut header)?;
    ensure!(&header == b"\x7fELF", "invalid RADV library");
    Ok(blake3::Hasher::new()
        .update(&header)
        .update_reader(file)?
        .finalize()
        .to_hex()
        .to_string())
}

pub struct Artifact {
    pub binary: PathBuf,
    pub digest: String,
}
