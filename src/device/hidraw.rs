use std::ffi::CString;
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

use super::{
    Transport, ViaTransport, GMK104_WIRED, SCREEN_REPORT_DESCRIPTOR, VIA_INTERFACE_NUMBER,
    VIA_REPORT_DESCRIPTOR,
};
use crate::protocol::packet::{REPORT_SIZE, RESPONSE_SIZE};
use crate::protocol::rgb::VIA_REPORT_SIZE;

pub const UDEV_RULES_CONTENT: &str = include_str!("../../udev/70-gmk104.rules");

/// Returns `true` if a GMK104/GMK87 screen or VIA interface is connected without rw permissions.
pub fn needs_udev_setup() -> bool {
    let Ok(devices) = discover_devices(Some(GMK104_WIRED.vid), None) else {
        return false;
    };
    devices
        .iter()
        .any(|d| (d.is_screen_interface || d.is_via_interface) && !d.readable_writable)
}

/// Installs `/etc/udev/rules.d/70-gmk104.rules` via `pkexec` (Flatpak-aware) and reloads udev.
pub fn install_udev_rules() -> Result<()> {
    let script = format!(
        "cat <<'EOF' > /etc/udev/rules.d/70-gmk104.rules\n{}\nEOF\nchmod 644 /etc/udev/rules.d/70-gmk104.rules && udevadm control --reload-rules && udevadm trigger --subsystem-match=hidraw && udevadm settle",
        UDEV_RULES_CONTENT.trim_end()
    );

    let in_flatpak = Path::new("/.flatpak-info").exists();
    let mut cmd = if in_flatpak {
        let mut c = Command::new("flatpak-spawn");
        c.arg("--host").arg("pkexec");
        c
    } else {
        Command::new("pkexec")
    };

    let output = cmd
        .arg("sh")
        .arg("-c")
        .arg(&script)
        .output()
        .context("failed to launch pkexec for one-time udev setup")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "udev setup canceled or failed (exit {}): {}",
            output.status,
            stderr.trim()
        );
    }

    Ok(())
}

#[derive(Debug, Clone)]
pub struct DiscoveredDevice {
    pub dev_path: PathBuf,
    pub sysfs_path: PathBuf,
    pub vid: u16,
    pub pid: u16,
    pub product_name: String,
    pub interface_number: Option<u8>,
    pub is_screen_interface: bool,
    pub is_via_interface: bool,
    pub readable_writable: bool,
}

fn parse_hid_id(line: &str) -> Option<(u16, u16)> {
    // Format: 0003:0000320F:00005055
    let mut parts = line.split(':');
    let _bus = parts.next()?;
    let vid_hex = parts.next()?;
    let pid_hex = parts.next()?;
    let vid = u16::from_str_radix(vid_hex, 16).ok()?;
    let pid = u16::from_str_radix(pid_hex, 16).ok()?;
    Some((vid, pid))
}

fn find_interface_number(sysfs_device: &Path) -> Option<u8> {
    let canonical = fs::canonicalize(sysfs_device).ok()?;
    let mut current = Some(canonical.as_path());
    for _ in 0..5 {
        let dir = current?;
        let candidate = dir.join("bInterfaceNumber");
        if candidate.exists() {
            let text = fs::read_to_string(candidate).ok()?;
            return u8::from_str_radix(text.trim(), 16).ok();
        }
        current = dir.parent();
    }
    None
}

fn check_rw_access(path: &Path) -> bool {
    let Ok(c_path) = CString::new(path.as_os_str().to_string_lossy().as_bytes()) else {
        return false;
    };
    // SAFETY: c_path is a valid NUL-terminated string.
    unsafe { libc::access(c_path.as_ptr(), libc::R_OK | libc::W_OK) == 0 }
}

