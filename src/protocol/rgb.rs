use std::collections::HashMap;

use anyhow::{bail, Context, Result};

use crate::device::ViaTransport;

pub const VIA_REPORT_SIZE: usize = 32;

pub const CMD_CUSTOM_SET_VALUE: u8 = 0x07;
pub const CMD_CUSTOM_GET_VALUE: u8 = 0x08;
pub const CMD_CUSTOM_SAVE: u8 = 0x09;

pub const RGB_MATRIX_CHANNEL: u8 = 0x03;

pub const VAL_BRIGHTNESS: u8 = 0x01;
pub const VAL_EFFECT: u8 = 0x02;
pub const VAL_SPEED: u8 = 0x03;
pub const VAL_COLOR: u8 = 0x04;

pub const RGB_EFFECTS: &[(u8, &str)] = &[
    (0, "off"),
    (1, "wave"),
    (2, "colour-cloud"),
    (3, "vortex"),
    (4, "mix-colour"),
    (5, "breathe"),
    (6, "light"),
    (7, "slowly-off"),
    (8, "stone"),
    (9, "laser"),
    (10, "starry"),
    (11, "flowers-open"),
    (12, "traverse"),
    (13, "wave-bar"),
    (14, "meteor"),
    (15, "rain"),
    (16, "scan"),
    (17, "trigger-colour"),
    (18, "center-spread"),
];

pub const GMK87_EFFECTS: &[(u8, &str)] = &[
    (0, "off"),
    (1, "horizontal-dimming-wave"),
    (2, "horizontal-pulse-wave"),
    (3, "waterfall"),
    (4, "full-cycling-colors"),
    (5, "breathing"),
    (6, "full-one-color"),
    (7, "glow-pressed-key"),
    (8, "glow-spreading"),
    (9, "glow-row"),
    (10, "random-pattern"),
    (11, "rainbow-cycle"),
    (12, "rainbow-waterfall"),
    (13, "wave-from-center"),
    (14, "circling-jk"),
    (15, "raining"),
    (16, "wave-left-right"),
    (17, "slow-saturation-cycle"),
    (18, "slow-rainbow-from-center"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbState {
    pub brightness: u8,
    pub effect: u8,
    pub speed: u8,
    pub hue: u8,
    pub sat: u8,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RgbPatch {
    pub brightness: Option<u8>,
    pub effect: Option<u8>,
    pub speed: Option<u8>,
    pub hue: Option<u8>,
    pub sat: Option<u8>,
}

impl RgbPatch {
    pub fn is_empty(&self) -> bool {
        self.brightness.is_none()
            && self.effect.is_none()
            && self.speed.is_none()
            && self.hue.is_none()
            && self.sat.is_none()
    }
}

pub fn effects_for_model(model: crate::device::KeyboardModel) -> &'static [(u8, &'static str)] {
    match model {
        crate::device::KeyboardModel::Gmk104 => RGB_EFFECTS,
        crate::device::KeyboardModel::Gmk87 => GMK87_EFFECTS,
    }
}

pub fn effect_name(id: u8) -> &'static str {
    RGB_EFFECTS
        .iter()
        .find(|(eid, _)| *eid == id)
        .map(|(_, name)| *name)
        .unwrap_or("unknown")
}

pub fn effect_name_for_model(model: crate::device::KeyboardModel, id: u8) -> &'static str {
    effects_for_model(model)
        .iter()
        .find(|(eid, _)| *eid == id)
        .map(|(_, name)| *name)
        .unwrap_or("unknown")
}

pub fn parse_effect(input: &str) -> Result<u8> {
    parse_effect_for_model(crate::device::KeyboardModel::Gmk104, input)
}

