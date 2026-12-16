use crate::{model, storage};
use anyhow::{Context, Result, ensure};
use std::{fs, io::Write, path::Path};

pub const PROTOCOL: u16 = 2;
pub const ID: &str = "38720bf1d882b115bc4b7c511fb15327c0b893bde5abe998feb5da7d602cde7d";
pub const BYTES: usize = 288598;
const MANIFEST: usize = 62;
const HEADER: usize = 296;
const SLOT: &str = "SARC0000~f3a9b4e1a0576c96/v1";

pub struct Save(Vec<u8>);

impl Save {
    fn read(path: &Path) -> Result<Self> {
        let meta = path.symlink_metadata()?;
        ensure!(
            meta.is_file() && meta.len() == BYTES as u64,
            "invalid benchmark save"
        );
        Self::verified(fs::read(path)?)
    }

    fn verified(bytes: Vec<u8>) -> Result<Self> {
        ensure!(
            bytes.len() == BYTES && model::digest(&bytes) == ID,
            "invalid benchmark save"
        );
        Ok(Self(bytes))
    }

    fn store(&self, folder: &Path) -> Result<()> {
        storage::folder(folder)?;
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        file.write_all(&self.0)?;
        file.persist(folder.join(ID))?;
        Ok(())
    }

    pub fn stage(blobs: &Path) -> Result<()> {
        if Self::read(&blobs.join(ID)).is_ok() {
            return Ok(());
        }
        Self::read(&storage::root().join("benchmark-save"))
            .context("The benchmark save is missing or damaged.")?
            .store(blobs)
    }

    pub fn cached() -> Option<Self> {
        Self::read(&storage::cache().join("saves").join(ID)).ok()
    }

    pub fn cache(bytes: Vec<u8>) -> Result<Self> {
        let save = Self::verified(bytes)?;
        save.store(&storage::cache().join("saves"))?;
        Ok(save)
    }

    pub fn attach(self, profile: &mut crate::Profile) -> Result<()> {
        let root = profile
            .snapshot
            .first()
            .and_then(|(path, _)| path.ancestors().nth(3))
            .context("Missing title profile")?;
        let dir = root.join(SLOT);
        let (manifest, rest) = self.0.split_at(MANIFEST);
        let (header, data) = rest.split_at(HEADER);
        for (name, bytes) in [("0", data), ("1", header), ("manifest", manifest)] {
            profile.snapshot.push((dir.join(name), bytes.to_vec()));
        }
        Ok(())
    }
}