/// Scans `/sys/class/hidraw` for matching HID devices without needing libudev.
pub fn discover_devices(
    vid_filter: Option<u16>,
    pid_filter: Option<u16>,
) -> Result<Vec<DiscoveredDevice>> {
    let sys_root = Path::new("/sys/class/hidraw");
    if !sys_root.exists() {
        bail!("/sys/class/hidraw not found (non-Linux OS?)");
    }

    let mut entries: Vec<_> = fs::read_dir(sys_root)
        .context("failed to read /sys/class/hidraw")?
        .filter_map(|e| e.ok())
        .collect();
    entries.sort_by_key(|e| e.file_name());

    let mut found = Vec::new();
    for entry in entries {
        let name = entry.file_name();
        let dev_dir = entry.path().join("device");
        let uevent_path = dev_dir.join("uevent");
        let Ok(uevent) = fs::read_to_string(&uevent_path) else {
            continue;
        };

        let mut hid_id = None;
        let mut hid_name = String::new();
        for line in uevent.lines() {
            if let Some(val) = line.strip_prefix("HID_ID=") {
                hid_id = parse_hid_id(val.trim());
            } else if let Some(val) = line.strip_prefix("HID_NAME=") {
                hid_name = val.trim().to_string();
            }
        }

        let Some((vid, pid)) = hid_id else {
            continue;
        };
        if let Some(v) = vid_filter {
            if vid != v {
                continue;
            }
        }
        if let Some(p) = pid_filter {
            if pid != p {
                continue;
            }
        }

        let interface_number = find_interface_number(&dev_dir);
        let descriptor = fs::read(dev_dir.join("report_descriptor")).unwrap_or_default();
        let is_screen_interface = descriptor.as_slice() == SCREEN_REPORT_DESCRIPTOR
            && interface_number == Some(GMK104_WIRED.interface_number);
        let is_via_interface = descriptor.as_slice() == VIA_REPORT_DESCRIPTOR
            && interface_number == Some(VIA_INTERFACE_NUMBER);

        let dev_path = PathBuf::from("/dev").join(&name);
        let readable_writable = check_rw_access(&dev_path);
        let sysfs_path = fs::canonicalize(&dev_dir).unwrap_or(dev_dir);

        found.push(DiscoveredDevice {
            dev_path,
            sysfs_path,
            vid,
            pid,
            product_name: hid_name,
            interface_number,
            is_screen_interface,
            is_via_interface,
            readable_writable,
        });
    }

    Ok(found)
}

/// Finds the unique GMK104/GMK87 screen HID interface or returns an actionable error.
pub fn find_screen_device(
    vid_filter: Option<u16>,
    pid_filter: Option<u16>,
    explicit_path: Option<&Path>,
) -> Result<DiscoveredDevice> {
    let devices = discover_devices(vid_filter, pid_filter)?;

    if let Some(path) = explicit_path {
        let target = devices
            .into_iter()
            .find(|d| d.dev_path == path)
            .with_context(|| format!("device {} not found in /sys/class/hidraw", path.display()))?;
        if !target.is_screen_interface {
            bail!(
                "{} does not match the GMK104 screen report descriptor (0xFF1C/0x92, interface 3)",
                path.display()
            );
        }
        return Ok(target);
    }

    let matches: Vec<_> = devices.into_iter().filter(|d| d.is_screen_interface).collect();
    match matches.len() {
        0 => bail!(
            "No GMK104 screen interface found (expected VID:PID {:04x}:{:04x}, interface 3). \
             Ensure the keyboard is connected over wired USB and run `gmkctl list`.",
            vid_filter.unwrap_or(GMK104_WIRED.vid),
            pid_filter.unwrap_or(GMK104_WIRED.pid)
        ),
        1 => Ok(matches.into_iter().next().unwrap()),
        n => bail!(
            "Found {n} matching screen interfaces; specify one explicitly with `--device /dev/hidrawX`"
        ),
    }
}

/// Finds the unique GMK104/GMK87 VIA HID interface (0xFF60/0x61, interface 1).
pub fn find_via_device(
    vid_filter: Option<u16>,
    pid_filter: Option<u16>,
    explicit_path: Option<&Path>,
) -> Result<DiscoveredDevice> {
    let devices = discover_devices(vid_filter, pid_filter)?;

    if let Some(path) = explicit_path {
        let target = devices
            .into_iter()
            .find(|d| d.dev_path == path)
            .with_context(|| format!("device {} not found in /sys/class/hidraw", path.display()))?;
        if !target.is_via_interface {
            bail!(
                "{} does not match the VIA report descriptor (0xFF60/0x61, interface 1)",
                path.display()
            );
        }
        return Ok(target);
    }

    let mut matches: Vec<_> = devices.into_iter().filter(|d| d.is_via_interface).collect();
    if matches.len() > 1 && pid_filter.is_none() {
        let wired: Vec<_> = matches
            .iter()
            .filter(|d| d.vid == GMK104_WIRED.vid && d.pid == GMK104_WIRED.pid)
            .cloned()
            .collect();
        if wired.len() == 1 {
            matches = wired;
        }
    }

    match matches.len() {
        0 => bail!(
            "No VIA/RGB interface found (expected VID:PID {:04x}:{:04x}, interface 1). \
             Ensure the keyboard is connected and run `gmkctl list`.",
            vid_filter.unwrap_or(GMK104_WIRED.vid),
            pid_filter.unwrap_or(GMK104_WIRED.pid)
        ),
        1 => Ok(matches.into_iter().next().unwrap()),
        n => bail!(
            "Found {n} matching VIA/RGB interfaces; specify one explicitly with `--device /dev/hidrawX` or `--pid`"
        ),
    }
}

