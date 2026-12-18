//! What the Mods page does for Villain Wear beyond any mod: its README, and its optional asset pack
//! (`villain-wear-meshpatch/` and `villain-wear-styles.tsv`), downloaded on demand into its data
//! folder.
use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use pengvin_gui::StylePack;

/// Its package's id, and the name of its folder in a mods folder.
const ID: &str = "villain-wear";

/// Whether the row `row` is Villain Wear's package: a library in its folder.
pub(super) fn package(row: &str) -> bool {
    Path::new(row).parent() == Some(Path::new(ID))
}

/// Villain Wear's README and its pictures, for its package's row or the row offering to build it.
pub(super) fn readme(row: &str) -> Option<(&'static str, &'static [(&'static str, &'static [u8])])> {
    (package(row) || super::offer::find(row).is_some_and(|spec| spec.id == ID)).then_some((README, PICTURES))
}

const PREVIEW: &[u8] = include_bytes!("villain-wear-preview.jpg");
const PICTURES: &[(&str, &[u8])] = &[("villain-wear-preview.jpg", PREVIEW)];

const README: &str = "\
### Studio
Press **F5**, or hold **RB** and press **D-pad Left**. Pressing Left first keeps the radio controls active.

### Animation wheel
Set `anim_wheel_mode = standalone` in `villain-wear-render.txt`. Hold **6**, or hold **LB** and press **D-pad Up**.

### Optional styles
The pack includes hair adjustments for hats, fur models and item cards. You can hide the Fur tab in Studio settings without removing the models.

![Villain Wear illustration](villain-wear-preview.jpg)

*Illustration, not a screenshot.*
";

const ARCHIVE_URL: &str = "https://codeload.github.com/Villain-GH/villain-wear-assets/tar.gz/ffc5928ed04be65e7d65bece7888a8e89fe95381";
const ARCHIVE_SHA256: &str = "c0e31cd3042edceeef1eedf9ba3b7fc09e973eeabcce9cb968463087ccfad2f1";
const MESHPATCH_DIR: &str = "villain-wear-meshpatch";
const MESHPATCH_INDEX: &str = "index.tsv";
const STYLES_FILE: &str = "villain-wear-styles.tsv";
const CARDS_DIR: &str = "villain-wear-captures-cutout";

fn complete(folder: &Path) -> bool {
    folder.join(STYLES_FILE).is_file() && folder.join(MESHPATCH_DIR).join(MESHPATCH_INDEX).is_file()
}

pub(super) fn discover(folder: &Path, package: &Path, mods: &Path) -> StylePack {
    match installed(folder) {
        StylePack::Missing if complete(package)
            || complete(mods)
            || complete(&mods.join("villain-wear-assets"))
            || complete(&pengvin_core::paths::data_home().join("saves/villain-wear")) => StylePack::External,
        pack => pack,
    }
}

fn installed(folder: &Path) -> StylePack {
    if !complete(folder) {
        return StylePack::Missing;
    }
    let index = folder.join(MESHPATCH_DIR).join(MESHPATCH_INDEX);
    if !index.metadata().is_ok_and(|meta| meta.len() <= 4 * 1024 * 1024) {
        return StylePack::Other;
    }
    let Ok(mesh) = crate::setup::tool::sha256_of(&index) else { return StylePack::Other };
    let cards = folder.join(CARDS_DIR).join(MESHPATCH_INDEX);
    let cards = cards
        .metadata()
        .is_ok_and(|meta| meta.len() <= 16 * 1024 * 1024)
        .then(|| crate::setup::tool::sha256_of(&cards).ok())
        .flatten();
    pack(&mesh, cards.as_deref())
}

