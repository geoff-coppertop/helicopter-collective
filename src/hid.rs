//! USB HID report descriptor and the matching report layout.

/// Two 16-bit axes, then 32 buttons.
pub const REPORT_LEN: usize = 8;

/// A joystick with collective on Z and throttle on Slider. Rz and X/Y are
/// avoided because games tend to bind those to pedals and cyclic by default.
/// All 32 buttons are declared, whichever head is fitted, so that swapping
/// heads doesn't change the device the PC sees.
#[rustfmt::skip]
pub const REPORT_DESCRIPTOR: &[u8] = &[
    0x05, 0x01,                     // Usage Page (Generic Desktop)
    0x09, 0x04,                     // Usage (Joystick)
    0xA1, 0x01,                     // Collection (Application)
    0x09, 0x32,                     //   Usage (Z): collective
    0x09, 0x36,                     //   Usage (Slider): throttle
    0x15, 0x00,                     //   Logical Minimum (0)
    0x27, 0xFF, 0xFF, 0x00, 0x00,   //   Logical Maximum (65535)
    0x75, 0x10,                     //   Report Size (16)
    0x95, 0x02,                     //   Report Count (2)
    0x81, 0x02,                     //   Input (Data, Variable, Absolute)
    0x05, 0x09,                     //   Usage Page (Button)
    0x19, 0x01,                     //   Usage Minimum (1)
    0x29, 0x20,                     //   Usage Maximum (32)
    0x25, 0x01,                     //   Logical Maximum (1)
    0x75, 0x01,                     //   Report Size (1)
    0x95, 0x20,                     //   Report Count (32)
    0x81, 0x02,                     //   Input (Data, Variable, Absolute)
    0xC0,                           // End Collection
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Report {
    pub collective: u16,
    pub throttle: u16,
    pub buttons: u32,
}

impl Report {
    pub fn to_bytes(self) -> [u8; REPORT_LEN] {
        let mut out = [0; REPORT_LEN];
        out[..2].copy_from_slice(&self.collective.to_le_bytes());
        out[2..4].copy_from_slice(&self.throttle.to_le_bytes());
        out[4..].copy_from_slice(&self.buttons.to_le_bytes());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_describes_exactly_one_report() {
        // A mismatch makes the host reject or misread every report, which
        // only shows up on hardware. Walks the short items and totals the
        // Input fields.
        let (mut i, mut size, mut count, mut bits, mut depth) = (0, 0, 0, 0, 0);
        while i < REPORT_DESCRIPTOR.len() {
            let prefix = REPORT_DESCRIPTOR[i];
            let len = [0, 1, 2, 4][(prefix & 3) as usize];
            let data = &REPORT_DESCRIPTOR[i + 1..i + 1 + len];
            match prefix & 0xFC {
                0x74 => size = data[0] as usize,
                0x94 => count = data[0] as usize,
                0x80 => bits += size * count,
                0xA0 => depth += 1,
                0xC0 => depth -= 1,
                _ => {}
            }
            i += 1 + len;
        }
        assert_eq!(bits, REPORT_LEN * 8);
        assert_eq!(depth, 0);
    }

    #[test]
    fn report_is_little_endian_in_descriptor_order() {
        let report = Report {
            collective: 0x1234,
            throttle: 0xABCD,
            buttons: 0x0800_0001,
        };
        assert_eq!(
            report.to_bytes(),
            [0x34, 0x12, 0xCD, 0xAB, 0x01, 0x00, 0x00, 0x08]
        );
    }
}
