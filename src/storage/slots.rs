use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use chrono::Utc;
use serde::Serialize;

use crate::protocol::config::ScreenConfig;
use crate::protocol::packet::FRAME_BLOCK_SIZE;

/// Returns `$XDG_DATA_HOME/gmkctl` or `$HOME/.local/share/gmkctl`.
pub fn data_dir() -> Result<PathBuf> {
    if let Ok(xdg) = env::var("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            return Ok(PathBuf::from(xdg).join("gmkctl"));
        }
    }
    let home = env::var("HOME").context("HOME environment variable not set")?;
    Ok(PathBuf::from(home).join(".local/share/gmkctl"))
}

#[derive(Serialize)]
struct ConfigBackup {
    captured_at_utc: String,
    vid: String,
    pid: String,
    raw_hex: String,
    show_image: u8,
    image1_frames: u8,
    image2_frames: u8,
    frame_duration_ms: u16,
    time: Option<String>,
}

/// Saves a private (0600) JSON backup of the 48-byte config before any write.
pub fn backup_config(vid: u16, pid: u16, config: &ScreenConfig) -> Result<PathBuf> {
    let dir = data_dir()?.join("backups");
    fs::create_dir_all(&dir)
        .with_context(|| format!("failed to create backup directory {}", dir.display()))?;

    let now = Utc::now();
    let filename = format!(
        "config-{vid:04x}-{pid:04x}-{}.json",
        now.format("%Y%m%dT%H%M%S%.3fZ")
    );
    let path = dir.join(filename);

    let backup = ConfigBackup {
        captured_at_utc: now.to_rfc3339(),
        vid: format!("{vid:04x}"),
        pid: format!("{pid:04x}"),
        raw_hex: config.to_hex(),
        show_image: config.show_image_raw(),
        image1_frames: config.image1_frames(),
        image2_frames: config.image2_frames(),
        frame_duration_ms: config.frame_duration_ms(),
        time: config.time().ok().map(|t| t.to_string()),
    };

    let json = serde_json::to_string_pretty(&backup)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .with_context(|| format!("failed to create backup {}", path.display()))?;
    file.write_all(json.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    Ok(path)
}

fn slot_cache_path(vid: u16, pid: u16, slot: u8) -> Result<PathBuf> {
    if slot != 1 && slot != 2 {
        bail!("invalid slot {slot}: must be 1 or 2");
    }
    Ok(data_dir()?
        .join("slots")
        .join(format!("{vid:04x}-{pid:04x}"))
        .join(format!("slot{slot}.bin")))
}

/// Persists encoded RGB565-BE frame blocks for `slot` (1 or 2).
pub fn save_slot(vid: u16, pid: u16, slot: u8, data: &[u8]) -> Result<PathBuf> {
    if data.is_empty() || data.len() % FRAME_BLOCK_SIZE != 0 {
        bail!(
            "slot {slot} cache size ({}) must be a non-zero multiple of {FRAME_BLOCK_SIZE}",
            data.len()
        );
    }
    let path = slot_cache_path(vid, pid, slot)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, data)
        .with_context(|| format!("failed to write slot cache {}", path.display()))?;
    Ok(path)
}

/// Loads previously cached frame blocks for `slot` (1 or 2), if present and valid.
pub fn load_slot(vid: u16, pid: u16, slot: u8) -> Result<Option<Vec<u8>>> {
    let path = slot_cache_path(vid, pid, slot)?;
    if !path.exists() {
        return Ok(None);
    }
    let data = fs::read(&path)
        .with_context(|| format!("failed to read slot cache {}", path.display()))?;
    if data.is_empty() || data.len() % FRAME_BLOCK_SIZE != 0 {
        return Ok(None);
    }
    Ok(Some(data))
}
