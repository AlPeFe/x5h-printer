//! Wire protocol of the X5h / "Tiny Print" family.
//!
//! Every packet is framed as:
//!
//! ```text
//! 51 78 | cmd | flags(00) | len_lo len_hi | payload… | crc8(payload) | FF
//! ```
//!
//! The job layout mirrors what the stock app emits for a single image page:
//! blackening → energy → print mode → feed/speed → one packet per raster line
//! → tail (feed, paper advance, device-state query).

use crate::bitmap::Bitmap;
use crate::profile::Profile;

/// Frame prefix of the `tiny` protocol family.
pub const PREFIX: [u8; 2] = [0x51, 0x78];

// Opcodes.
pub const OP_PAPER: u8 = 0xA1;
pub const OP_RAW_LINE: u8 = 0xA2;
pub const OP_DEV_STATE: u8 = 0xA3;
pub const OP_BLACKENING: u8 = 0xA4;
pub const OP_STOP: u8 = 0xA6;
pub const OP_ENERGY: u8 = 0xAF;
pub const OP_FEED: u8 = 0xBD;
pub const OP_PRINT_MODE: u8 = 0xBE;
pub const OP_RLE_LINE: u8 = 0xBF;

/// CRC-8/ATM: polynomial `0x07`, init `0x00`, no reflection, no final XOR.
pub fn crc8(data: &[u8]) -> u8 {
    let mut crc: u8 = 0;
    for &byte in data {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// Append one framed packet.
pub fn frame_into(out: &mut Vec<u8>, cmd: u8, payload: &[u8]) {
    let len = payload.len();
    out.extend_from_slice(&PREFIX);
    out.push(cmd);
    out.push(0x00);
    out.push((len & 0xFF) as u8);
    out.push(((len >> 8) & 0xFF) as u8);
    out.extend_from_slice(payload);
    out.push(crc8(payload));
    out.push(0xFF);
}

/// Build one framed packet.
pub fn frame(cmd: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 7);
    frame_into(&mut out, cmd, payload);
    out
}

/// Encode one RLE run: `(color << 7) | count`, split into chunks of 127.
fn encode_run(out: &mut Vec<u8>, color: u8, mut count: usize) {
    let bit = if color != 0 { 0x80 } else { 0x00 };
    while count > 127 {
        out.push(bit | 127);
        count -= 127;
    }
    if count > 0 {
        out.push(bit | count as u8);
    }
}

/// RLE-encode one 1-bit line (`1` = black). Tail runs of white are dropped when
/// the line contains any black pixel; a fully white line collapses to one run.
pub fn rle_encode_line(line: &[u8]) -> Vec<u8> {
    if line.is_empty() {
        return Vec::new();
    }
    let mut runs = Vec::new();
    let mut prev = line[0];
    let mut count = 1usize;
    let mut has_black = u8::from(prev != 0);
    for &pix in &line[1..] {
        if pix != 0 {
            has_black = 1;
        }
        if pix == prev {
            count += 1;
        } else {
            encode_run(&mut runs, prev, count);
            prev = pix;
            count = 1;
        }
    }
    if has_black != 0 {
        encode_run(&mut runs, prev, count);
    }
    if runs.is_empty() {
        encode_run(&mut runs, prev, count);
    }
    runs
}

/// Pack a 1-bit line into bytes, `lsb_first` selecting the bit order.
pub fn pack_line(line: &[u8], lsb_first: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(line.len().div_ceil(8));
    for chunk in line.chunks(8) {
        let mut value: u8 = 0;
        for (bit, &pix) in chunk.iter().enumerate() {
            if pix != 0 {
                value |= if lsb_first {
                    1 << bit
                } else {
                    1 << (7 - bit)
                };
            }
        }
        out.push(value);
    }
    out
}

/// Tunables that change the emitted byte stream.
#[derive(Debug, Clone)]
pub struct JobOptions {
    /// Use `0xBF` RLE line packets when they are not bigger than raw ones.
    pub rle: bool,
    /// Motor speed, 1..=30 (lower = darker/slower).
    pub speed: u8,
    /// Thermal energy, `0` disables the energy packet.
    pub energy: u16,
    /// Blackening level 1..=5.
    pub blackening: u8,
    /// Text mode flag carried in the `0xBE` packet.
    pub is_text: bool,
    /// Extra paper advances after the page (`0xA1` packets).
    pub post_feed: u8,
    /// Feed distance packets sent before/after the page.
    pub feed_padding: u8,
    /// Emit the device-state query at the end of the job.
    pub query_state: bool,
    /// Insert a `0xBD` speed packet every N lines (0 = never).
    pub line_feed_every: usize,
}

impl Default for JobOptions {
    fn default() -> Self {
        Self {
            rle: true,
            speed: 10,
            energy: 5000,
            blackening: 3,
            is_text: false,
            post_feed: 2,
            feed_padding: 0,
            query_state: true,
            line_feed_every: 200,
        }
    }
}

impl JobOptions {
    pub fn for_profile(profile: &Profile) -> Self {
        Self {
            rle: profile.rle,
            speed: profile.speed,
            energy: profile.energy,
            blackening: profile.blackening,
            post_feed: profile.post_feed,
            ..Default::default()
        }
    }
}

fn blackening_packet(level: u8) -> Vec<u8> {
    let level = level.clamp(1, 5);
    frame(OP_BLACKENING, &[0x30 + level])
}

fn energy_packet(energy: u16) -> Option<Vec<u8>> {
    if energy == 0 {
        return None;
    }
    Some(frame(OP_ENERGY, &energy.to_le_bytes()))
}

/// Paper-advance payload: `0x30 0x00` at 200 dpi, `0x48 0x00` at 300 dpi.
fn paper_payload(dpi: u16) -> [u8; 2] {
    if dpi == 300 {
        [0x48, 0x00]
    } else {
        [0x30, 0x00]
    }
}

/// Encode a full single-page job for `bitmap`.
pub fn build_job(bitmap: &Bitmap, opts: &JobOptions, profile: &Profile) -> Vec<u8> {
    let width = bitmap.width as usize;
    let width_bytes = width.div_ceil(8);
    let lsb_first = profile.lsb_first;
    let mut out = Vec::with_capacity(bitmap.pixels.len() / 8 + 64);

    out.extend_from_slice(&blackening_packet(opts.blackening));
    if let Some(pkt) = energy_packet(opts.energy) {
        out.extend_from_slice(&pkt);
    }
    out.extend_from_slice(&frame(OP_PRINT_MODE, &[u8::from(opts.is_text)]));
    out.extend_from_slice(&frame(OP_FEED, &[opts.speed]));

    for row in 0..bitmap.height as usize {
        let line = bitmap.row(row);
        if opts.rle {
            let rle = rle_encode_line(line);
            if rle.len() <= width_bytes {
                out.extend_from_slice(&frame(OP_RLE_LINE, &rle));
            } else {
                out.extend_from_slice(&frame(OP_RAW_LINE, &pack_line(line, lsb_first)));
            }
        } else {
            out.extend_from_slice(&frame(OP_RAW_LINE, &pack_line(line, lsb_first)));
        }
        if opts.line_feed_every != 0 && (row + 1) % opts.line_feed_every == 0 {
            out.extend_from_slice(&frame(OP_FEED, &[opts.speed]));
        }
    }

    // Tail of a paged job.
    out.extend_from_slice(&frame(OP_FEED, &[opts.feed_padding]));
    let paper = paper_payload(profile.dpi);
    for _ in 0..opts.post_feed {
        out.extend_from_slice(&frame(OP_PAPER, &paper));
    }
    out.extend_from_slice(&frame(OP_FEED, &[opts.feed_padding]));
    if opts.query_state {
        out.extend_from_slice(&frame(OP_DEV_STATE, &[0x00]));
    }
    out
}

/// A packet decoded from the printer's reply stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub opcode: u8,
    pub flags: u8,
    pub payload: Vec<u8>,
}

