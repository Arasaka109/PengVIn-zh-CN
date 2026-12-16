//! Optional asset pack for Villain Wear (`villain-wear-meshpatch/` and `villain-wear-styles.tsv`),
//! downloaded on demand from the Mods page into Villain Wear's configured data folder.
use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};

pub(super) const VILLAIN_WEAR_KEY: &str = "title.villain_wear";

const ARCHIVE_URL: &str = "https://codeload.github.com/Villain-GH/villain-wear-assets/tar.gz/8676832dfbf06635f830e081d682043d2f39ab94";
const ARCHIVE_SHA256: &str = "e709145cf5c606e8362aa4afc9aee47c703e59ffa2e1c2a74b7e33a8c9cb6b1f";
const MESHPATCH_DIR: &str = "villain-wear-meshpatch";
const MESHPATCH_INDEX: &str = "index.tsv";
const STYLES_FILE: &str = "villain-wear-styles.tsv";

/// True when both the fursuit mesh-patch index and style catalog are present in `folder`.
pub(super) fn installed(folder: &Path) -> bool {
    folder.join(MESHPATCH_DIR).join(MESHPATCH_INDEX).is_file() && folder.join(STYLES_FILE).is_file()
}

pub(super) fn download_and_install(dest: &Path) -> Result<()> {
    fs::create_dir_all(dest).with_context(|| format!("create {}", dest.display()))?;
    let staging =
        tempfile::tempdir_in(dest).with_context(|| format!("staging in {}", dest.display()))?;
    let archive = staging.path().join("villain-wear-assets.tar.gz");
    let out = Command::new("curl")
        .args([
            "-q",
            "-fsSL",
            "--proto",
            "=https",
            "--connect-timeout",
            "15",
            "--max-time",
            "300",
            "--max-filesize",
            "134217728",
            "-o",
        ])
        .arg(&archive)
        .arg(ARCHIVE_URL)
        .output()
        .context("running curl to download villain-wear-assets")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let msg = stderr.trim();
        if msg.is_empty() {
            bail!("curl exited with {}", out.status);
        }
        bail!("download failed: {msg}");
    }
    ensure!(
        crate::setup::tool::sha256_of(&archive)? == ARCHIVE_SHA256,
        "The downloaded asset pack did not match this release."
    );
    install_from_archive(&archive, dest)
}

