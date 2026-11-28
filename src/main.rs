use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use chrono::{Local, NaiveDateTime, TimeZone};
use clap::{Parser, Subcommand, ValueEnum};
use indicatif::{ProgressBar, ProgressStyle};

use gmkctl::device::hidraw::{
    discover_devices, find_screen_device, find_via_device, install_udev_rules, HidrawTransport,
    HidrawViaTransport,
};
use gmkctl::device::GMK104_WIRED;
use gmkctl::media::image::{blank_frame, default_dimensions, load_media, FitMode};
use gmkctl::protocol::config::{DisplaySlot, KeyboardTime};
use gmkctl::protocol::packet::FRAME_BLOCK_SIZE;
use gmkctl::protocol::rgb::{
    effect_name, get_rgb_state, parse_effect, parse_hex_rgb, qmk_hs_to_rgb, rgb_to_qmk_hs,
    save_rgb, set_rgb_state, RgbPatch, RgbState, RGB_EFFECTS,
};
use gmkctl::protocol::transfer::{read_config, upload_frames, write_config, TransferOptions};
use gmkctl::storage::slots::{backup_config, load_slot, save_slot};

#[derive(Parser)]
#[command(
    name = "gmkctl",
    version,
    about = "CLI utility for ZUOYA GMK104 keyboard LCD screen (GIF/image upload, slot switch, clock sync)"
)]
struct Cli {
    /// USB Vendor ID in hex (e.g. 320f or 0x320f)
    #[arg(long, global = true, value_parser = parse_hex_u16)]
    vid: Option<u16>,

    /// USB Product ID in hex (e.g. 5055 or 0x5055)
    #[arg(long, global = true, value_parser = parse_hex_u16)]
    pid: Option<u16>,

    /// Explicit hidraw device path (e.g. /dev/hidraw16)
    #[arg(long, global = true)]
    device: Option<PathBuf>,

    /// Verbose output
    #[arg(short, long, global = true)]
    verbose: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// List detected ZUOYA / Telink HID interfaces
    List,
    /// Read and display current keyboard screen configuration
    Info,
    /// Synchronize the keyboard clock (read-modify-write)
    SyncTime {
        /// Custom date/time (YYYY-MM-DD HH:MM:SS) instead of local system clock
        #[arg(long)]
        datetime: Option<String>,
        /// Print encoded BCD bytes without writing to the keyboard
        #[arg(long)]
        dry_run: bool,
    },
    /// Switch the active display mode (time, 1, or 2)
    Show {
        /// Target display mode
        #[arg(value_enum)]
        target: ShowTarget,
        /// Show what would change without writing to the keyboard
        #[arg(long)]
        dry_run: bool,
    },
    /// Change the global animation frame delay (ms) without re-uploading images
    SetDelay {
        /// Frame interval in milliseconds (minimum 60ms)
        delay_ms: u16,
        /// Show what would change without writing to the keyboard
        #[arg(long)]
        dry_run: bool,
    },
    /// Upload a PNG/JPG/GIF to slot 1 or slot 2 (preserves the other slot via local cache)
    Upload {
        /// Path to image or GIF file
        file: PathBuf,
        /// Target slot (1 or 2)
        #[arg(long, value_parser = parse_slot_num)]
        slot: u8,
        /// Global animation frame interval in ms (overrides GIF delay, minimum 60ms)
        #[arg(long)]
        delay: Option<u16>,
        /// Image scaling mode to 240x135
        #[arg(long, value_enum, default_value_t = FitMode::Contain)]
        fit: FitMode,
        /// Cap frame count by uniform subsampling
        #[arg(long)]
        max_frames: Option<usize>,
        /// Switch active display to the uploaded slot immediately
        #[arg(long)]
        show: bool,
        /// Encode and show summary without writing to the keyboard
        #[arg(long)]
        dry_run: bool,
    },
    /// Upload both slot 1 and slot 2 in a single transfer
    UploadBoth {
        /// Image/GIF for slot 1
        slot1: PathBuf,
        /// Image/GIF for slot 2
        slot2: PathBuf,
        /// Global animation frame interval in ms (minimum 60ms)
        #[arg(long)]
        delay: Option<u16>,
        /// Image scaling mode to 240x135
        #[arg(long, value_enum, default_value_t = FitMode::Contain)]
        fit: FitMode,
        /// Cap total frame count per slot by uniform subsampling
        #[arg(long)]
        max_frames: Option<usize>,
        /// Switch active display after upload
        #[arg(long, value_enum)]
        show: Option<ShowTarget>,
        /// Encode and show summary without writing to the keyboard
        #[arg(long)]
        dry_run: bool,
    },
    /// Control per-keyboard RGB Matrix lighting via VIA (0xFF60/0x61)
    Rgb {
        #[command(subcommand)]
        action: RgbAction,
    },
    /// Install the udev rule via pkexec so root is not required
    SetupUdev,
}