/// Incremental decoder for framed replies (handles partial/coalesced reads).
#[derive(Debug, Default)]
pub struct ReplyDecoder {
    buffer: Vec<u8>,
}

impl ReplyDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, data: &[u8]) -> Vec<Reply> {
        self.buffer.extend_from_slice(data);
        let mut replies = Vec::new();
        loop {
            let Some(pos) = find_prefix(&self.buffer) else {
                // Keep a trailing byte that could be the start of a prefix.
                if self.buffer.last() == Some(&PREFIX[0]) {
                    self.buffer.drain(..self.buffer.len() - 1);
                } else {
                    self.buffer.clear();
                }
                break;
            };
            if pos > 0 {
                self.buffer.drain(..pos);
            }
            if self.buffer.len() < 6 {
                break;
            }
            let len = usize::from(self.buffer[4]) | (usize::from(self.buffer[5]) << 8);
            let total = 6 + len + 2;
            if self.buffer.len() < total {
                break;
            }
            let payload = self.buffer[6..6 + len].to_vec();
            let ok = self.buffer[total - 1] == 0xFF && self.buffer[total - 2] == crc8(&payload);
            if ok {
                replies.push(Reply {
                    opcode: self.buffer[2],
                    flags: self.buffer[3],
                    payload,
                });
                self.buffer.drain(..total);
            } else {
                self.buffer.drain(..1);
            }
        }
        replies
    }

    pub fn pending(&self) -> &[u8] {
        &self.buffer
    }
}

fn find_prefix(buf: &[u8]) -> Option<usize> {
    buf.windows(2).position(|w| w == PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc8_known_vectors() {
        assert_eq!(crc8(&[]), 0x00);
        assert_eq!(crc8(&[0x33]), 0x99);
        assert_eq!(crc8(&[0x0A]), 0x36);
        assert_eq!(crc8(&[0x00]), 0x00);
    }

    #[test]
    fn frame_layout() {
        assert_eq!(
            frame(OP_BLACKENING, &[0x33]),
            vec![0x51, 0x78, 0xA4, 0x00, 0x01, 0x00, 0x33, 0x99, 0xFF]
        );
    }

    #[test]
    fn rle_all_black() {
        // 384 black pixels -> three full runs of 127 + a run of 3.
        assert_eq!(rle_encode_line(&vec![1u8; 384]), vec![0xFF, 0xFF, 0xFF, 0x83]);
    }

    #[test]
    fn rle_all_white_keeps_single_run() {
        assert_eq!(rle_encode_line(&vec![0u8; 384]), vec![0x7F, 0x7F, 0x7F, 0x03]);
    }

    #[test]
    fn decoder_reads_status_reply() {
        let mut dec = ReplyDecoder::new();
        let replies = dec.feed(&[
            0x51, 0x78, 0xA3, 0x01, 0x03, 0x00, 0x00, 0x12, 0x28, 0xA5, 0xFF,
        ]);
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].opcode, OP_DEV_STATE);
        assert_eq!(replies[0].payload, vec![0x00, 0x12, 0x28]);
    }
}
