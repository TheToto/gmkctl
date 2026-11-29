use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::media::image::{
    default_dimensions, encode_raw_frames, load_raw_frames, CropRect, EncodedAnimation, FitMode,
};
use crate::protocol::config::ScreenConfig;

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
    prune_old_backups(&dir, 50);
    Ok(path)
}

fn prune_old_backups(dir: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            if name.starts_with("config-") && name.ends_with(".json") {
                Some((name, e.path()))
            } else {
                None
            }
        })
        .collect();
    if files.len() <= keep {
        return;
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let remove_count = files.len() - keep;
    for (_, old_path) in files.into_iter().take(remove_count) {
        let _ = fs::remove_file(old_path);
    }
}

fn validate_slot(slot: u8) -> Result<()> {
    if slot != 1 && slot != 2 {
        bail!("invalid slot {slot}: must be 1 or 2");
    }
    Ok(())
}

fn slots_dir() -> Result<PathBuf> {
    Ok(data_dir()?.join("slots"))
}

fn slot_read_dirs() -> Result<Vec<PathBuf>> {
    let base = slots_dir()?;
    let mut dirs = vec![base.clone(), base.join("shared")];
    if !Path::new("/.flatpak-info").exists() {
        if let Ok(home) = env::var("HOME") {
            let flatpak =
                PathBuf::from(home).join(".var/app/io.github.toto.GmkKeyboard/data/gmkctl/slots");
            dirs.push(flatpak.clone());
            dirs.push(flatpak.join("shared"));
        }
    }
    Ok(dirs)
}

fn default_true() -> bool {
    true
}

/// Shared slot preset storing the original source media and crop/timing settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlotDraft {
    pub display_name: String,
    pub source_file: String,
    #[serde(default)]
    pub crop: Option<CropRect>,
    #[serde(default)]
    pub fit: FitMode,
    #[serde(default = "default_true")]
    pub aspect_locked: bool,
    pub max_frames: Option<usize>,
    pub delay_override: Option<u16>,
}

fn remove_old_slot_sources(dir: &Path, slot: u8, keep_name: Option<&str>) {
    let prefix = format!("slot{slot}_source.");
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                if name.starts_with(&prefix) && keep_name != Some(name) {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
    }
}

