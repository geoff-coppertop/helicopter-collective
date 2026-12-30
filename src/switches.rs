//! Debounces the collective head's switches and numbers them as buttons.
//!
//! Button n + 1 on the PC is switch n here, wired from GPIO n + 2 to ground:
//!
//! Left, right, up and down are as seen from the seat.
//!
//! | Switches | Function                                        |
//! |----------|-------------------------------------------------|
//! | 0-4      | Left thumb hat: up, down, left, right, press    |
//! | 5-9      | Right thumb hat: up, down, left, right, press   |
//! | 10-12    | Push buttons, left to right                     |
//! | 13-15    | Two-position toggles, left to right             |
//! | 16-19    | Left rocker up, down; right rocker up, down     |

/// Switches fitted to this head.
pub const SWITCH_COUNT: usize = 20;

/// Both hats pressed in together: the gesture that starts and ends
/// calibration.
pub const CALIBRATE_CHORD: u32 = (1 << 4) | (1 << 9);

/// Samples of the switches per second.
pub const SAMPLE_HZ: u64 = 1000;

/// Samples a switch must hold its new state before it counts.
const DEBOUNCE_SAMPLES: u8 = 5;

pub struct Debouncer {
    stable: u32,
    held: [u8; 32],
}

impl Default for Debouncer {
    fn default() -> Self {
        Self::new()
    }
}

impl Debouncer {
    pub const fn new() -> Self {
        Self {
            stable: 0,
            held: [0; 32],
        }
    }

    /// Takes one sample, a bit set for each closed switch, and returns the
    /// debounced state in the same form.
    pub fn sample(&mut self, closed: u32) -> u32 {
        for (i, held) in self.held.iter_mut().enumerate() {
            if (closed ^ self.stable) & (1 << i) == 0 {
                *held = 0;
            } else {
                *held += 1;
                if *held >= DEBOUNCE_SAMPLES {
                    self.stable ^= 1 << i;
                    *held = 0;
                }
            }
        }
        self.stable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hold(d: &mut Debouncer, closed: u32, samples: u8) -> u32 {
        (0..samples).fold(0, |_, _| d.sample(closed))
    }

    #[test]
    fn contact_bounce_makes_no_press_or_release() {
        let mut d = Debouncer::new();
        for _ in 0..20 {
            assert_eq!(hold(&mut d, 1 << 7, DEBOUNCE_SAMPLES - 1), 0);
            assert_eq!(hold(&mut d, 0, 1), 0);
        }
        assert_eq!(hold(&mut d, 1 << 7, DEBOUNCE_SAMPLES), 1 << 7);
        for _ in 0..20 {
            assert_eq!(hold(&mut d, 0, DEBOUNCE_SAMPLES - 1), 1 << 7);
            assert_eq!(hold(&mut d, 1 << 7, 1), 1 << 7);
        }
    }

    #[test]
    fn a_bouncing_switch_does_not_delay_its_neighbour() {
        let mut d = Debouncer::new();
        let mut last = 0;
        for i in 0..DEBOUNCE_SAMPLES as u32 {
            last = d.sample((1 << 3) | ((i & 1) << 4));
        }
        assert_eq!(last, 1 << 3);
    }
}