pub fn parse_effect_for_model(model: crate::device::KeyboardModel, input: &str) -> Result<u8> {
    let table = effects_for_model(model);
    let trimmed = input.trim();
    if let Ok(num) = trimmed.parse::<u8>() {
        if table.iter().any(|(id, _)| *id == num) {
            return Ok(num);
        }
        bail!("unknown RGB effect id {num} (valid range: 0..=18; run `gmkctl rgb effects`)");
    }

    let normalized = trimmed
        .to_ascii_lowercase()
        .replace('_', "-")
        .trim_end_matches("-mode")
        .to_string();
    let aliases: HashMap<&str, u8> = table.iter().map(|(id, name)| (*name, *id)).collect();
    if let Some(&id) = aliases.get(normalized.as_str()) {
        return Ok(id);
    }
    // Also accept GMK104 / GMK87 cross-table names if unambiguous
    for other in [RGB_EFFECTS, GMK87_EFFECTS] {
        if let Some((id, _)) = other.iter().find(|(_, name)| *name == normalized) {
            return Ok(*id);
        }
    }

    bail!(
        "unknown RGB effect '{input}' (run `gmkctl rgb effects` to list valid names/ids)"
    );
}

pub fn parse_hex_rgb(s: &str) -> Result<(u8, u8, u8)> {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() != 6 {
        bail!("invalid hex color '{s}': expected #RRGGBB or RRGGBB");
    }
    let r = u8::from_str_radix(&hex[0..2], 16)
        .with_context(|| format!("invalid red component in '{s}'"))?;
    let g = u8::from_str_radix(&hex[2..4], 16)
        .with_context(|| format!("invalid green component in '{s}'"))?;
    let b = u8::from_str_radix(&hex[4..6], 16)
        .with_context(|| format!("invalid blue component in '{s}'"))?;
    Ok((r, g, b))
}

/// Converts 8-bit RGB to QMK `(hue, sat)` in `0..=255`.
pub fn rgb_to_qmk_hs(r: u8, g: u8, b: u8) -> (u8, u8) {
    let rf = r as f64 / 255.0;
    let gf = g as f64 / 255.0;
    let bf = b as f64 / 255.0;

    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;

    let sat = if max == 0.0 { 0.0 } else { delta / max };

    let hue_deg = if delta == 0.0 {
        0.0
    } else if (max - rf).abs() < f64::EPSILON {
        60.0 * (((gf - bf) / delta).rem_euclid(6.0))
    } else if (max - gf).abs() < f64::EPSILON {
        60.0 * (((bf - rf) / delta) + 2.0)
    } else {
        60.0 * (((rf - gf) / delta) + 4.0)
    };

    let h_u8 = ((hue_deg / 360.0) * 255.0).round().clamp(0.0, 255.0) as u8;
    let s_u8 = (sat * 255.0).round().clamp(0.0, 255.0) as u8;
    (h_u8, s_u8)
}

/// Converts QMK `(hue, sat)` in `0..=255` (assuming full value V=255) to approximate RGB888.
pub fn qmk_hs_to_rgb(hue: u8, sat: u8) -> (u8, u8, u8) {
    let h = (hue as f64 / 255.0) * 360.0;
    let s = sat as f64 / 255.0;
    let v = 1.0_f64;

    let c = v * s;
    let x = c * (1.0 - (((h / 60.0) % 2.0) - 1.0).abs());
    let m = v - c;

    let (r1, g1, b1) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };

    let r = ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    let g = ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    let b = ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    (r, g, b)
}

