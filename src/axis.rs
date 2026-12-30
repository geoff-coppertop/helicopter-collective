//! Turns a magnet angle into a joystick axis position. Pure arithmetic, so
//! it's covered by `cargo test-host`.

/// Full-scale value of a HID axis; the minimum is 0.
pub const AXIS_MAX: u16 = u16::MAX;

/// Smallest magnetic vector accepted as a real magnet, in raw counts. At the
/// ±80 mT range one count is about 2.4 µT, so this is about 5 mT. Well below
/// it the reading is mostly the Earth's field and noise, and its angle is
/// meaningless.
const MIN_FIELD_COUNTS: f32 = 2048.0;

/// Travel accepted from a calibration sweep. Less than the minimum means the
/// axis wasn't really moved; more than the maximum can't be told apart from
/// movement the other way.
pub const MIN_SPAN_DEG: f32 = 10.0;
pub const MAX_SPAN_DEG: f32 = 170.0;

/// Fraction of travel at each end that reads as fully at that end, so that
/// the stops reliably give 0% and 100% despite flex and sensor noise.
const END_DEADZONE: f32 = 0.01;

/// Angle in degrees, in (-180, 180], of the field in the sensor's X/Y plane.
/// `None` if the field is too weak for a magnet to be there, or either
/// channel is clipped at full scale.
pub fn field_angle_deg(x: i16, y: i16) -> Option<f32> {
    let clipped = |v: i16| v == i16::MAX || v == i16::MIN;
    let (xf, yf) = (x as f32, y as f32);
    if clipped(x) || clipped(y) || xf * xf + yf * yf < MIN_FIELD_COUNTS * MIN_FIELD_COUNTS {
        return None;
    }
    Some(libm::atan2f(yf, xf).to_degrees())
}

/// Wraps an angle difference into [-180, 180).
pub fn wrap_deg(deg: f32) -> f32 {
    let mut d = deg;
    while d >= 180.0 {
        d -= 360.0;
    }
    while d < -180.0 {
        d += 360.0;
    }
    d
}

/// Where an axis starts and how far it turns. The sign of `span_deg` carries
/// the direction, so a sensor or magnet fitted either way round works.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxisCal {
    pub start_deg: f32,
    pub span_deg: f32,
}

impl AxisCal {
    /// Rejects spans no real sweep could have produced, including NaN from a
    /// damaged record.
    pub fn is_valid(&self) -> bool {
        self.start_deg.is_finite()
            && self.start_deg.abs() <= 180.0
            && (MIN_SPAN_DEG..=MAX_SPAN_DEG).contains(&self.span_deg.abs())
    }

    /// Degrees moved from the start, positive toward the far stop.
    ///
    /// The wrap point is put opposite the middle of travel, as far as
    /// possible from both stops, so overshooting a stop can't jump to the
    /// other end of the axis.
    pub fn travel_deg(&self, angle_deg: f32) -> f32 {
        let half = self.span_deg / 2.0;
        let travel = wrap_deg(angle_deg - self.start_deg - half) + half;
        if self.span_deg < 0.0 { -travel } else { travel }
    }

    /// Converts travel in degrees to a HID axis value.
    pub fn axis_value(&self, travel_deg: f32) -> u16 {
        let fraction = travel_deg / self.span_deg.abs();
        let scaled = (fraction - END_DEADZONE) / (1.0 - 2.0 * END_DEADZONE);
        (scaled.clamp(0.0, 1.0) * AXIS_MAX as f32 + 0.5) as u16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(cal: AxisCal, angle: f32) -> u16 {
        cal.axis_value(cal.travel_deg(angle))
    }

    #[test]
    fn angle_follows_the_field_round_all_four_quadrants() {
        // Guards against a swapped or sign-flipped atan2 argument.
        for (x, y, want) in [
            (10000, 0, 0.0),
            (0, 10000, 90.0),
            (-10000, 10000, 135.0),
            (0, -10000, -90.0),
        ] {
            assert!((field_angle_deg(x, y).unwrap() - want).abs() < 0.01);
        }
    }

    #[test]
    fn missing_magnet_and_clipped_field_give_no_angle() {
        assert_eq!(field_angle_deg(60, -40), None);
        assert_eq!(field_angle_deg(i16::MAX, 100), None);
        assert_eq!(field_angle_deg(100, i16::MIN), None);
    }

    #[test]
    fn ends_and_middle_of_travel_map_to_the_axis_range() {
        let cal = AxisCal {
            start_deg: 20.0,
            span_deg: 30.0,
        };
        assert_eq!(value(cal, 20.0), 0);
        assert_eq!(value(cal, 50.0), AXIS_MAX);
        assert!((value(cal, 35.0) as i32 - 32768).abs() <= 1);
    }

    #[test]
    fn negative_span_reverses_the_axis() {
        let cal = AxisCal {
            start_deg: 50.0,
            span_deg: -30.0,
        };
        assert_eq!(value(cal, 50.0), 0);
        assert_eq!(value(cal, 20.0), AXIS_MAX);
    }

    #[test]
    fn travel_across_the_180_degree_seam_is_continuous() {
        // The magnet can be glued in at any angle, so travel may cross the
        // point where atan2 jumps from +180 to -180.
        for cal in [
            AxisCal {
                start_deg: 170.0,
                span_deg: 90.0,
            },
            AxisCal {
                start_deg: -100.0,
                span_deg: -90.0,
            },
        ] {
            let mut last = 0;
            for step in 0..=90 {
                let angle = wrap_deg(cal.start_deg + cal.span_deg.signum() * step as f32);
                let now = value(cal, angle);
                assert!(now >= last, "axis went backwards at {step} degrees");
                last = now;
            }
            assert_eq!(last, AXIS_MAX);
        }
    }

    #[test]
    fn overshooting_a_stop_holds_that_end() {
        // Leaning on a stop flexes past the calibrated end. Jumping to the
        // opposite end would drop full collective to zero.
        for span in [170.0, -170.0, 30.0, -30.0] {
            let cal = AxisCal {
                start_deg: 0.0,
                span_deg: span,
            };
            let s = span.signum();
            assert_eq!(value(cal, -4.0 * s), 0);
            assert_eq!(value(cal, wrap_deg(span + 4.0 * s)), AXIS_MAX);
        }
    }

    #[test]
    fn implausible_calibrations_are_rejected() {
        let cal = |start_deg, span_deg| {
            AxisCal {
                start_deg,
                span_deg,
            }
            .is_valid()
        };
        assert!(cal(-180.0, 90.0));
        assert!(!cal(0.0, 5.0));
        assert!(!cal(0.0, 175.0));
        assert!(!cal(0.0, f32::NAN));
        assert!(!cal(f32::NAN, 30.0));
    }
}
