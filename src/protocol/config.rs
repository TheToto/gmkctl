use chrono::{DateTime, Datelike, Local, Timelike};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::packet::CONFIG_SIZE;

pub const OFFSET_UNDERGLOW_EFFECT: usize = 1;
pub const OFFSET_UNDERGLOW_BRIGHTNESS: usize = 2;
pub const OFFSET_UNDERGLOW_SPEED: usize = 3;
pub const OFFSET_UNDERGLOW_ORIENTATION: usize = 4;
pub const OFFSET_UNDERGLOW_RAINBOW: usize = 5;
pub const OFFSET_UNDERGLOW_RED: usize = 6;
pub const OFFSET_UNDERGLOW_GREEN: usize = 7;
pub const OFFSET_UNDERGLOW_BLUE: usize = 8;
pub const OFFSET_WINLOCK: usize = 21;
pub const OFFSET_LED_MODE: usize = 28;
pub const OFFSET_LED_SATURATION: usize = 29;
pub const OFFSET_LED_RAINBOW: usize = 31;
pub const OFFSET_LED_COLOR: usize = 32;
pub const OFFSET_SHOW_IMAGE: usize = 33;
pub const OFFSET_IMAGE1_FRAMES: usize = 34;
pub const OFFSET_TIME_START: usize = 35;
pub const OFFSET_FRAME_DURATION: usize = 43; // u16 LE at 43..45
pub const OFFSET_IMAGE2_FRAMES: usize = 46;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum DisplaySlot {
    Time = 0,
    Slot1 = 1,
    Slot2 = 2,
}

impl DisplaySlot {
    pub fn from_u8(v: u8) -> Result<Self, ConfigError> {
        match v {
            0 => Ok(Self::Time),
            1 => Ok(Self::Slot1),
            2 => Ok(Self::Slot2),
            other => Err(ConfigError::InvalidSlot(other)),
        }
    }
}

impl std::fmt::Display for DisplaySlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Time => write!(f, "time (0)"),
            Self::Slot1 => write!(f, "slot 1 (1)"),
            Self::Slot2 => write!(f, "slot 2 (2)"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyboardTime {
    pub second: u8,
    pub minute: u8,
    pub hour: u8,
    /// ISO weekday: 1 = Monday .. 7 = Sunday
    pub day_of_week: u8,
    pub day: u8,
    pub month: u8,
    pub year: u16,
}

impl KeyboardTime {
    pub fn from_local(dt: &DateTime<Local>) -> Self {
        Self {
            second: dt.second() as u8,
            minute: dt.minute() as u8,
            hour: dt.hour() as u8,
            day_of_week: dt.weekday().number_from_monday() as u8,
            day: dt.day() as u8,
            month: dt.month() as u8,
            year: dt.year() as u16,
        }
    }
}

impl std::fmt::Display for KeyboardTime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02} (dow={})",
            self.year, self.month, self.day, self.hour, self.minute, self.second, self.day_of_week
        )
    }
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("config must be exactly {CONFIG_SIZE} bytes, got {0}")]
    InvalidLength(usize),
    #[error("config buffer is all zeros (uninitialized or read failure)")]
    AllZeros,
    #[error("invalid display slot value: {0} (expected 0, 1, or 2)")]
    InvalidSlot(u8),
    #[error("value {0} out of BCD range (0..=99)")]
    BcdOutOfRange(u8),
    #[error("invalid BCD byte 0x{0:02x}")]
    InvalidBcdByte(u8),
    #[error("year {0} out of supported range (2000..=2099)")]
    YearOutOfRange(u16),
}

pub fn to_bcd(value: u8) -> Result<u8, ConfigError> {
    if value > 99 {
        return Err(ConfigError::BcdOutOfRange(value));
    }
    Ok(((value / 10) << 4) | (value % 10))
}

pub fn from_bcd(byte: u8) -> Result<u8, ConfigError> {
    let hi = byte >> 4;
    let lo = byte & 0x0F;
    if hi > 9 || lo > 9 {
        return Err(ConfigError::InvalidBcdByte(byte));
    }
    Ok(hi * 10 + lo)
}

/// 48-byte GMK104/GMK87 display & lighting configuration.
/// Preserves all unmapped bytes across read-modify-write operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenConfig {
    raw: [u8; CONFIG_SIZE],
}

impl ScreenConfig {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ConfigError> {
        if bytes.len() != CONFIG_SIZE {
            return Err(ConfigError::InvalidLength(bytes.len()));
        }
        if bytes.iter().all(|&b| b == 0) {
            return Err(ConfigError::AllZeros);
        }
        let mut raw = [0u8; CONFIG_SIZE];
        raw.copy_from_slice(bytes);
        Ok(Self { raw })
    }

    pub fn as_bytes(&self) -> &[u8; CONFIG_SIZE] {
        &self.raw
    }

