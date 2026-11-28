use thiserror::Error;

pub const REPORT_ID: u8 = 0x04;
pub const REPORT_SIZE: usize = 64;
pub const RESPONSE_SIZE: usize = 8;
pub const MAX_PAYLOAD: usize = 56;
pub const CONFIG_SIZE: usize = 48;
pub const DISPLAY_WIDTH: u32 = 240;
pub const DISPLAY_HEIGHT: u32 = 135;
pub const PIXEL_BYTES: usize = (DISPLAY_WIDTH as usize) * (DISPLAY_HEIGHT as usize) * 2; // 64,800
pub const FRAME_BLOCK_SIZE: usize = 65_536; // 32KB-aligned block (64,800 + 736 padding)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Command {
    Init = 0x01,
    Commit = 0x02,
    PrepRead = 0x03,
    ReadConfig = 0x05,
    WriteConfig = 0x06,
    FrameData = 0x21,
    Ready = 0x23,
}

#[derive(Debug, Error)]
pub enum PacketError {
    #[error("payload length {0} exceeds maximum {MAX_PAYLOAD}")]
    PayloadTooLarge(usize),
    #[error("position 0x{0:x} exceeds 24-bit range")]
    PositionOverflow(u32),
    #[error("response too short: expected at least {RESPONSE_SIZE} bytes, got {0}")]
    ResponseTooShort(usize),
    #[error("write acknowledgment mismatch: expected prefix {expected:02x?}, got {actual:02x?}")]
    AckMismatch { expected: [u8; 8], actual: [u8; 8] },
    #[error("read response header mismatch: expected prefix {expected:02x?}, got {actual:02x?}")]
    ReadHeaderMismatch { expected: [u8; 4], actual: [u8; 4] },
    #[error("requested read length {0} exceeds 4-byte response data capacity")]
    InvalidReadLength(usize),
}

/// Computes the 16-bit checksum over bytes 3..64.
pub fn compute_checksum(report: &[u8; REPORT_SIZE]) -> u16 {
    report[3..REPORT_SIZE]
        .iter()
        .fold(0u16, |acc, &b| acc.wrapping_add(b as u16))
}

/// Encodes a 64-byte write/control HID output report.
pub fn encode_write(cmd: Command, payload: &[u8], pos: u32) -> Result<[u8; REPORT_SIZE], PacketError> {
    if payload.len() > MAX_PAYLOAD {
        return Err(PacketError::PayloadTooLarge(payload.len()));
    }
    if pos > 0x00FF_FFFF {
        return Err(PacketError::PositionOverflow(pos));
    }

    let mut buf = [0u8; REPORT_SIZE];
    buf[0] = REPORT_ID;
    buf[3] = cmd as u8;
    buf[4] = payload.len() as u8;
    let pos_bytes = pos.to_le_bytes();
    buf[5] = pos_bytes[0];
    buf[6] = pos_bytes[1];
    buf[7] = pos_bytes[2];
    buf[8..8 + payload.len()].copy_from_slice(payload);

    let cksum = compute_checksum(&buf).to_le_bytes();
    buf[1] = cksum[0];
    buf[2] = cksum[1];
    Ok(buf)
}

/// Encodes a 64-byte read request HID output report (length field = requested bytes, data = zeros).
pub fn encode_read(cmd: Command, req_len: u8, pos: u32) -> Result<[u8; REPORT_SIZE], PacketError> {
    if req_len as usize > MAX_PAYLOAD {
        return Err(PacketError::PayloadTooLarge(req_len as usize));
    }
    if pos > 0x00FF_FFFF {
        return Err(PacketError::PositionOverflow(pos));
    }

    let mut buf = [0u8; REPORT_SIZE];
    buf[0] = REPORT_ID;
    buf[3] = cmd as u8;
    buf[4] = req_len;
    let pos_bytes = pos.to_le_bytes();
    buf[5] = pos_bytes[0];
    buf[6] = pos_bytes[1];
    buf[7] = pos_bytes[2];

    let cksum = compute_checksum(&buf).to_le_bytes();
    buf[1] = cksum[0];
    buf[2] = cksum[1];
    Ok(buf)
}

