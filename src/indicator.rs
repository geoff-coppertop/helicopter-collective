//! What the status LEDs show. The base decides; the head shows the same, so
//! it can be seen with the base's lid on.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Status {
    Ready = 0,
    Uncalibrated = 1,
    Calibrating = 2,
    SensorFault = 3,
}

impl Status {
    pub fn from_byte(byte: u8) -> Option<Self> {
        [
            Self::Ready,
            Self::Uncalibrated,
            Self::Calibrating,
            Self::SensorFault,
        ]
        .into_iter()
        .find(|status| *status as u8 == byte)
    }

    /// Whether the LED is lit at this time.
    pub fn is_lit(self, now_ms: u64) -> bool {
        match self {
            Self::Ready => true,
            Self::Uncalibrated => now_ms % 1000 < 500,
            Self::Calibrating => now_ms % 200 < 100,
            Self::SensorFault => now_ms % 2000 < 50,
        }
    }
}
