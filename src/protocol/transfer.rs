use std::thread;
use std::time::Duration;

use anyhow::{bail, Context, Result};

use crate::device::Transport;
use crate::protocol::config::ScreenConfig;
use crate::protocol::packet::{
    decode_read_response, encode_read, encode_write, validate_write_ack, Command, CONFIG_SIZE,
    FRAME_BLOCK_SIZE, MAX_PAYLOAD, REPORT_SIZE,
};

#[derive(Debug, Clone, Copy)]
pub struct TransferOptions {
    pub timeout_ms: i32,
    pub commit_delay: Duration,
}

impl Default for TransferOptions {
    fn default() -> Self {
        Self {
            timeout_ms: 3000,
            commit_delay: Duration::from_millis(100),
        }
    }
}

fn send_write(
    transport: &mut dyn Transport,
    cmd: Command,
    payload: &[u8],
    pos: u32,
    timeout_ms: i32,
) -> Result<()> {
    let report = encode_write(cmd, payload, pos)?;
    transport
        .write_report(&report)
        .with_context(|| format!("failed to write {cmd:?} report"))?;
    let resp = transport
        .read_response(timeout_ms)
        .with_context(|| format!("failed to read {cmd:?} ACK"))?;
    validate_write_ack(&report, &resp)
        .with_context(|| format!("invalid ACK for {cmd:?}"))?;
    Ok(())
}

fn send_read(
    transport: &mut dyn Transport,
    cmd: Command,
    req_len: u8,
    pos: u32,
    timeout_ms: i32,
) -> Result<Vec<u8>> {
    let report = encode_read(cmd, req_len, pos)?;
    transport
        .write_report(&report)
        .with_context(|| format!("failed to write {cmd:?} read request"))?;
    let resp = transport
        .read_response(timeout_ms)
        .with_context(|| format!("failed to read {cmd:?} response"))?;
    decode_read_response(&report, &resp, req_len as usize)
        .with_context(|| format!("invalid read response for {cmd:?}"))
}

fn send_commit(transport: &mut dyn Transport, opts: TransferOptions) -> Result<()> {
    if !opts.commit_delay.is_zero() {
        thread::sleep(opts.commit_delay);
    }
    send_write(transport, Command::Commit, &[], 0, opts.timeout_ms)
}

/// Reads the 48-byte display configuration from the keyboard.
pub fn read_config(transport: &mut dyn Transport, opts: TransferOptions) -> Result<ScreenConfig> {
    send_write(transport, Command::Init, &[], 0, opts.timeout_ms)?;

    for i in 0..9u32 {
        let _ = send_read(transport, Command::PrepRead, 4, i * 4, opts.timeout_ms)?;
    }
    let _ = send_read(transport, Command::PrepRead, 1, 36, opts.timeout_ms)?;

    send_commit(transport, opts)?;

    let mut raw = Vec::with_capacity(CONFIG_SIZE);
    for i in 0..12u32 {
        let chunk = send_read(transport, Command::ReadConfig, 4, i * 4, opts.timeout_ms)?;
        raw.extend_from_slice(&chunk);
    }

    Ok(ScreenConfig::from_bytes(&raw)?)
}

/// Writes a 48-byte display configuration back to the keyboard.
pub fn write_config(
    transport: &mut dyn Transport,
    config: &ScreenConfig,
    opts: TransferOptions,
) -> Result<()> {
    send_write(transport, Command::Init, &[], 0, opts.timeout_ms)?;
    send_write(
        transport,
        Command::WriteConfig,
        config.as_bytes(),
        0,
        opts.timeout_ms,
    )?;
    send_commit(transport, opts)?;
    Ok(())
}