/// Copies the original image/GIF into shared storage and writes `slot{slot}.json`.
#[allow(clippy::too_many_arguments)]
pub fn save_slot_draft(
    slot: u8,
    source_path: &Path,
    display_name: &str,
    crop: Option<CropRect>,
    fit: FitMode,
    aspect_locked: bool,
    max_frames: Option<usize>,
    delay_override: Option<u16>,
) -> Result<(SlotDraft, PathBuf)> {
    validate_slot(slot)?;
    let dir = slots_dir()?;
    fs::create_dir_all(&dir)?;

    let ext = source_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .filter(|e| !e.is_empty() && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or_else(|| "img".to_string());
    let dest_name = format!("slot{slot}_source.{ext}");
    let dest_path = dir.join(&dest_name);

    let same_file = fs::canonicalize(source_path).ok() == fs::canonicalize(&dest_path).ok();
    if !same_file {
        fs::copy(source_path, &dest_path).with_context(|| {
            format!(
                "failed to copy source {} to {}",
                source_path.display(),
                dest_path.display()
            )
        })?;
    }
    remove_old_slot_sources(&dir, slot, Some(&dest_name));

    let draft = SlotDraft {
        display_name: display_name.to_string(),
        source_file: dest_name,
        crop,
        fit,
        aspect_locked,
        max_frames,
        delay_override,
    };
    let json_path = dir.join(format!("slot{slot}.json"));
    let json = serde_json::to_string_pretty(&draft)?;
    fs::write(&json_path, format!("{json}\n"))
        .with_context(|| format!("failed to write {}", json_path.display()))?;
    Ok((draft, dest_path))
}

/// Loads the shared draft and source file path for `slot` (1 or 2).
pub fn load_slot_draft(slot: u8) -> Result<Option<(SlotDraft, PathBuf)>> {
    validate_slot(slot)?;
    let filename = format!("slot{slot}.json");
    for dir in slot_read_dirs()? {
        let json_path = dir.join(&filename);
        if !json_path.exists() {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&json_path) else {
            continue;
        };
        let Ok(draft) = serde_json::from_str::<SlotDraft>(&raw) else {
            continue;
        };
        let src_path = dir.join(&draft.source_file);
        if src_path.is_file() {
            return Ok(Some((draft, src_path)));
        }
    }
    Ok(None)
}

/// Encodes a `SlotDraft` + source file into 65,536-byte RGB565-BE frame blocks.
pub fn encode_slot_draft(draft: &SlotDraft, src_path: &Path) -> Result<EncodedAnimation> {
    let (w, h) = default_dimensions();
    let raw = load_raw_frames(src_path)?;
    Ok(encode_raw_frames(
        &raw,
        w,
        h,
        draft.crop,
        draft.fit,
        draft.max_frames,
    ))
}

/// Loads and encodes the saved draft for `slot` (1 or 2), if present.
pub fn load_slot_frames(slot: u8) -> Result<Option<EncodedAnimation>> {
    match load_slot_draft(slot)? {
        Some((draft, src_path)) => Ok(Some(encode_slot_draft(&draft, &src_path)?)),
        None => Ok(None),
    }
}

/// Clears the shared draft, copied source media, and any legacy `.bin` file for `slot` (1 or 2).
pub fn clear_slot_draft(slot: u8) -> Result<()> {
    validate_slot(slot)?;
    let base = slots_dir()?;
    for dir in [base.clone(), base.join("shared")] {
        for filename in [format!("slot{slot}.json"), format!("slot{slot}.bin")] {
            let path = dir.join(filename);
            if path.exists() {
                fs::remove_file(&path)?;
            }
        }
        remove_old_slot_sources(&dir, slot, None);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_slot_draft_backwards_compatibility() {
        let legacy_json = r#"{
            "display_name": "anim.gif",
            "source_file": "slot1_source.gif",
            "crop": { "x": 0.1, "y": 0.2, "w": 0.5, "h": 0.5 },
            "aspect_locked": true,
            "max_frames": 20,
            "delay_override": 100
        }"#;
        let parsed: SlotDraft = serde_json::from_str(legacy_json).unwrap();
        assert!(parsed.crop.is_some());
        assert_eq!(parsed.fit, FitMode::Stretch);
        assert!(parsed.aspect_locked);

        let minimal_json = r#"{
            "display_name": "cli.png",
            "source_file": "slot2_source.png",
            "max_frames": null,
            "delay_override": null
        }"#;
        let minimal: SlotDraft = serde_json::from_str(minimal_json).unwrap();
        assert!(minimal.crop.is_none());
        assert_eq!(minimal.fit, FitMode::Stretch);
        assert!(minimal.aspect_locked);
    }

    #[test]
    fn test_prune_old_backups() {
        let dir = env::temp_dir().join(format!("gmkctl-prune-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        for i in 0..55u32 {
            let p = dir.join(format!("config-320f-5055-{i:04}.json"));
            fs::write(p, "{}").unwrap();
        }
        fs::write(dir.join("unrelated.txt"), "keep").unwrap();

        prune_old_backups(&dir, 50);

        let remaining_configs: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                name.starts_with("config-").then_some(name)
            })
            .collect();
        assert_eq!(remaining_configs.len(), 50);
        assert!(!dir.join("config-320f-5055-0000.json").exists());
        assert!(!dir.join("config-320f-5055-0004.json").exists());
        assert!(dir.join("config-320f-5055-0005.json").exists());
        assert!(dir.join("unrelated.txt").exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