/// Sends a 32-byte VIA command and reads the 32-byte reply (retrying up to 2 times on timeout).
pub fn via_transact(
    transport: &mut dyn ViaTransport,
    cmd: u8,
    args: &[u8],
    timeout_ms: i32,
) -> Result<[u8; VIA_REPORT_SIZE]> {
    if args.len() > VIA_REPORT_SIZE - 1 {
        bail!("VIA args too long ({} bytes)", args.len());
    }
    let mut pkt = [0u8; VIA_REPORT_SIZE];
    pkt[0] = cmd;
    pkt[1..1 + args.len()].copy_from_slice(args);

    let mut last_err = None;
    for _attempt in 0..3 {
        if let Err(e) = transport.write_via(&pkt) {
            last_err = Some(e);
            continue;
        }
        match transport.read_via(timeout_ms) {
            Ok(reply) => {
                if reply[0] != cmd {
                    bail!(
                        "unexpected VIA reply for cmd 0x{cmd:02x}: got cmd=0x{:02x} (status/err=0x{:02x})",
                        reply[0],
                        reply[2]
                    );
                }
                return Ok(reply);
            }
            Err(e) => {
                last_err = Some(e);
            }
        }
    }

    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("VIA transaction failed")))
}

fn get_custom_value(
    transport: &mut dyn ViaTransport,
    value_id: u8,
    timeout_ms: i32,
) -> Result<[u8; VIA_REPORT_SIZE]> {
    via_transact(
        transport,
        CMD_CUSTOM_GET_VALUE,
        &[RGB_MATRIX_CHANNEL, value_id],
        timeout_ms,
    )
}

fn set_custom_value(
    transport: &mut dyn ViaTransport,
    value_id: u8,
    data: &[u8],
    timeout_ms: i32,
) -> Result<()> {
    let mut args = Vec::with_capacity(2 + data.len());
    args.push(RGB_MATRIX_CHANNEL);
    args.push(value_id);
    args.extend_from_slice(data);
    let _ = via_transact(transport, CMD_CUSTOM_SET_VALUE, &args, timeout_ms)?;
    Ok(())
}

pub fn get_rgb_state(transport: &mut dyn ViaTransport, timeout_ms: i32) -> Result<RgbState> {
    let brightness = get_custom_value(transport, VAL_BRIGHTNESS, timeout_ms)?[3];
    let effect = get_custom_value(transport, VAL_EFFECT, timeout_ms)?[3];
    let speed = get_custom_value(transport, VAL_SPEED, timeout_ms)?[3];
    let color_reply = get_custom_value(transport, VAL_COLOR, timeout_ms)?;
    Ok(RgbState {
        brightness,
        effect,
        speed,
        hue: color_reply[3],
        sat: color_reply[4],
    })
}

pub fn set_rgb_state(
    transport: &mut dyn ViaTransport,
    patch: &RgbPatch,
    timeout_ms: i32,
) -> Result<()> {
    if let Some(b) = patch.brightness {
        set_custom_value(transport, VAL_BRIGHTNESS, &[b], timeout_ms)?;
    }
    if let Some(e) = patch.effect {
        set_custom_value(transport, VAL_EFFECT, &[e], timeout_ms)?;
    }
    if let Some(s) = patch.speed {
        set_custom_value(transport, VAL_SPEED, &[s], timeout_ms)?;
    }
    if patch.hue.is_some() || patch.sat.is_some() {
        let (hue, sat) = match (patch.hue, patch.sat) {
            (Some(h), Some(s)) => (h, s),
            (h_opt, s_opt) => {
                let cur = get_custom_value(transport, VAL_COLOR, timeout_ms)?;
                (h_opt.unwrap_or(cur[3]), s_opt.unwrap_or(cur[4]))
            }
        };
        set_custom_value(transport, VAL_COLOR, &[hue, sat], timeout_ms)?;
    }
    Ok(())
}