    pub fn to_hex(&self) -> String {
        self.raw.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn underglow_effect(&self) -> u8 {
        self.raw[OFFSET_UNDERGLOW_EFFECT]
    }

    pub fn set_underglow_effect(&mut self, effect: u8) {
        self.raw[OFFSET_UNDERGLOW_EFFECT] = effect;
    }

    pub fn underglow_brightness(&self) -> u8 {
        self.raw[OFFSET_UNDERGLOW_BRIGHTNESS]
    }

    pub fn set_underglow_brightness(&mut self, brightness: u8) {
        self.raw[OFFSET_UNDERGLOW_BRIGHTNESS] = brightness.min(9);
    }

    /// Sets raw brightness byte without clamping (for debug/probing).
    pub fn set_underglow_brightness_raw(&mut self, brightness: u8) {
        self.raw[OFFSET_UNDERGLOW_BRIGHTNESS] = brightness;
    }

    pub fn underglow_speed(&self) -> u8 {
        self.raw[OFFSET_UNDERGLOW_SPEED]
    }

    pub fn set_underglow_speed(&mut self, speed: u8) {
        self.raw[OFFSET_UNDERGLOW_SPEED] = speed.min(9);
    }

    /// Sets raw speed byte without clamping (for debug/probing).
    pub fn set_underglow_speed_raw(&mut self, speed: u8) {
        self.raw[OFFSET_UNDERGLOW_SPEED] = speed;
    }

    pub fn underglow_orientation(&self) -> u8 {
        self.raw[OFFSET_UNDERGLOW_ORIENTATION]
    }

    pub fn set_underglow_orientation(&mut self, orientation: u8) {
        self.raw[OFFSET_UNDERGLOW_ORIENTATION] = if orientation != 0 { 1 } else { 0 };
    }

    pub fn underglow_rainbow(&self) -> bool {
        self.raw[OFFSET_UNDERGLOW_RAINBOW] != 0
    }

    pub fn set_underglow_rainbow(&mut self, rainbow: bool) {
        self.raw[OFFSET_UNDERGLOW_RAINBOW] = if rainbow { 1 } else { 0 };
    }

    pub fn underglow_rgb(&self) -> (u8, u8, u8) {
        (
            self.raw[OFFSET_UNDERGLOW_RED],
            self.raw[OFFSET_UNDERGLOW_GREEN],
            self.raw[OFFSET_UNDERGLOW_BLUE],
        )
    }

    pub fn set_underglow_rgb(&mut self, r: u8, g: u8, b: u8) {
        self.raw[OFFSET_UNDERGLOW_RED] = r;
        self.raw[OFFSET_UNDERGLOW_GREEN] = g;
        self.raw[OFFSET_UNDERGLOW_BLUE] = b;
    }

    pub fn winlock(&self) -> bool {
        self.raw[OFFSET_WINLOCK] != 0
    }

    pub fn set_winlock(&mut self, enabled: bool) {
        self.raw[OFFSET_WINLOCK] = if enabled { 1 } else { 0 };
    }

    pub fn show_image(&self) -> Result<DisplaySlot, ConfigError> {
        DisplaySlot::from_u8(self.raw[OFFSET_SHOW_IMAGE])
    }

    pub fn show_image_raw(&self) -> u8 {
        self.raw[OFFSET_SHOW_IMAGE]
    }

    pub fn set_show_image(&mut self, slot: DisplaySlot) {
        self.raw[OFFSET_SHOW_IMAGE] = slot as u8;
    }

    pub fn image1_frames(&self) -> u8 {
        self.raw[OFFSET_IMAGE1_FRAMES]
    }

    pub fn set_image1_frames(&mut self, count: u8) {
        self.raw[OFFSET_IMAGE1_FRAMES] = count;
    }

    pub fn image2_frames(&self) -> u8 {
        self.raw[OFFSET_IMAGE2_FRAMES]
    }

    pub fn set_image2_frames(&mut self, count: u8) {
        self.raw[OFFSET_IMAGE2_FRAMES] = count;
    }

    pub fn frame_duration_ms(&self) -> u16 {
        u16::from_le_bytes([
            self.raw[OFFSET_FRAME_DURATION],
            self.raw[OFFSET_FRAME_DURATION + 1],
        ])
    }

    pub fn set_frame_duration_ms(&mut self, ms: u16) {
        let bytes = ms.to_le_bytes();
        self.raw[OFFSET_FRAME_DURATION] = bytes[0];
        self.raw[OFFSET_FRAME_DURATION + 1] = bytes[1];
    }

    pub fn time(&self) -> Result<KeyboardTime, ConfigError> {
        Ok(KeyboardTime {
            second: from_bcd(self.raw[OFFSET_TIME_START])?,
            minute: from_bcd(self.raw[OFFSET_TIME_START + 1])?,
            hour: from_bcd(self.raw[OFFSET_TIME_START + 2])?,
            day_of_week: self.raw[OFFSET_TIME_START + 3],
            day: from_bcd(self.raw[OFFSET_TIME_START + 4])?,
            month: from_bcd(self.raw[OFFSET_TIME_START + 5])?,
            year: 2000 + from_bcd(self.raw[OFFSET_TIME_START + 6])? as u16,
        })
    }

    pub fn set_time(&mut self, t: &KeyboardTime) -> Result<(), ConfigError> {
        if !(2000..=2099).contains(&t.year) {
            return Err(ConfigError::YearOutOfRange(t.year));
        }
        self.raw[OFFSET_TIME_START] = to_bcd(t.second)?;
        self.raw[OFFSET_TIME_START + 1] = to_bcd(t.minute)?;
        self.raw[OFFSET_TIME_START + 2] = to_bcd(t.hour)?;
        self.raw[OFFSET_TIME_START + 3] = t.day_of_week;
        self.raw[OFFSET_TIME_START + 4] = to_bcd(t.day)?;
        self.raw[OFFSET_TIME_START + 5] = to_bcd(t.month)?;
        self.raw[OFFSET_TIME_START + 6] = to_bcd((t.year - 2000) as u8)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_config_bytes() -> [u8; CONFIG_SIZE] {
        let mut b = [0u8; CONFIG_SIZE];
        b[0] = 0x00;
        b[1] = 0x01; // underglow effect
        b[2] = 0x04; // brightness
        b[3] = 0x02; // speed
        b[6] = 0xFF;
        b[7] = 0xFF;
        b[8] = 0xFF;
        b[33] = 0x01; // slot 1
        b[34] = 10;   // image1Frames
        // 2026-08-31 22:35:54 (Mon=1)
        b[35] = 0x54;
        b[36] = 0x35;
        b[37] = 0x22;
        b[38] = 0x01;
        b[39] = 0x31;
        b[40] = 0x08;
        b[41] = 0x26;
        b[43] = 0x64; // 100ms
        b[44] = 0x00;
        b[46] = 5;    // image2Frames
        b
    }

    #[test]
    fn test_bcd_roundtrip() {
        for v in 0..=99 {
            let bcd = to_bcd(v).unwrap();
            assert_eq!(from_bcd(bcd).unwrap(), v);
        }
        assert!(to_bcd(100).is_err());
        assert!(from_bcd(0xAB).is_err());
    }

    #[test]
    fn test_config_roundtrip_preserves_unknown_bytes() {
        let orig = sample_config_bytes();
        let mut cfg = ScreenConfig::from_bytes(&orig).unwrap();

        assert_eq!(cfg.show_image().unwrap(), DisplaySlot::Slot1);
        assert_eq!(cfg.image1_frames(), 10);
        assert_eq!(cfg.image2_frames(), 5);
        assert_eq!(cfg.frame_duration_ms(), 100);

        let t = cfg.time().unwrap();
        assert_eq!(t.year, 2026);
        assert_eq!(t.month, 8);
        assert_eq!(t.day, 31);
        assert_eq!(t.hour, 22);
        assert_eq!(t.minute, 35);
        assert_eq!(t.second, 54);
        assert_eq!(t.day_of_week, 1);

        cfg.set_show_image(DisplaySlot::Slot2);
        cfg.set_frame_duration_ms(250);
        cfg.set_time(&KeyboardTime {
            second: 9,
            minute: 42,
            hour: 15,
            day_of_week: 6,
            day: 28,
            month: 11,
            year: 2026,
        })
        .unwrap();

        let out = cfg.as_bytes();
        // Unmapped lighting bytes preserved
        assert_eq!(out[1], orig[1]);
        assert_eq!(out[2], orig[2]);
        assert_eq!(out[6..9], orig[6..9]);
        // Updated fields
        assert_eq!(out[33], 2);
        assert_eq!(u16::from_le_bytes([out[43], out[44]]), 250);
        assert_eq!(&out[35..42], &[0x09, 0x42, 0x15, 0x06, 0x28, 0x11, 0x26]);
    }

    #[test]
    fn test_gmk87_underglow_rgb_fields_and_clamping() {
        let orig = sample_config_bytes();
        let mut cfg = ScreenConfig::from_bytes(&orig).unwrap();

        assert_eq!(cfg.underglow_effect(), 1);
        assert_eq!(cfg.underglow_brightness(), 4);
        assert_eq!(cfg.underglow_speed(), 2);
        assert!(!cfg.underglow_rainbow());
        assert_eq!(cfg.underglow_rgb(), (255, 255, 255));

        cfg.set_underglow_effect(7);
        cfg.set_underglow_brightness(42); // clamped to 9
        cfg.set_underglow_speed(99);      // clamped to 9
        cfg.set_underglow_rainbow(true);
        cfg.set_underglow_rgb(12, 34, 56);

        assert_eq!(cfg.underglow_effect(), 7);
        assert_eq!(cfg.underglow_brightness(), 9);
        assert_eq!(cfg.underglow_speed(), 9);
        assert!(cfg.underglow_rainbow());
        assert_eq!(cfg.underglow_rgb(), (12, 34, 56));
    }
}