pub(super) fn install_from_archive(archive: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest).with_context(|| format!("create {}", dest.display()))?;
    let work =
        tempfile::tempdir_in(dest).with_context(|| format!("staging in {}", dest.display()))?;
    let extracted = work.path().join("extracted");
    fs::create_dir(&extracted).context("create extraction dir")?;

    let out = Command::new("tar")
        .args(["-xzf"])
        .arg(archive)
        .args([
            "--strip-components=1",
            "--no-same-owner",
            "--no-same-permissions",
            "-C",
        ])
        .arg(&extracted)
        .output()
        .context("running tar to extract villain-wear-assets")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let msg = stderr.trim();
        if msg.is_empty() {
            bail!("tar exited with {}", out.status);
        }
        bail!("extract failed: {msg}");
    }

    let new_meshpatch = extracted.join(MESHPATCH_DIR);
    let new_index = new_meshpatch.join(MESHPATCH_INDEX);
    let new_styles = extracted.join(STYLES_FILE);
    ensure!(
        new_meshpatch.symlink_metadata().is_ok_and(|m| m.is_dir()),
        "archive is missing {MESHPATCH_DIR}/"
    );
    ensure!(
        new_index.symlink_metadata().is_ok_and(|m| m.is_file()),
        "archive is missing {MESHPATCH_DIR}/{MESHPATCH_INDEX}"
    );
    ensure!(
        new_styles.symlink_metadata().is_ok_and(|m| m.is_file()),
        "archive is missing {STYLES_FILE}"
    );

    let folder = fs::File::open(dest)?;
    folder
        .try_lock()
        .context("Another asset update is in progress.")?;
    let target_meshpatch = dest.join(MESHPATCH_DIR);
    let target_styles = dest.join(STYLES_FILE);
    let backup = work.path().join("old-meshpatch");
    let had_old = target_meshpatch.try_exists()?;
    if had_old {
        ensure!(
            target_meshpatch.symlink_metadata()?.is_dir(),
            "Expected a folder at {}",
            target_meshpatch.display()
        );
        fs::rename(&target_meshpatch, &backup)
            .with_context(|| format!("move {}", target_meshpatch.display()))?;
    }
    let mut moved = false;
    let install = fs::rename(&new_meshpatch, &target_meshpatch).and_then(|()| {
        moved = true;
        fs::rename(&new_styles, &target_styles)
    });
    if let Err(why) = install {
        let rollback = (|| -> std::io::Result<()> {
            if moved {
                fs::rename(&target_meshpatch, &new_meshpatch)?;
            }
            if had_old {
                fs::rename(&backup, &target_meshpatch)?;
            }
            Ok(())
        })();
        if let Err(error) = rollback {
            let saved = work.keep();
            bail!(
                "Asset update failed: {why}. Recovery failed: {error}. Files kept in {}",
                saved.display()
            );
        }
        return Err(why).context("Could not install Villain Wear assets");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_archive(dir: &Path, entries: &[(&str, &str)]) -> std::path::PathBuf {
        let root = dir.join("villain-wear-assets-main");
        fs::create_dir_all(&root).unwrap();
        for (rel, content) in entries {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, content).unwrap();
        }
        let archive = dir.join("assets.tar.gz");
        let status = Command::new("tar")
            .args(["-czf"])
            .arg(&archive)
            .args(["-C"])
            .arg(dir)
            .arg("villain-wear-assets-main")
            .status()
            .unwrap();
        assert!(status.success());
        archive
    }

    #[test]
    fn install_from_archive_replaces_assets_and_preserves_user_files() {
        let src = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        assert!(!installed(dest.path()));

        // Existing user config and saves must survive install and update.
        fs::write(dest.path().join("villain-wear.cfg"), "body_shape = on\n").unwrap();

        let v1 = make_archive(
            src.path(),
            &[
                ("villain-wear-meshpatch/index.tsv", "v1\n"),
                ("villain-wear-meshpatch/fur.bin", "blob1"),
                ("villain-wear-styles.tsv", "styles-v1\n"),
            ],
        );
        install_from_archive(&v1, dest.path()).unwrap();
        assert!(installed(dest.path()));
        assert_eq!(
            fs::read_to_string(dest.path().join("villain-wear-meshpatch/index.tsv")).unwrap(),
            "v1\n"
        );
        assert_eq!(
            fs::read_to_string(dest.path().join("villain-wear-styles.tsv")).unwrap(),
            "styles-v1\n"
        );
        assert_eq!(
            fs::read_to_string(dest.path().join("villain-wear.cfg")).unwrap(),
            "body_shape = on\n"
        );

        // Update replaces old meshpatch files cleanly.
        let src2 = tempfile::tempdir().unwrap();
        let v2 = make_archive(
            src2.path(),
            &[
                ("villain-wear-meshpatch/index.tsv", "v2\n"),
                ("villain-wear-styles.tsv", "styles-v2\n"),
            ],
        );
        install_from_archive(&v2, dest.path()).unwrap();
        assert_eq!(
            fs::read_to_string(dest.path().join("villain-wear-meshpatch/index.tsv")).unwrap(),
            "v2\n"
        );
        assert!(!dest.path().join("villain-wear-meshpatch/fur.bin").exists());
        assert_eq!(
            fs::read_to_string(dest.path().join("villain-wear-styles.tsv")).unwrap(),
            "styles-v2\n"
        );
        assert_eq!(
            fs::read_to_string(dest.path().join("villain-wear.cfg")).unwrap(),
            "body_shape = on\n"
        );
    }

    #[test]
    fn invalid_archive_leaves_existing_assets_untouched() {
        let src = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        fs::create_dir_all(dest.path().join("villain-wear-meshpatch")).unwrap();
        fs::write(
            dest.path().join("villain-wear-meshpatch/index.tsv"),
            "keep\n",
        )
        .unwrap();
        fs::write(dest.path().join("villain-wear-styles.tsv"), "keep-styles\n").unwrap();

        let bad = make_archive(src.path(), &[("README.md", "incomplete\n")]);
        assert!(install_from_archive(&bad, dest.path()).is_err());
        assert_eq!(
            fs::read_to_string(dest.path().join("villain-wear-meshpatch/index.tsv")).unwrap(),
            "keep\n"
        );
        assert_eq!(
            fs::read_to_string(dest.path().join("villain-wear-styles.tsv")).unwrap(),
            "keep-styles\n"
        );
    }
}