pub fn save_rgb(transport: &mut dyn ViaTransport, timeout_ms: i32) -> Result<()> {
    let _ = via_transact(
        transport,
        CMD_CUSTOM_SAVE,
        &[RGB_MATRIX_CHANNEL],
        timeout_ms,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct MockViaTransport {
        sent: Vec<[u8; VIA_REPORT_SIZE]>,
        replies: VecDeque<[u8; VIA_REPORT_SIZE]>,
    }

    impl MockViaTransport {
        fn new() -> Self {
            Self {
                sent: Vec::new(),
                replies: VecDeque::new(),
            }
        }

        fn push_reply(&mut self, bytes: &[u8]) {
            let mut pkt = [0u8; VIA_REPORT_SIZE];
            pkt[..bytes.len()].copy_from_slice(bytes);
            self.replies.push_back(pkt);
        }
    }

    impl ViaTransport for MockViaTransport {
        fn write_via(&mut self, report: &[u8; VIA_REPORT_SIZE]) -> Result<()> {
            self.sent.push(*report);
            Ok(())
        }

        fn read_via(&mut self, _timeout_ms: i32) -> Result<[u8; VIA_REPORT_SIZE]> {
            self.replies
                .pop_front()
                .ok_or_else(|| anyhow::anyhow!("no mock VIA reply queued"))
        }
    }

    #[test]
    fn test_parse_effect() {
        assert_eq!(parse_effect("0").unwrap(), 0);
        assert_eq!(parse_effect("18").unwrap(), 18);
        assert_eq!(parse_effect("wave").unwrap(), 1);
        assert_eq!(parse_effect("COLOUR_CLOUD_MODE").unwrap(), 2);
        assert_eq!(parse_effect("flowers-open").unwrap(), 11);
        assert!(parse_effect("99").is_err());
        assert!(parse_effect("nonexistent").is_err());
    }

    #[test]
    fn test_parse_hex_and_hs() {
        assert_eq!(parse_hex_rgb("#ff0080").unwrap(), (255, 0, 128));
        assert_eq!(parse_hex_rgb("00FF00").unwrap(), (0, 255, 0));
        assert!(parse_hex_rgb("#123").is_err());

        assert_eq!(rgb_to_qmk_hs(255, 0, 0), (0, 255));
        assert_eq!(rgb_to_qmk_hs(0, 255, 0), (85, 255));
        assert_eq!(rgb_to_qmk_hs(0, 0, 255), (170, 255));
        assert_eq!(rgb_to_qmk_hs(255, 255, 255), (0, 0));
    }

    #[test]
    fn test_get_and_set_rgb_state() {
        let mut mock = MockViaTransport::new();
        mock.push_reply(&[CMD_CUSTOM_GET_VALUE, RGB_MATRIX_CHANNEL, VAL_BRIGHTNESS, 4]);
        mock.push_reply(&[CMD_CUSTOM_GET_VALUE, RGB_MATRIX_CHANNEL, VAL_EFFECT, 8]);
        mock.push_reply(&[CMD_CUSTOM_GET_VALUE, RGB_MATRIX_CHANNEL, VAL_SPEED, 2]);
        mock.push_reply(&[CMD_CUSTOM_GET_VALUE, RGB_MATRIX_CHANNEL, VAL_COLOR, 21, 255]);

        let state = get_rgb_state(&mut mock, 500).unwrap();
        assert_eq!(
            state,
            RgbState {
                brightness: 4,
                effect: 8,
                speed: 2,
                hue: 21,
                sat: 255,
            }
        );

        // Partial hue-only patch reads current color first to preserve saturation
        mock.push_reply(&[CMD_CUSTOM_GET_VALUE, RGB_MATRIX_CHANNEL, VAL_COLOR, 21, 200]);
        mock.push_reply(&[CMD_CUSTOM_SET_VALUE, RGB_MATRIX_CHANNEL, VAL_COLOR, 85, 200]);
        mock.push_reply(&[CMD_CUSTOM_SAVE, RGB_MATRIX_CHANNEL]);

        set_rgb_state(
            &mut mock,
            &RgbPatch {
                hue: Some(85),
                ..Default::default()
            },
            500,
        )
        .unwrap();
        save_rgb(&mut mock, 500).unwrap();

        assert_eq!(mock.sent.last().unwrap()[0], CMD_CUSTOM_SAVE);
        assert_eq!(mock.sent.last().unwrap()[1], RGB_MATRIX_CHANNEL);
    }
}