/// Which pack a meshpatch index and a card index (by their SHA-256) came from.
fn pack(mesh: &str, cards: Option<&str>) -> StylePack {
    const MESH: &str = "8593ffddfd28a6550ec72521af7e44ba96bcaa0759be012936278d400efed28a";
    const MESH_WITHOUT_FUR: &str = "256273f2da931e68b4ad7baae6ed8965ab1ed1814fe0b576b507658edcd91ccb";
    const CARDS: &str = "1322ee43b9ff6de0a8a072f661916943614113a152a8656b4dcb8e76aaed26c0";
    match (mesh, cards) {
        (MESH, Some(CARDS)) => StylePack::Current,
        (MESH | MESH_WITHOUT_FUR, _) => StylePack::Outdated,
        _ => StylePack::Other,
    }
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
            "268435456",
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
    let new_cards = extracted.join(CARDS_DIR);
    let has_new_cards = new_cards.symlink_metadata().is_ok_and(|m| m.is_dir());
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
    let target_cards = dest.join(CARDS_DIR);
    let backup = work.path().join("old-meshpatch");
    let backup_styles = work.path().join("old-styles.tsv");
    let backup_cards = work.path().join("old-cards");
    let had_old = target_meshpatch.try_exists()?;
    if had_old {
        ensure!(
            target_meshpatch.symlink_metadata()?.is_dir(),
            "Expected a folder at {}",
            target_meshpatch.display()
        );
    }
    let had_old_styles = target_styles.try_exists()?;
    let had_old_cards = has_new_cards && target_cards.try_exists()?;
    if had_old_cards {
        ensure!(
            target_cards.symlink_metadata()?.is_dir(),
            "Expected a folder at {}",
            target_cards.display()
        );
    }

    let mut backed_mesh = false;
    let mut backed_styles = false;
    let mut backed_cards = false;
    let mut moved_mesh = false;
    let mut moved_styles = false;
    let mut moved_cards = false;
    let install = (|| -> std::io::Result<()> {
        if had_old {
            fs::rename(&target_meshpatch, &backup)?;
            backed_mesh = true;
        }
        if had_old_styles {
            fs::rename(&target_styles, &backup_styles)?;
            backed_styles = true;
        }
        if had_old_cards {
            fs::rename(&target_cards, &backup_cards)?;
            backed_cards = true;
        }
        fs::rename(&new_meshpatch, &target_meshpatch)?;
        moved_mesh = true;
        fs::rename(&new_styles, &target_styles)?;
        moved_styles = true;
        if has_new_cards {
            fs::rename(&new_cards, &target_cards)?;
            moved_cards = true;
        }
        Ok(())
    })();
    if let Err(why) = install {
        let rollback = (|| -> std::io::Result<()> {
            if moved_cards {
                fs::rename(&target_cards, &new_cards)?;
            }
            if moved_styles {
                fs::rename(&target_styles, &new_styles)?;
            }
            if moved_mesh {
                fs::rename(&target_meshpatch, &new_meshpatch)?;
            }
            if backed_cards {
                fs::rename(&backup_cards, &target_cards)?;
            }
            if backed_styles {
                fs::rename(&backup_styles, &target_styles)?;
            }
            if backed_mesh {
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
        assert_eq!(installed(dest.path()), StylePack::Missing);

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
        assert_eq!(installed(dest.path()), StylePack::Other);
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
    fn only_the_current_pack_with_its_cards_is_current() {
        const MESH: &str = "8593ffddfd28a6550ec72521af7e44ba96bcaa0759be012936278d400efed28a";
        const MESH_WITHOUT_FUR: &str = "256273f2da931e68b4ad7baae6ed8965ab1ed1814fe0b576b507658edcd91ccb";
        const CARDS: &str = "1322ee43b9ff6de0a8a072f661916943614113a152a8656b4dcb8e76aaed26c0";
        const OLD_CARDS: &str = "774f10860a45863bc76b6c9cbf75271034b9d58eb1f0f9b5804ba38b52eef267";
        for (mesh, cards, want) in [
            (MESH, Some(CARDS), StylePack::Current),
            (MESH, Some(OLD_CARDS), StylePack::Outdated),
            (MESH, None, StylePack::Outdated),
            (MESH_WITHOUT_FUR, Some(CARDS), StylePack::Outdated),
            ("0", Some(CARDS), StylePack::Other),
        ] {
            assert_eq!(pack(mesh, cards), want, "{mesh} {cards:?}");
        }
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

    #[test]
    fn install_from_archive_installs_and_replaces_cutout_cards() {
        let src1 = tempfile::tempdir().unwrap();
        let src2 = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();

        let v1 = make_archive(
            src1.path(),
            &[
                ("villain-wear-meshpatch/index.tsv", "v1\n"),
                ("villain-wear-styles.tsv", "styles-v1\n"),
                ("villain-wear-captures-cutout/index.tsv", "cards-v1\n"),
                ("villain-wear-captures-cutout/cards.pack", "pack-v1"),
            ],
        );
        install_from_archive(&v1, dest.path()).unwrap();
        assert_eq!(
            fs::read_to_string(dest.path().join("villain-wear-captures-cutout/index.tsv")).unwrap(),
            "cards-v1\n"
        );

        let v2 = make_archive(
            src2.path(),
            &[
                ("villain-wear-meshpatch/index.tsv", "v2\n"),
                ("villain-wear-styles.tsv", "styles-v2\n"),
                ("villain-wear-captures-cutout/index.tsv", "cards-v2\n"),
            ],
        );
        install_from_archive(&v2, dest.path()).unwrap();
        assert_eq!(
            fs::read_to_string(dest.path().join("villain-wear-captures-cutout/index.tsv")).unwrap(),
            "cards-v2\n"
        );
        assert!(!dest.path().join("villain-wear-captures-cutout/cards.pack").exists());
    }

    #[test]
    fn non_dir_cutout_target_aborts_before_touching_meshpatch_or_styles() {
        let src = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        fs::create_dir_all(dest.path().join("villain-wear-meshpatch")).unwrap();
        fs::write(dest.path().join("villain-wear-meshpatch/index.tsv"), "orig\n").unwrap();
        fs::write(dest.path().join("villain-wear-styles.tsv"), "orig-styles\n").unwrap();
        fs::write(dest.path().join("villain-wear-captures-cutout"), "not-a-dir").unwrap();

        let v1 = make_archive(
            src.path(),
            &[
                ("villain-wear-meshpatch/index.tsv", "new\n"),
                ("villain-wear-styles.tsv", "new-styles\n"),
                ("villain-wear-captures-cutout/index.tsv", "cards\n"),
            ],
        );
        assert!(install_from_archive(&v1, dest.path()).is_err());
        assert_eq!(
            fs::read_to_string(dest.path().join("villain-wear-meshpatch/index.tsv")).unwrap(),
            "orig\n"
        );
        assert_eq!(
            fs::read_to_string(dest.path().join("villain-wear-styles.tsv")).unwrap(),
            "orig-styles\n"
        );
    }
}
