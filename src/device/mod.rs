pub mod hidraw;

use anyhow::Result;

/// Hardware profile for a supported keyboard model.
#[derive(Debug, Clone, Copy)]
pub struct DeviceProfile {
    pub name: &'static str,
    pub vid: u16,
    pub pid: u16,
    pub interface_number: u8,
    pub width: u32,
    pub height: u32,
    pub max_total_frames: usize,
}

pub const GMK104_WIRED: DeviceProfile = DeviceProfile {
    name: "ZUOYA GMK104",
    vid: 0x320F,
    pid: 0x5055,
    interface_number: 3,
    width: 240,
    height: 135,
    max_total_frames: 120,
};

pub const VIA_INTERFACE_NUMBER: u8 = 1;

/// Exact 36-byte HID report descriptor for the GMK104/GMK87 screen interface (0xFF1C / 0x92, Report ID 0x04).
pub const SCREEN_REPORT_DESCRIPTOR: &[u8] = &[
    0x06, 0x1C, 0xFF, 0x09, 0x92, 0xA1, 0x01, 0x85, 0x04, 0x19, 0x00, 0x2A,
    0xFF, 0x00, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x3F, 0x91,
    0x00, 0x19, 0x00, 0x2A, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x07, 0x81, 0x00,
    0xC0,
];

/// Exact 34-byte HID report descriptor for the VIA command interface (0xFF60 / 0x61, 32-byte reports).
pub const VIA_REPORT_DESCRIPTOR: &[u8] = &[
    0x06, 0x60, 0xFF, 0x09, 0x61, 0xA1, 0x01, 0x09, 0x62, 0x15, 0x00, 0x26,
    0xFF, 0x00, 0x95, 0x20, 0x75, 0x08, 0x81, 0x02, 0x09, 0x63, 0x15, 0x00,
    0x26, 0xFF, 0x00, 0x95, 0x20, 0x75, 0x08, 0x91, 0x02, 0xC0,
];

/// Low-level HID report transport abstraction (implemented by HidrawTransport and mock transports in tests).
pub trait Transport {
    fn write_report(&mut self, report: &[u8; 64]) -> Result<()>;
    fn read_response(&mut self, timeout_ms: i32) -> Result<Vec<u8>>;
}

/// Low-level 32-byte VIA HID report transport abstraction.
pub trait ViaTransport {
    fn write_via(&mut self, report: &[u8; 32]) -> Result<()>;
    fn read_via(&mut self, timeout_ms: i32) -> Result<[u8; 32]>;
}
