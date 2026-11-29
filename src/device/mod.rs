pub mod hidraw;

use anyhow::Result;

/// Supported keyboard models sharing the 0x320F:0x5055 / 0xFF1C protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyboardModel {
    #[default]
    Gmk104,
    Gmk87,
}

impl KeyboardModel {
    /// Detect keyboard model from the USB/HID product name string.
    pub fn from_product_name(name: &str) -> Self {
        if name.to_ascii_uppercase().contains("GMK87") {
            Self::Gmk87
        } else {
            Self::Gmk104
        }
    }

    pub const fn profile(self) -> &'static DeviceProfile {
        match self {
            Self::Gmk104 => &GMK104_WIRED,
            Self::Gmk87 => &GMK87_WIRED,
        }
    }

    pub const fn display_name(self) -> &'static str {
        self.profile().name
    }
}

/// Hardware profile for a supported keyboard model.
#[derive(Debug, Clone, Copy)]
pub struct DeviceProfile {
    pub model: KeyboardModel,
    pub name: &'static str,
    pub vid: u16,
    pub pid: u16,
    pub interface_number: u8,
    pub width: u32,
    pub height: u32,
    pub max_total_frames: usize,
    pub rgb_max_brightness: u8,
    pub rgb_max_speed: u8,
}

pub const GMK104_WIRED: DeviceProfile = DeviceProfile {
    model: KeyboardModel::Gmk104,
    name: "ZUOYA GMK104",
    vid: 0x320F,
    pid: 0x5055,
    interface_number: 3,
    width: 240,
    height: 135,
    max_total_frames: 90,
    rgb_max_brightness: 4,
    rgb_max_speed: 4,
};

pub const GMK87_WIRED: DeviceProfile = DeviceProfile {
    model: KeyboardModel::Gmk87,
    name: "ZUOYA GMK87",
    vid: 0x320F,
    pid: 0x5055,
    interface_number: 3,
    width: 240,
    height: 135,
    max_total_frames: 90,
    rgb_max_brightness: 9,
    rgb_max_speed: 9,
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