fn open_verified_hidraw(device: &DiscoveredDevice, expected_descriptor: &[u8]) -> Result<File> {
    let descriptor = fs::read(device.sysfs_path.join("report_descriptor"))
        .context("failed to re-read report_descriptor before open")?;
    if descriptor.as_slice() != expected_descriptor {
        bail!(
            "device {} report_descriptor changed; refusing to open",
            device.dev_path.display()
        );
    }

    let c_path = CString::new(device.dev_path.as_os_str().to_string_lossy().as_bytes())
        .context("invalid device path")?;

    // SAFETY: c_path is NUL-terminated.
    let fd = unsafe {
        libc::open(
            c_path.as_ptr(),
            libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::PermissionDenied {
            bail!(
                "Permission denied opening {} ({}).\n\
                 Install the udev rule to access the keyboard without root:\n\
                 \n  sudo cp udev/70-gmk104.rules /etc/udev/rules.d/\n\
                 \n  sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=hidraw",
                device.dev_path.display(),
                err
            );
        }
        return Err(err).with_context(|| format!("failed to open {}", device.dev_path.display()));
    }

    // SAFETY: fd is a valid owned file descriptor.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    Ok(File::from(owned))
}

fn poll_hidraw(file: &File, events: i16, timeout_ms: i32) -> Result<()> {
    let mut pfd = libc::pollfd {
        fd: file.as_raw_fd(),
        events,
        revents: 0,
    };
    loop {
        // SAFETY: pfd points to a valid pollfd struct for 1 fd.
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err).context("poll() failed on hidraw device");
        }
        if rc == 0 {
            bail!("HID I/O timeout after {}ms", timeout_ms);
        }
        if (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
            bail!("HID device disconnected or error (revents=0x{:x})", pfd.revents);
        }
        return Ok(());
    }
}

pub struct HidrawTransport {
    file: File,
    pub device: DiscoveredDevice,
}

impl HidrawTransport {
    pub fn open(device: DiscoveredDevice) -> Result<Self> {
        let file = open_verified_hidraw(&device, SCREEN_REPORT_DESCRIPTOR)?;
        Ok(Self { file, device })
    }
}

impl Transport for HidrawTransport {
    fn write_report(&mut self, report: &[u8; REPORT_SIZE]) -> Result<()> {
        poll_hidraw(&self.file, libc::POLLOUT, 3000)?;
        let fd = self.file.as_raw_fd();
        loop {
            // SAFETY: report is a valid 64-byte buffer.
            let written = unsafe { libc::write(fd, report.as_ptr().cast(), report.len()) };
            if written < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err).context("hidraw write() failed");
            }
            if written as usize != report.len() {
                bail!("short hidraw write: wrote {written} of {} bytes", report.len());
            }
            return Ok(());
        }
    }

    fn read_response(&mut self, timeout_ms: i32) -> Result<Vec<u8>> {
        poll_hidraw(&self.file, libc::POLLIN, timeout_ms)?;
        let fd = self.file.as_raw_fd();
        let mut buf = [0u8; REPORT_SIZE];
        loop {
            // SAFETY: buf is a valid 64-byte mutable buffer.
            let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err).context("hidraw read() failed");
            }
            let n = n as usize;
            if n < RESPONSE_SIZE {
                bail!("short hidraw read: got {n} bytes (expected at least {RESPONSE_SIZE})");
            }
            return Ok(buf[..n].to_vec());
        }
    }
}

pub struct HidrawViaTransport {
    file: File,
    pub device: DiscoveredDevice,
}

impl HidrawViaTransport {
    pub fn open(device: DiscoveredDevice) -> Result<Self> {
        let file = open_verified_hidraw(&device, VIA_REPORT_DESCRIPTOR)?;
        Ok(Self { file, device })
    }
}

impl ViaTransport for HidrawViaTransport {
    fn write_via(&mut self, report: &[u8; VIA_REPORT_SIZE]) -> Result<()> {
        poll_hidraw(&self.file, libc::POLLOUT, 1000)?;
        let mut out = [0u8; VIA_REPORT_SIZE + 1];
        out[0] = 0x00; // hidraw unnumbered report ID
        out[1..].copy_from_slice(report);

        let fd = self.file.as_raw_fd();
        loop {
            // SAFETY: out is a valid 33-byte buffer.
            let written = unsafe { libc::write(fd, out.as_ptr().cast(), out.len()) };
            if written < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err).context("hidraw VIA write() failed");
            }
            if written as usize != out.len() {
                bail!("short hidraw VIA write: wrote {written} of {} bytes", out.len());
            }
            return Ok(());
        }
    }

    fn read_via(&mut self, timeout_ms: i32) -> Result<[u8; VIA_REPORT_SIZE]> {
        poll_hidraw(&self.file, libc::POLLIN, timeout_ms)?;
        let fd = self.file.as_raw_fd();
        let mut buf = [0u8; VIA_REPORT_SIZE];
        loop {
            // SAFETY: buf is a valid 32-byte mutable buffer.
            let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err).context("hidraw VIA read() failed");
            }
            let n = n as usize;
            if n < VIA_REPORT_SIZE {
                bail!("short hidraw VIA read: got {n} bytes (expected {VIA_REPORT_SIZE})");
            }
            return Ok(buf);
        }
    }
}