#[derive(Subcommand)]
enum RgbAction {
    /// Read and display current RGB brightness, effect, speed, and color
    #[command(visible_aliases = ["info", "get"])]
    Status,
    /// List available RGB effect IDs and names
    Effects,
    /// Set RGB brightness, effect, speed, and/or color
    Set {
        /// Brightness (device clamps to 0..=4 on stock GMK104 firmware)
        #[arg(short, long)]
        brightness: Option<u8>,
        /// Effect ID (0..=18) or name (e.g. wave, breathe, light)
        #[arg(short, long)]
        effect: Option<String>,
        /// Effect speed (0..=4)
        #[arg(short, long)]
        speed: Option<u8>,
        /// Color as #RRGGBB (converted to QMK hue/saturation)
        #[arg(short, long)]
        color: Option<String>,
        /// QMK hue (0..=255)
        #[arg(long)]
        hue: Option<u8>,
        /// QMK saturation (0..=255)
        #[arg(long)]
        sat: Option<u8>,
        /// Persist lighting settings to keyboard flash (survives unplug)
        #[arg(long)]
        save: bool,
        /// Show what would be sent without writing to the keyboard
        #[arg(long)]
        dry_run: bool,
    },
    /// Turn RGB lighting off (effect = 0)
    Off {
        /// Persist off state to keyboard flash
        #[arg(long)]
        save: bool,
    },
    /// Persist current RGB settings to keyboard flash
    Save,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ShowTarget {
    Time,
    #[value(name = "1")]
    Slot1,
    #[value(name = "2")]
    Slot2,
}

impl From<ShowTarget> for DisplaySlot {
    fn from(value: ShowTarget) -> Self {
        match value {
            ShowTarget::Time => DisplaySlot::Time,
            ShowTarget::Slot1 => DisplaySlot::Slot1,
            ShowTarget::Slot2 => DisplaySlot::Slot2,
        }
    }
}

fn parse_hex_u16(s: &str) -> Result<u16, String> {
    let trimmed = s.trim().trim_start_matches("0x").trim_start_matches("0X");
    u16::from_str_radix(trimmed, 16).map_err(|e| format!("invalid hex u16 '{s}': {e}"))
}

fn parse_slot_num(s: &str) -> Result<u8, String> {
    match s.trim() {
        "1" => Ok(1),
        "2" => Ok(2),
        _ => Err(format!("invalid slot '{s}': expected 1 or 2")),
    }
}

fn parse_target_time(datetime: Option<&str>) -> Result<KeyboardTime> {
    match datetime {
        None => Ok(KeyboardTime::from_local(&Local::now())),
        Some(raw) => {
            let normalized = raw.trim().replace('T', " ");
            let naive = NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%d %H:%M:%S")
                .with_context(|| format!("invalid datetime '{raw}', expected 'YYYY-MM-DD HH:MM:SS'"))?;
            let dt = Local
                .from_local_datetime(&naive)
                .single()
                .context("ambiguous or invalid local datetime")?;
            Ok(KeyboardTime::from_local(&dt))
        }
    }
}

fn open_screen(cli: &Cli) -> Result<HidrawTransport> {
    let dev = find_screen_device(cli.vid, cli.pid, cli.device.as_deref())?;
    HidrawTransport::open(dev)
}

fn open_via(cli: &Cli) -> Result<HidrawViaTransport> {
    let dev = find_via_device(cli.vid, cli.pid, cli.device.as_deref())?;
    HidrawViaTransport::open(dev)
}

fn cmd_list(cli: &Cli) -> Result<()> {
    let vid = cli.vid.or(Some(GMK104_WIRED.vid));
    let devices = discover_devices(vid, cli.pid)?;
    if devices.is_empty() {
        println!(
            "No HID devices found for VID {:04x}.",
            vid.unwrap_or(GMK104_WIRED.vid)
        );
        return Ok(());
    }

    for dev in devices {
        let iface = dev
            .interface_number
            .map(|i| format!("if{i:02}"))
            .unwrap_or_else(|| "if??".to_string());
        let role = if dev.is_screen_interface {
            "SCREEN (0xFF1C/0x92)"
        } else if dev.is_via_interface {
            "VIA/RGB (0xFF60/0x61)"
        } else {
            "other"
        };
        let perms = if dev.readable_writable { "rw" } else { "NO-PERM" };
        println!(
            "{}  {:04x}:{:04x}  {}  [{}]  [{}]  {}",
            dev.dev_path.display(),
            dev.vid,
            dev.pid,
            iface,
            role,
            perms,
            dev.product_name
        );
    }
    Ok(())
}

fn cmd_info(cli: &Cli) -> Result<()> {
    let mut transport = open_screen(cli)?;
    let cfg = read_config(&mut transport, TransferOptions::default())?;
    println!(
        "Device: {} ({:04x}:{:04x})",
        transport.device.dev_path.display(),
        transport.device.vid,
        transport.device.pid
    );
    match cfg.show_image() {
        Ok(slot) => println!("Active display: {slot}"),
        Err(_) => println!("Active display: unknown ({})", cfg.show_image_raw()),
    }
    println!("Slot 1 frames:  {}", cfg.image1_frames());
    println!("Slot 2 frames:  {}", cfg.image2_frames());
    println!("Frame delay:    {} ms", cfg.frame_duration_ms());
    match cfg.time() {
        Ok(t) => println!("Keyboard clock: {t}"),
        Err(e) => println!("Keyboard clock: <invalid BCD: {e}>"),
    }
    if cli.verbose {
        println!("Raw config hex: {}", cfg.to_hex());
    }
    Ok(())
}

fn cmd_sync_time(cli: &Cli, datetime: Option<&str>, dry_run: bool) -> Result<()> {
    let target = parse_target_time(datetime)?;
    if dry_run {
        println!("Dry-run: would sync keyboard clock to {target}");
        let mut dummy = gmkctl::protocol::config::ScreenConfig::from_bytes(&{
            let mut b = [0u8; 48];
            b[0] = 1;
            b
        })?;
        dummy.set_time(&target)?;
        let bytes = dummy.as_bytes();
        println!(
            "BCD bytes [35..42]: {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x}",
            bytes[35], bytes[36], bytes[37], bytes[38], bytes[39], bytes[40], bytes[41]
        );
        return Ok(());
    }

    let mut transport = open_screen(cli)?;
    let opts = TransferOptions::default();
    let mut cfg = read_config(&mut transport, opts)?;
    let backup = backup_config(transport.device.vid, transport.device.pid, &cfg)?;
    if cli.verbose {
        println!("Backup saved: {}", backup.display());
    }
    cfg.set_time(&target)?;
    write_config(&mut transport, &cfg, opts)?;
    println!("Keyboard clock synchronized to {target}");
    Ok(())
}

fn cmd_show(cli: &Cli, target: ShowTarget, dry_run: bool) -> Result<()> {
    let slot: DisplaySlot = target.into();
    if dry_run {
        println!("Dry-run: would switch active display to {slot}");
        return Ok(());
    }

    let mut transport = open_screen(cli)?;
    let opts = TransferOptions::default();
    let mut cfg = read_config(&mut transport, opts)?;
    let backup = backup_config(transport.device.vid, transport.device.pid, &cfg)?;
    if cli.verbose {
        println!("Backup saved: {}", backup.display());
    }
    cfg.set_show_image(slot);
    write_config(&mut transport, &cfg, opts)?;
    println!("Active display switched to {slot}");
    Ok(())
}

fn cmd_set_delay(cli: &Cli, delay_ms: u16, dry_run: bool) -> Result<()> {
    if delay_ms < 60 {
        bail!("animation delay must be at least 60 ms (got {delay_ms} ms)");
    }
    if dry_run {
        println!("Dry-run: would set global frame delay to {delay_ms} ms");
        return Ok(());
    }

    let mut transport = open_screen(cli)?;
    let opts = TransferOptions::default();
    let mut cfg = read_config(&mut transport, opts)?;
    let backup = backup_config(transport.device.vid, transport.device.pid, &cfg)?;
    if cli.verbose {
        println!("Backup saved: {}", backup.display());
    }
    cfg.set_frame_duration_ms(delay_ms);
    write_config(&mut transport, &cfg, opts)?;
    println!("Global frame delay set to {delay_ms} ms");
    Ok(())
}

fn make_progress_bar(total: usize) -> ProgressBar {
    let pb = ProgressBar::new(total as u64);
    pb.set_style(
        ProgressStyle::default_bar()
            .template("{spinner:.green} [{elapsed_precise}] [{wide_bar:.cyan/blue}] {pos}/{len} ({percent}%)")
            .unwrap()
            .progress_chars("=>-"),
    );
    pb
}

fn cmd_upload(
    cli: &Cli,
    file: &PathBuf,
    slot: u8,
    delay: Option<u16>,
    fit: FitMode,
    max_frames: Option<usize>,
    show: bool,
    dry_run: bool,
) -> Result<()> {
    let (w, h) = default_dimensions();
    let anim = load_media(file, w, h, fit, max_frames)?;
    let frame_delay = delay.unwrap_or(anim.delay_ms).max(60);

    println!(
        "Encoded {}: {} frame(s) ({}x{}), {} ms/frame, {} bytes",
        file.display(),
        anim.frame_count,
        w,
        h,
        frame_delay,
        anim.data.len()
    );

    let vid = cli.vid.unwrap_or(GMK104_WIRED.vid);
    let pid = cli.pid.unwrap_or(GMK104_WIRED.pid);

    let (slot1_bytes, slot2_bytes) = if slot == 1 {
        let s2 = load_slot(vid, pid, 2)?.unwrap_or_else(|| {
            println!("Note: slot 2 not cached yet; using 1 blank frame for slot 2.");
            blank_frame()
        });
        (anim.data.clone(), s2)
    } else {
        let s1 = load_slot(vid, pid, 1)?.unwrap_or_else(|| {
            println!("Note: slot 1 not cached yet; using 1 blank frame for slot 1.");
            blank_frame()
        });
        (s1, anim.data.clone())
    };

    let s1_frames = slot1_bytes.len() / FRAME_BLOCK_SIZE;
    let s2_frames = slot2_bytes.len() / FRAME_BLOCK_SIZE;
    if s1_frames + s2_frames > GMK104_WIRED.max_total_frames {
        bail!(
            "total frames ({} + {} = {}) exceeds recommended limit ({}); use --max-frames",
            s1_frames,
            s2_frames,
            s1_frames + s2_frames,
            GMK104_WIRED.max_total_frames
        );
    }

    if dry_run {
        println!(
            "Dry-run: would upload slot1={s1_frames} frame(s), slot2={s2_frames} frame(s), delay={frame_delay}ms, show={show}"
        );
        return Ok(());
    }

    let mut transport = open_screen(cli)?;
    let opts = TransferOptions::default();
    let mut cfg = read_config(&mut transport, opts)?;
    let backup = backup_config(transport.device.vid, transport.device.pid, &cfg)?;
    if cli.verbose {
        println!("Backup saved: {}", backup.display());
    }

    cfg.set_image1_frames(s1_frames as u8);
    cfg.set_image2_frames(s2_frames as u8);
    cfg.set_frame_duration_ms(frame_delay);
    if show {
        cfg.set_show_image(if slot == 1 {
            DisplaySlot::Slot1
        } else {
            DisplaySlot::Slot2
        });
    }

    let pb = make_progress_bar((slot1_bytes.len() + slot2_bytes.len()).div_ceil(56));
    upload_frames(&mut transport, &cfg, &slot1_bytes, &slot2_bytes, opts, |cur, _| {
        pb.set_position(cur as u64);
    })?;
    pb.finish_with_message("Upload complete");

    save_slot(transport.device.vid, transport.device.pid, slot, &anim.data)?;
    println!("Uploaded to slot {slot} and updated local slot cache.");
    Ok(())
}

fn cmd_upload_both(
    cli: &Cli,
    slot1_path: &PathBuf,
    slot2_path: &PathBuf,
    delay: Option<u16>,
    fit: FitMode,
    max_frames: Option<usize>,
    show: Option<ShowTarget>,
    dry_run: bool,
) -> Result<()> {
    let (w, h) = default_dimensions();
    let anim1 = load_media(slot1_path, w, h, fit, max_frames)?;
    let anim2 = load_media(slot2_path, w, h, fit, max_frames)?;
    let frame_delay = delay.unwrap_or(anim1.delay_ms).max(60);

    println!(
        "Slot 1 ({}): {} frame(s)\nSlot 2 ({}): {} frame(s)\nDelay: {} ms/frame",
        slot1_path.display(),
        anim1.frame_count,
        slot2_path.display(),
        anim2.frame_count,
        frame_delay
    );

    if anim1.frame_count + anim2.frame_count > GMK104_WIRED.max_total_frames {
        bail!(
            "total frames ({}) exceeds recommended limit ({}); use --max-frames",
            anim1.frame_count + anim2.frame_count,
            GMK104_WIRED.max_total_frames
        );
    }

    if dry_run {
        println!("Dry-run: would upload both slots.");
        return Ok(());
    }

    let mut transport = open_screen(cli)?;
    let opts = TransferOptions::default();
    let mut cfg = read_config(&mut transport, opts)?;
    let backup = backup_config(transport.device.vid, transport.device.pid, &cfg)?;
    if cli.verbose {
        println!("Backup saved: {}", backup.display());
    }

    cfg.set_image1_frames(anim1.frame_count as u8);
    cfg.set_image2_frames(anim2.frame_count as u8);
    cfg.set_frame_duration_ms(frame_delay);
    if let Some(target) = show {
        cfg.set_show_image(target.into());
    }

    let pb = make_progress_bar((anim1.data.len() + anim2.data.len()).div_ceil(56));
    upload_frames(&mut transport, &cfg, &anim1.data, &anim2.data, opts, |cur, _| {
        pb.set_position(cur as u64);
    })?;
    pb.finish_with_message("Upload complete");

    save_slot(transport.device.vid, transport.device.pid, 1, &anim1.data)?;
    save_slot(transport.device.vid, transport.device.pid, 2, &anim2.data)?;
    println!("Uploaded both slots and updated local slot cache.");
    Ok(())
}

fn print_rgb_state(state: &RgbState) {
    let (r, g, b) = qmk_hs_to_rgb(state.hue, state.sat);
    println!(
        "Effect:     {} ({})",
        state.effect,
        effect_name(state.effect)
    );
    println!("Brightness: {}", state.brightness);
    println!("Speed:      {}", state.speed);
    println!(
        "Color:      hue={} sat={} (~#{:02x}{:02x}{:02x})",
        state.hue, state.sat, r, g, b
    );
}

fn cmd_rgb(cli: &Cli, action: &RgbAction) -> Result<()> {
    const VIA_TIMEOUT_MS: i32 = 800;

    match action {
        RgbAction::Effects => {
            for (id, name) in RGB_EFFECTS {
                println!("{id:>2}  {name}");
            }
            Ok(())
        }
        RgbAction::Status => {
            let mut transport = open_via(cli)?;
            let state = get_rgb_state(&mut transport, VIA_TIMEOUT_MS)?;
            println!(
                "Device:     {} ({:04x}:{:04x})",
                transport.device.dev_path.display(),
                transport.device.vid,
                transport.device.pid
            );
            print_rgb_state(&state);
            Ok(())
        }
        RgbAction::Set {
            brightness,
            effect,
            speed,
            color,
            hue,
            sat,
            save,
            dry_run,
        } => {
            let parsed_effect = effect.as_deref().map(parse_effect).transpose()?;
            let (parsed_hue, parsed_sat) = match color {
                Some(hex) => {
                    if hue.is_some() || sat.is_some() {
                        bail!("cannot combine --color with --hue or --sat");
                    }
                    let (r, g, b) = parse_hex_rgb(hex)?;
                    let (h, s) = rgb_to_qmk_hs(r, g, b);
                    (Some(h), Some(s))
                }
                None => (*hue, *sat),
            };

            let patch = RgbPatch {
                brightness: *brightness,
                effect: parsed_effect,
                speed: *speed,
                hue: parsed_hue,
                sat: parsed_sat,
            };
            if patch.is_empty() {
                bail!("specify at least one option (--brightness, --effect, --speed, --color, --hue, --sat)");
            }

            if *dry_run {
                println!(
                    "Dry-run: would set brightness={:?}, effect={:?}, speed={:?}, hue={:?}, sat={:?}, save={save}",
                    patch.brightness, patch.effect, patch.speed, patch.hue, patch.sat
                );
                return Ok(());
            }

            let mut transport = open_via(cli)?;
            set_rgb_state(&mut transport, &patch, VIA_TIMEOUT_MS)?;
            if *save {
                save_rgb(&mut transport, VIA_TIMEOUT_MS)?;
            }
            let state = get_rgb_state(&mut transport, VIA_TIMEOUT_MS)?;
            print_rgb_state(&state);
            if *save {
                println!("Saved to flash.");
            }
            Ok(())
        }
        RgbAction::Off { save } => {
            let mut transport = open_via(cli)?;
            let patch = RgbPatch {
                effect: Some(0),
                ..Default::default()
            };
            set_rgb_state(&mut transport, &patch, VIA_TIMEOUT_MS)?;
            if *save {
                save_rgb(&mut transport, VIA_TIMEOUT_MS)?;
                println!("RGB turned off and saved to flash.");
            } else {
                println!("RGB turned off.");
            }
            Ok(())
        }
        RgbAction::Save => {
            let mut transport = open_via(cli)?;
            save_rgb(&mut transport, VIA_TIMEOUT_MS)?;
            println!("RGB settings saved to flash.");
            Ok(())
        }
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match &cli.command {
        Commands::List => cmd_list(&cli),
        Commands::Info => cmd_info(&cli),
        Commands::SyncTime { datetime, dry_run } => {
            cmd_sync_time(&cli, datetime.as_deref(), *dry_run)
        }
        Commands::Show { target, dry_run } => cmd_show(&cli, *target, *dry_run),
        Commands::SetDelay { delay_ms, dry_run } => cmd_set_delay(&cli, *delay_ms, *dry_run),
        Commands::Upload {
            file,
            slot,
            delay,
            fit,
            max_frames,
            show,
            dry_run,
        } => cmd_upload(&cli, file, *slot, *delay, *fit, *max_frames, *show, *dry_run),
        Commands::UploadBoth {
            slot1,
            slot2,
            delay,
            fit,
            max_frames,
            show,
            dry_run,
        } => cmd_upload_both(
            &cli,
            slot1,
            slot2,
            *delay,
            *fit,
            *max_frames,
            *show,
            *dry_run,
        ),
        Commands::Rgb { action } => cmd_rgb(&cli, action),
        Commands::SetupUdev => {
            install_udev_rules()?;
            println!("Installed /etc/udev/rules.d/70-gmk104.rules and reloaded udev.");
            Ok(())
        }
    }
}
