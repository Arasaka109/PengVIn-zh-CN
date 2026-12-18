//! Redacted bug report packer (clean-room Rust).
//!
//! Reads `villain-wear.log`, `protagonist-swap.log`, and `villain-wear-render.txt` beside the DLL,
//! redacts Windows username and PC name, and writes `villain-wear-bug-report.zip`.

use std::path::PathBuf;

use crate::usability_logic::{build_zip_store, redact_pii};

const REPORT_FILES: [&str; 3] = [
    "villain-wear.log",
    "protagonist-swap.log",
    "villain-wear-render.txt",
];

pub const REPORT_ZIP_NAME: &str = "villain-wear-bug-report.zip";

/// Packs available diagnostic logs beside the DLL into a PII-redacted ZIP archive.
pub fn pack_bug_report() -> Result<(PathBuf, usize), String> {
    let username = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_default();
    let computer = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_default();

    let mut owned: Vec<(&'static str, Vec<u8>)> = Vec::new();
    for &name in &REPORT_FILES {
        if let Some(Ok(text)) = crate::read_beside(name, 8 * 1024 * 1024) {
            let redacted = redact_pii(&text, &username, &computer);
            owned.push((name, redacted.into_bytes()));
        }
    }
    if owned.is_empty() {
        return Err("no diagnostic logs found beside the DLL".into());
    }
    let refs: Vec<(&str, &[u8])> = owned.iter().map(|(n, b)| (*n, b.as_slice())).collect();
    let zip_bytes = build_zip_store(&refs);
    let out_path = crate::beside(REPORT_ZIP_NAME).ok_or_else(|| "cannot resolve DLL folder".to_string())?;
    std::fs::write(&out_path, &zip_bytes).map_err(|e| format!("write failed: {e}"))?;
    crate::log(&format!(
        "bug_report: packed {} files ({} bytes) into {}",
        owned.len(),
        zip_bytes.len(),
        out_path.display()
    ));
    Ok((out_path, owned.len()))
}
