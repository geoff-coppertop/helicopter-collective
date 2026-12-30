//! Learning each axis's travel, and the flash record that keeps it.

use crate::axis::{AxisCal, wrap_deg};

/// Follows one axis through a calibration sweep.
///
/// The sweep starts with the axis at its zero end (collective down, throttle
/// at idle). That is what fixes the direction: whichever way it then travels
/// further is the positive way.
#[derive(Debug, Clone, Copy)]
pub struct Sweep {
    start_deg: f32,
    last_deg: f32,
    /// Unwrapped travel from the start, and its extremes so far.
    travel: f32,
    min: f32,
    max: f32,
}

impl Sweep {
    pub fn new(start_deg: f32) -> Self {
        Self {
            start_deg,
            last_deg: start_deg,
            travel: 0.0,
            min: 0.0,
            max: 0.0,
        }
    }

    pub fn update(&mut self, angle_deg: f32) {
        self.travel += wrap_deg(angle_deg - self.last_deg);
        self.last_deg = angle_deg;
        self.min = self.min.min(self.travel);
        self.max = self.max.max(self.travel);
    }

    /// The learned calibration, or `None` if the axis wasn't swept through a
    /// plausible range. Zero is the end of travel nearest the start, so a
    /// lever resting a little off its stop still calibrates to the stop.
    pub fn finish(&self) -> Option<AxisCal> {
        let (zero, far) = if self.max >= -self.min {
            (self.min, self.max)
        } else {
            (self.max, self.min)
        };
        let cal = AxisCal {
            start_deg: wrap_deg(self.start_deg + zero),
            span_deg: far - zero,
        };
        cal.is_valid().then_some(cal)
    }
}

/// Everything kept across power cycles.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Calibration {
    pub collective: AxisCal,
    pub throttle: AxisCal,
}

/// Bump this if the record's layout changes, so old records are ignored
/// instead of misread.
const MAGIC: [u8; 4] = *b"HCC1";

/// Magic, four little-endian f32s, CRC-32 of everything before it.
pub const RECORD_LEN: usize = 24;

impl Calibration {
    pub fn to_record(&self) -> [u8; RECORD_LEN] {
        let mut out = [0; RECORD_LEN];
        out[..4].copy_from_slice(&MAGIC);
        let fields = [
            self.collective.start_deg,
            self.collective.span_deg,
            self.throttle.start_deg,
            self.throttle.span_deg,
        ];
        for (chunk, field) in out[4..20].chunks_exact_mut(4).zip(fields) {
            chunk.copy_from_slice(&field.to_le_bytes());
        }
        let crc = crc32(&out[..20]);
        out[20..].copy_from_slice(&crc.to_le_bytes());
        out
    }

    /// `None` for blank flash, a record cut short by a power loss, or values
    /// no sweep could have produced.
    pub fn from_record(record: &[u8; RECORD_LEN]) -> Option<Self> {
        let word = |i: usize| [record[i], record[i + 1], record[i + 2], record[i + 3]];
        if word(0) != MAGIC || u32::from_le_bytes(word(20)) != crc32(&record[..20]) {
            return None;
        }
        let field = |i| f32::from_le_bytes(word(i));
        let cal = Self {
            collective: AxisCal {
                start_deg: field(4),
                span_deg: field(8),
            },
            throttle: AxisCal {
                start_deg: field(12),
                span_deg: field(16),
            },
        };
        (cal.collective.is_valid() && cal.throttle.is_valid()).then_some(cal)
    }
}

/// CRC-32 (IEEE 802.3), bitwise: it runs over 20 bytes, so a table isn't
/// worth its kilobyte.
fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sweep(start: f32, stops: &[f32]) -> Option<AxisCal> {
        // Moves in 1-degree steps through each stop, given as unwrapped
        // travel from the start.
        let mut s = Sweep::new(wrap_deg(start));
        let mut at = 0.0f32;
        for &stop in stops {
            while (stop - at).abs() > 0.5 {
                at += (stop - at).signum();
                s.update(wrap_deg(start + at));
            }
        }
        s.finish()
    }

    fn close(cal: Option<AxisCal>, start: f32, span: f32) {
        let cal = cal.expect("sweep should calibrate");
        assert!((cal.start_deg - start).abs() < 0.01, "{cal:?}");
        assert!((cal.span_deg - span).abs() < 0.01, "{cal:?}");
    }

    #[test]
    fn sweep_learns_travel_in_either_direction() {
        close(sweep(10.0, &[30.0, 0.0]), 10.0, 30.0);
        close(sweep(10.0, &[-90.0, 0.0]), 10.0, -90.0);
    }

    #[test]
    fn sweep_across_the_seam_is_unwrapped() {
        close(sweep(170.0, &[90.0, 0.0]), 170.0, 90.0);
    }

    #[test]
    fn starting_just_off_the_stop_still_finds_the_stop() {
        close(sweep(10.0, &[-2.0, 28.0, 0.0]), 8.0, 30.0);
        close(sweep(10.0, &[2.0, -28.0, 0.0]), 12.0, -30.0);
    }

    #[test]
    fn an_axis_that_was_not_swept_is_refused() {
        assert_eq!(sweep(10.0, &[3.0, 0.0]), None);
    }

    const CAL: Calibration = Calibration {
        collective: AxisCal {
            start_deg: 12.5,
            span_deg: -30.0,
        },
        throttle: AxisCal {
            start_deg: -170.0,
            span_deg: 90.0,
        },
    };

    #[test]
    fn record_round_trips() {
        assert_eq!(Calibration::from_record(&CAL.to_record()), Some(CAL));
    }

    #[test]
    fn blank_or_damaged_flash_is_ignored() {
        assert_eq!(Calibration::from_record(&[0xFF; RECORD_LEN]), None);
        let good = CAL.to_record();
        for i in 0..RECORD_LEN {
            let mut bad = good;
            bad[i] ^= 0x10;
            assert_eq!(Calibration::from_record(&bad), None, "byte {i}");
        }
    }

    #[test]
    fn crc_matches_the_published_check_value() {
        // Guards the format: a wrong polynomial would still round-trip here
        // but would orphan every record if it were later corrected.
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}