/// Writes the updated config, then streams `[slot1_bytes][slot2_bytes]` to flash.
pub fn upload_frames<F>(
    transport: &mut dyn Transport,
    config: &ScreenConfig,
    slot1_bytes: &[u8],
    slot2_bytes: &[u8],
    opts: TransferOptions,
    mut on_progress: F,
) -> Result<()>
where
    F: FnMut(usize, usize),
{
    if slot1_bytes.len() % FRAME_BLOCK_SIZE != 0 {
        bail!(
            "slot 1 buffer size ({}) is not a multiple of {}",
            slot1_bytes.len(),
            FRAME_BLOCK_SIZE
        );
    }
    if slot2_bytes.len() % FRAME_BLOCK_SIZE != 0 {
        bail!(
            "slot 2 buffer size ({}) is not a multiple of {}",
            slot2_bytes.len(),
            FRAME_BLOCK_SIZE
        );
    }

    let total_bytes = slot1_bytes.len() + slot2_bytes.len();
    if total_bytes == 0 {
        bail!("cannot upload 0 frames");
    }

    write_config(transport, config, opts)?;

    send_write(transport, Command::Ready, &[], 0, opts.timeout_ms)?;
    send_write(transport, Command::Init, &[], 0, opts.timeout_ms)?;

    let mut combined = Vec::with_capacity(total_bytes);
    combined.extend_from_slice(slot1_bytes);
    combined.extend_from_slice(slot2_bytes);

    let total_chunks = combined.len().div_ceil(MAX_PAYLOAD);
    on_progress(0, total_chunks);

    for (idx, chunk) in combined.chunks(MAX_PAYLOAD).enumerate() {
        let pos = (idx * MAX_PAYLOAD) as u32;
        send_write(transport, Command::FrameData, chunk, pos, opts.timeout_ms)?;
        on_progress(idx + 1, total_chunks);
    }

    send_commit(transport, opts)?;
    let _ = REPORT_SIZE; // keep import clear
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct MockTransport {
        sent: Vec<[u8; REPORT_SIZE]>,
        responses: VecDeque<Vec<u8>>,
        echo_ack: bool,
    }

    impl MockTransport {
        fn new_echo() -> Self {
            Self {
                sent: Vec::new(),
                responses: VecDeque::new(),
                echo_ack: true,
            }
        }

        fn with_read_responses(config_bytes: &[u8; CONFIG_SIZE]) -> Self {
            let mut responses = VecDeque::new();
            // Init + 10x PrepRead + Commit = 12 ACKs (handled by echo if empty? No, let's queue exact)
            // Easier: echo_ack for writes, explicit for ReadConfig
            let mut t = Self {
                sent: Vec::new(),
                responses: VecDeque::new(),
                echo_ack: false,
            };
            // Init
            t.push_ack(Command::Init, 0, 0);
            for i in 0..9u32 {
                let req = encode_read(Command::PrepRead, 4, i * 4).unwrap();
                let mut resp = req[..4].to_vec();
                resp.extend_from_slice(&[0xAA, 0x55, 0x00, 0x00]);
                t.responses.push_back(resp);
            }
            {
                let req = encode_read(Command::PrepRead, 1, 36).unwrap();
                let mut resp = req[..4].to_vec();
                resp.extend_from_slice(&[0xAA, 0x55, 0x00, 0x00]);
                t.responses.push_back(resp);
            }
            t.push_ack(Command::Commit, 0, 0);
            for i in 0..12u32 {
                let req = encode_read(Command::ReadConfig, 4, i * 4).unwrap();
                let mut resp = req[..4].to_vec();
                resp.extend_from_slice(&config_bytes[(i as usize) * 4..(i as usize) * 4 + 4]);
                responses.push_back(resp);
            }
            t.responses.extend(responses);
            t
        }

        fn push_ack(&mut self, cmd: Command, len: u8, pos: u32) {
            let pkt = if len == 0 {
                encode_write(cmd, &[], pos).unwrap()
            } else {
                encode_write(cmd, &vec![0u8; len as usize], pos).unwrap()
            };
            self.responses.push_back(pkt[..8].to_vec());
        }
    }

    impl Transport for MockTransport {
        fn write_report(&mut self, report: &[u8; REPORT_SIZE]) -> Result<()> {
            self.sent.push(*report);
            if self.echo_ack {
                self.responses.push_back(report[..8].to_vec());
            }
            Ok(())
        }

        fn read_response(&mut self, _timeout_ms: i32) -> Result<Vec<u8>> {
            self.responses
                .pop_front()
                .ok_or_else(|| anyhow::anyhow!("no mock response queued"))
        }
    }

    fn fast_opts() -> TransferOptions {
        TransferOptions {
            timeout_ms: 100,
            commit_delay: Duration::ZERO,
        }
    }

    #[test]
    fn test_read_config_sequence() {
        let mut expected = [0u8; CONFIG_SIZE];
        expected[1] = 0x05;
        expected[33] = 0x02;
        expected[34] = 0x03;
        expected[46] = 0x07;

        let mut transport = MockTransport::with_read_responses(&expected);
        let cfg = read_config(&mut transport, fast_opts()).unwrap();
        assert_eq!(cfg.as_bytes(), &expected);
        assert_eq!(transport.sent.len(), 24); // 1 Init + 10 PrepRead + 1 Commit + 12 ReadConfig
    }

    #[test]
    fn test_write_config_sequence() {
        let mut raw = [0u8; CONFIG_SIZE];
        raw[33] = 1;
        let cfg = ScreenConfig::from_bytes(&raw).unwrap();

        let mut transport = MockTransport::new_echo();
        write_config(&mut transport, &cfg, fast_opts()).unwrap();
        assert_eq!(transport.sent.len(), 3);
        assert_eq!(transport.sent[0][3], Command::Init as u8);
        assert_eq!(transport.sent[1][3], Command::WriteConfig as u8);
        assert_eq!(transport.sent[1][4], 48);
        assert_eq!(&transport.sent[1][8..56], &raw);
        assert_eq!(transport.sent[2][3], Command::Commit as u8);
    }

    #[test]
    fn test_upload_frames_sequence() {
        let mut raw = [0u8; CONFIG_SIZE];
        raw[33] = 1;
        raw[34] = 1;
        raw[46] = 1;
        let cfg = ScreenConfig::from_bytes(&raw).unwrap();

        let slot1 = vec![0x11u8; FRAME_BLOCK_SIZE];
        let slot2 = vec![0x22u8; FRAME_BLOCK_SIZE];

        let mut transport = MockTransport::new_echo();
        let mut last_progress = (0, 0);
        upload_frames(&mut transport, &cfg, &slot1, &slot2, fast_opts(), |cur, tot| {
            last_progress = (cur, tot);
        })
        .unwrap();

        let expected_chunks = (FRAME_BLOCK_SIZE * 2).div_ceil(MAX_PAYLOAD);
        assert_eq!(last_progress, (expected_chunks, expected_chunks));
        // 3 (write_config) + 2 (Ready, Init) + expected_chunks (FrameData) + 1 (Commit)
        assert_eq!(transport.sent.len(), 3 + 2 + expected_chunks + 1);
        assert_eq!(transport.sent[3][3], Command::Ready as u8);
        assert_eq!(transport.sent[4][3], Command::Init as u8);
        assert_eq!(transport.sent[5][3], Command::FrameData as u8);
        assert_eq!(transport.sent.last().unwrap()[3], Command::Commit as u8);
    }
}
