//! Timing of the launcher animations. Closing replays the opening timeline backwards.

use std::time::Duration;

pub const CAPSULE_MS: f32 = 480.0;
pub const ITEM_MS: f32 = 500.0;
pub const ITEM_STAGGER_MS: f32 = 40.0;
pub const BOB_PERIOD: Duration = Duration::from_millis(3200);
pub const BOB_HEIGHT: f32 = 4.0;

/// Overshoots past 1 before settling, like a spring.
pub fn back_out(t: f32) -> f32 {
    const OVERSHOOT: f32 = 1.70158;
    let u = t - 1.0;
    1.0 + (OVERSHOOT + 1.0) * u * u * u + OVERSHOOT * u * u
}

/// Length of the whole opening for `items` entries.
pub fn total_ms(items: usize) -> f32 {
    if items == 0 {
        return CAPSULE_MS;
    }
    let last_item_end = (items - 1) as f32 * ITEM_STAGGER_MS + ITEM_MS;
    last_item_end.max(CAPSULE_MS)
}

/// Eased progress of one part of the timeline, given the animation's linear `delta`.
/// `start_ms` and `length_ms` place the part in the opening; `closing` plays it backwards.
pub fn progress(delta: f32, start_ms: f32, length_ms: f32, total_ms: f32, closing: bool) -> f32 {
    let elapsed = if closing { 1.0 - delta } else { delta } * total_ms;
    let local = ((elapsed - start_ms) / length_ms).clamp(0.0, 1.0);
    back_out(local)
}

/// Upward offset of the floating button, from 0 to `BOB_HEIGHT`, over one period.
pub fn bob(delta: f32) -> f32 {
    BOB_HEIGHT * (0.5 - 0.5 * (delta * std::f32::consts::TAU).cos())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_out_starts_at_zero_ends_at_one_and_overshoots() {
        assert_eq!(back_out(0.0), 0.0);
        assert!((back_out(1.0) - 1.0).abs() < 1e-6);
        assert!((0..100).any(|i| back_out(i as f32 / 100.0) > 1.0));
    }

    #[test]
    fn total_covers_the_last_staggered_item() {
        assert_eq!(total_ms(7), 6.0 * ITEM_STAGGER_MS + ITEM_MS);
        assert_eq!(total_ms(0), CAPSULE_MS);
    }

    #[test]
    fn closing_is_the_opening_played_backwards() {
        let total = total_ms(7);
        for i in 0..=20 {
            let delta = i as f32 / 20.0;
            let opening = progress(delta, 80.0, ITEM_MS, total, false);
            let closing = progress(1.0 - delta, 80.0, ITEM_MS, total, true);
            assert!((opening - closing).abs() < 1e-6, "at {delta}");
        }
    }

    #[test]
    fn parts_wait_for_their_start_and_rest_after_their_end() {
        let total = total_ms(7);
        assert_eq!(progress(0.0, 80.0, ITEM_MS, total, false), 0.0);
        assert!((progress(1.0, 80.0, ITEM_MS, total, false) - 1.0).abs() < 1e-6);
        assert_eq!(progress(1.0, 80.0, ITEM_MS, total, true), 0.0);
    }

    #[test]
    fn bob_rises_then_returns() {
        assert!(bob(0.0).abs() < 1e-6);
        assert!((bob(0.5) - BOB_HEIGHT).abs() < 1e-4);
        assert!(bob(1.0).abs() < 1e-4);
    }
}
