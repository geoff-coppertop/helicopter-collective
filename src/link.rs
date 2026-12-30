//! The serial protocol between the base and the switch head.
//!
//! One frame format runs both ways over a plain UART:
//!
//! | Bytes | Content                                                     |
//! |-------|-------------------------------------------------------------|
//! | 1     | Sync, 0xA5                                                  |
//! | 1     | Kind, which also fixes the payload's length                 |
//! | 5 / 1 | Payload                                                     |
//! | 2     | CRC-16/CCITT-FALSE of kind and payload, high byte first     |
//!
//! The head sends `Message::Head` continuously, not only on change, so a
//! damaged frame costs one interval and silence means the head has gone.

use crate::indicator::Status;

/// Bits per second. A head frame takes 0.36 ms.
pub const BAUD: u32 = 250_000;

/// Time between frames from the head, and from the base.
pub const HEAD_PERIOD_MS: u64 = 2;
pub const BASE_PERIOD_MS: u64 = 100;

/// Silence after which each end treats the other as gone. The head's is
/// short because the base must release its buttons.
pub const HEAD_TIMEOUT_MS: u64 = 50;
pub const BASE_TIMEOUT_MS: u64 = 500;

const SYNC: u8 = 0xA5;
const KIND_HEAD: u8 = 0x01;
const KIND_BASE: u8 = 0x02;
const HEAD_PAYLOAD: usize = 5;
const BASE_PAYLOAD: usize = 1;

/// Sync, kind and CRC around the largest payload.
pub const MAX_FRAME: usize = 4 + HEAD_PAYLOAD;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message {
    /// Which head is fitted, and its debounced buttons.
    Head { id: u8, buttons: u32 },
    /// What the head's LED should show.
    Base(Status),
}

impl Message {
    /// Writes the frame into `out` and returns the part used.
    pub fn encode<'a>(&self, out: &'a mut [u8; MAX_FRAME]) -> &'a [u8] {
        out[0] = SYNC;
        let payload = match *self {
            Message::Head { id, buttons } => {
                out[1] = KIND_HEAD;
                out[2] = id;
                out[3..7].copy_from_slice(&buttons.to_le_bytes());
                HEAD_PAYLOAD
            }
            Message::Base(status) => {
                out[1] = KIND_BASE;
                out[2] = status as u8;
                BASE_PAYLOAD
            }
        };
        let end = 2 + payload;
        let crc = crc16(&out[1..end]).to_be_bytes();
        out[end..end + 2].copy_from_slice(&crc);
        &out[..end + 2]
    }
}

/// Finds frames in a byte stream that may start midway or carry errors.
pub struct Decoder {
    buf: [u8; MAX_FRAME],
    len: usize,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    pub const fn new() -> Self {
        Self {
            buf: [0; MAX_FRAME],
            len: 0,
        }
    }

    /// Takes one byte, and returns a message if that byte completed one.
    pub fn push(&mut self, byte: u8) -> Option<Message> {
        self.buf[self.len] = byte;
        self.len += 1;
        // After a bad frame, the bytes already held may contain the start of
        // a good one (0xA5 is legal inside a payload), so look again from
        // each of them instead of throwing them all away.
        while self.len > 0 {
            match self.parse() {
                Parse::NeedMore => return None,
                Parse::Bad => self.discard(1),
                Parse::Done(message, used) => {
                    self.discard(used);
                    return Some(message);
                }
            }
        }
        None
    }

    fn discard(&mut self, n: usize) {
        self.buf.copy_within(n..self.len, 0);
        self.len -= n;
    }

    fn parse(&self) -> Parse {
        if self.buf[0] != SYNC {
            return Parse::Bad;
        }
        if self.len < 2 {
            return Parse::NeedMore;
        }
        let payload = match self.buf[1] {
            KIND_HEAD => HEAD_PAYLOAD,
            KIND_BASE => BASE_PAYLOAD,
            _ => return Parse::Bad,
        };
        let end = 2 + payload;
        if self.len < end + 2 {
            return Parse::NeedMore;
        }
        if crc16(&self.buf[1..end]).to_be_bytes() != self.buf[end..end + 2] {
            return Parse::Bad;
        }
        let b = &self.buf;
        let message = if b[1] == KIND_HEAD {
            Message::Head {
                id: b[2],
                buttons: u32::from_le_bytes([b[3], b[4], b[5], b[6]]),
            }
        } else {
            match Status::from_byte(b[2]) {
                Some(status) => Message::Base(status),
                None => return Parse::Bad,
            }
        };
        Parse::Done(message, end + 2)
    }
}

enum Parse {
    NeedMore,
    Bad,
    Done(Message, usize),
}

fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for &byte in data {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: Message = Message::Head {
        id: 1,
        buttons: 0x000A_5001,
    };

    fn frame(message: Message) -> Vec<u8> {
        message.encode(&mut [0; MAX_FRAME]).to_vec()
    }

    fn decode(decoder: &mut Decoder, bytes: &[u8]) -> Vec<Message> {
        bytes.iter().filter_map(|&b| decoder.push(b)).collect()
    }

    #[test]
    fn both_kinds_round_trip_back_to_back() {
        let base = Message::Base(Status::Calibrating);
        let bytes = [frame(HEAD), frame(base), frame(HEAD)].concat();
        assert_eq!(decode(&mut Decoder::new(), &bytes), [HEAD, base, HEAD]);
    }

    #[test]
    fn any_single_corrupted_byte_is_rejected() {
        // A wrong button state must never get through as a real press.
        let good = frame(HEAD);
        for i in 0..good.len() {
            for flip in 1..=255u8 {
                let mut bad = good.clone();
                bad[i] ^= flip;
                assert_eq!(
                    decode(&mut Decoder::new(), &bad),
                    [],
                    "byte {i} ^ {flip:#x}"
                );
            }
        }
    }

    #[test]
    fn a_frame_cut_short_does_not_swallow_the_next() {
        // What happens when a head is plugged in partway through a frame,
        // including cuts just after a payload byte equal to the sync byte.
        let message = Message::Head {
            id: 0xA5,
            buttons: 0x01A5_01A5,
        };
        let good = frame(message);
        for cut in 1..good.len() {
            for part in [&good[..cut], &good[cut..]] {
                let bytes = [part, &good[..]].concat();
                assert_eq!(decode(&mut Decoder::new(), &bytes), [message], "cut {cut}");
            }
        }
    }

    #[test]
    fn line_noise_never_fills_the_buffer() {
        // Would index out of bounds, and halt the base, if a frame could be
        // left pending with no room for its next byte.
        let mut decoder = Decoder::new();
        let mut x = 1u32;
        for _ in 0..200_000 {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            // Bias toward sync and kind bytes, to reach the deeper states.
            let byte = [SYNC, KIND_HEAD, KIND_BASE, (x >> 24) as u8][(x >> 16) as usize & 3];
            decoder.push(byte);
        }
        decode(&mut decoder, &[0; MAX_FRAME]);
        assert_eq!(decode(&mut decoder, &frame(HEAD)), [HEAD]);
    }

    #[test]
    fn crc_matches_the_published_check_value() {
        // Base and head may be flashed from different builds, so the CRC
        // must be the documented one, not merely consistent with itself.
        assert_eq!(crc16(b"123456789"), 0x29B1);
    }
}