/// Validates that a write/control response echoes the first 8 bytes of the sent report.
pub fn validate_write_ack(sent: &[u8; REPORT_SIZE], resp: &[u8]) -> Result<(), PacketError> {
    if resp.len() < RESPONSE_SIZE {
        return Err(PacketError::ResponseTooShort(resp.len()));
    }
    if resp[..8] != sent[..8] {
        let mut expected = [0u8; 8];
        let mut actual = [0u8; 8];
        expected.copy_from_slice(&sent[..8]);
        actual.copy_from_slice(&resp[..8]);
        return Err(PacketError::AckMismatch { expected, actual });
    }
    Ok(())
}

/// Decodes a 4-byte read response (echoes bytes 0..4, returns up to `expected_len` bytes from 4..8).
pub fn decode_read_response(
    sent: &[u8; REPORT_SIZE],
    resp: &[u8],
    expected_len: usize,
) -> Result<Vec<u8>, PacketError> {
    if expected_len > 4 {
        return Err(PacketError::InvalidReadLength(expected_len));
    }
    if resp.len() < RESPONSE_SIZE {
        return Err(PacketError::ResponseTooShort(resp.len()));
    }
    if resp[..4] != sent[..4] {
        let mut expected = [0u8; 4];
        let mut actual = [0u8; 4];
        expected.copy_from_slice(&sent[..4]);
        actual.copy_from_slice(&resp[..4]);
        return Err(PacketError::ReadHeaderMismatch { expected, actual });
    }
    Ok(resp[4..4 + expected_len].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_captured_control_packets() {
        let init = encode_write(Command::Init, &[], 0).unwrap();
        assert_eq!(&init[..8], &[0x04, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00]);

        let commit = encode_write(Command::Commit, &[], 0).unwrap();
        assert_eq!(&commit[..8], &[0x04, 0x02, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00]);

        let ready = encode_write(Command::Ready, &[], 0).unwrap();
        assert_eq!(&ready[..8], &[0x04, 0x23, 0x00, 0x23, 0x00, 0x00, 0x00, 0x00]);
    }

    #[test]
    fn test_frame_data_offset_and_checksum() {
        let payload = [0xAAu8; 56];
        let pos = 0x01_02_03u32;
        let pkt = encode_write(Command::FrameData, &payload, pos).unwrap();

        assert_eq!(pkt[0], 0x04);
        assert_eq!(pkt[3], 0x21);
        assert_eq!(pkt[4], 56);
        assert_eq!(&pkt[5..8], &[0x03, 0x02, 0x01]);
        assert_eq!(&pkt[8..64], &payload);

        let expected_sum: u16 = 0x21 + 56 + 0x03 + 0x02 + 0x01 + (0xAAu16 * 56);
        assert_eq!(u16::from_le_bytes([pkt[1], pkt[2]]), expected_sum);
    }

    #[test]
    fn test_validate_ack_and_decode_read() {
        let pkt = encode_write(Command::Init, &[], 0).unwrap();
        let mut resp = [0u8; 8];
        resp.copy_from_slice(&pkt[..8]);
        assert!(validate_write_ack(&pkt, &resp).is_ok());

        resp[3] = 0x02;
        assert!(validate_write_ack(&pkt, &resp).is_err());

        let read_req = encode_read(Command::ReadConfig, 4, 8).unwrap();
        let read_resp = [read_req[0], read_req[1], read_req[2], read_req[3], 0x11, 0x22, 0x33, 0x44];
        let decoded = decode_read_response(&read_req, &read_resp, 4).unwrap();
        assert_eq!(decoded, vec![0x11, 0x22, 0x33, 0x44]);
    }
}
