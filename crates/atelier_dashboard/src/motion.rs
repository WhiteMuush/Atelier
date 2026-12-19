//! Timing of the launcher and pipeline animations, after the usual motion design rules:
//! entrances ride a damped spring (overshoot, then settle), exits are shorter and accelerate
//! away without bouncing, children follow their container with a small delay and a stagger,
//! and exits run in reverse order (last in, first out). Opacity settles faster than position,
//! so the bounce reads as motion, not as flicker.

use std::time::Duration;

pub const CAPSULE_MS: f32 = 560.0;
pub const ITEM_MS: f32 = 640.0;
/// The items start once the capsule is under way (overlapping action).
pub const ITEM_DELAY_MS: f32 = 70.0;
pub const ITEM_STAGGER_MS: f32 = 35.0;
pub const EXIT_CAPSULE_MS: f32 = 200.0;
pub const EXIT_ITEM_MS: f32 = 170.0;
pub const EXIT_STAGGER_MS: f32 = 18.0;
pub const BOB_PERIOD: Duration = Duration::from_millis(3200);
pub const BOB_HEIGHT: f32 = 4.0;

/// Damping ratio of the entrance spring: under 1 it overshoots; 0.5 gives one clear bounce
/// (about 16 %) and a small rebound.
const DAMPING: f32 = 0.5;
/// `damping * omega`: the envelope `e^(-6.9 t)` is under 0.1 % at `t = 1`, so the spring has
/// settled by the end of its part of the timeline.
const DECAY: f32 = 6.9;

/// A critically under-damped spring from 0 to 1 over `t` in `[0, 1]`.
pub fn spring(t: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let omega = DECAY / DAMPING;
    let omega_d = omega * (1.0 - DAMPING * DAMPING).sqrt();
    let envelope = (-DECAY * t).exp();
    1.0 - envelope * ((omega_d * t).cos() + DECAY / omega_d * (omega_d * t).sin())
}

pub fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

pub fn ease_in_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * t
}

pub fn ease_in_out_sine(t: f32) -> f32 {
    0.5 - 0.5 * (t.clamp(0.0, 1.0) * std::f32::consts::PI).cos()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Capsule,
    Item { index: usize, count: usize },
}

/// Where a part is: `position` goes from 0 (hidden) to 1 (in place) and may overshoot;
/// `opacity` stays within `[0, 1]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub position: f32,
    pub opacity: f32,
}

/// `(start, length)` of a part in milliseconds.
fn slot(part: Part, items: usize, closing: bool) -> (f32, f32) {
    match (part, closing) {
        (Part::Capsule, false) => (0.0, CAPSULE_MS),
        (Part::Item { index, .. }, false) => {
            (ITEM_DELAY_MS + index as f32 * ITEM_STAGGER_MS, ITEM_MS)
        }
        (Part::Item { index, count }, true) => {
            let reversed = count.saturating_sub(1).saturating_sub(index);
            (reversed as f32 * EXIT_STAGGER_MS, EXIT_ITEM_MS)
        }
        // The capsule leaves once its items are half gone.
        (Part::Capsule, true) => (items_exit_ms(items) * 0.5, EXIT_CAPSULE_MS),
    }
}

fn items_exit_ms(count: usize) -> f32 {
    if count == 0 {
        0.0
    } else {
        (count - 1) as f32 * EXIT_STAGGER_MS + EXIT_ITEM_MS
    }
}

/// Length of the whole opening, or closing, for `items` entries.
pub fn total_ms(items: usize, closing: bool) -> f32 {
    if closing {
        return items_exit_ms(items) * 0.5 + EXIT_CAPSULE_MS;
    }
    if items == 0 {
        return CAPSULE_MS;
    }
    let last_item_end = ITEM_DELAY_MS + (items - 1) as f32 * ITEM_STAGGER_MS + ITEM_MS;
    last_item_end.max(CAPSULE_MS)
}

/// The frame of `part`, given the animation's linear `delta` over `total_ms(items, closing)`.
pub fn frame(delta: f32, part: Part, items: usize, closing: bool) -> Frame {
    let total = total_ms(items, closing);
    let (start, length) = slot(part, items, closing);
    let local = ((delta * total - start) / length).clamp(0.0, 1.0);
    if closing {
        let gone = ease_in_cubic(local);
        Frame {
            position: 1.0 - gone,
            opacity: 1.0 - gone,
        }
    } else {
        Frame {
            position: spring(local),
            // Fully opaque by 40 % of the part, before the first overshoot peaks.
            opacity: ease_out_cubic(local / 0.4),
        }
    }
}

/// Upward offset of the floating button, from 0 to `BOB_HEIGHT`, over one period.
pub fn bob(delta: f32) -> f32 {
    BOB_HEIGHT
        * ease_in_out_sine(if delta < 0.5 {
            delta * 2.0
        } else {
            2.0 - delta * 2.0
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_overshoots_once_then_settles() {
        assert_eq!(spring(0.0), 0.0);
        assert_eq!(spring(1.0), 1.0);
        let samples: Vec<f32> = (0..=200).map(|i| spring(i as f32 / 200.0)).collect();
        let peak = samples.iter().cloned().fold(0.0, f32::max);
        assert!(peak > 1.1 && peak < 1.25, "peak {peak}");
        assert!((samples[199] - 1.0).abs() < 0.005);
        // Continuous: no jump between two frames at 200 Hz.
        assert!(samples.windows(2).all(|w| (w[1] - w[0]).abs() < 0.08));
    }

    #[test]
    fn exits_are_shorter_than_entrances() {
        for items in [0, 1, 7] {
            assert!(total_ms(items, true) < total_ms(items, false) * 0.6);
        }
        assert_eq!(
            total_ms(7, false),
            ITEM_DELAY_MS + 6.0 * ITEM_STAGGER_MS + ITEM_MS
        );
    }

    #[test]
    fn entrance_starts_hidden_and_ends_in_place() {
        for part in [Part::Capsule, Part::Item { index: 3, count: 7 }] {
            let start = frame(0.0, part, 7, false);
            let end = frame(1.0, part, 7, false);
            assert_eq!((start.position, start.opacity), (0.0, 0.0));
            assert_eq!((end.position, end.opacity), (1.0, 1.0));
        }
    }

    #[test]
    fn exit_runs_last_in_first_out_and_never_bounces() {
        let first = Part::Item { index: 0, count: 7 };
        let last = Part::Item { index: 6, count: 7 };
        let early = 0.2;
        assert!(frame(early, last, 7, true).position < frame(early, first, 7, true).position);
        for i in 0..=50 {
            let delta = i as f32 / 50.0;
            for part in [first, last, Part::Capsule] {
                let frame = frame(delta, part, 7, true);
                assert!((0.0..=1.0).contains(&frame.position));
            }
        }
        assert_eq!(frame(1.0, Part::Capsule, 7, true).opacity, 0.0);
    }

    #[test]
    fn opacity_never_leaves_its_range() {
        for i in 0..=100 {
            let opacity = frame(
                i as f32 / 100.0,
                Part::Item { index: 2, count: 4 },
                4,
                false,
            )
            .opacity;
            assert!((0.0..=1.0).contains(&opacity));
        }
    }

    #[test]
    fn bob_rises_then_returns_smoothly() {
        assert!(bob(0.0).abs() < 1e-6);
        assert!((bob(0.5) - BOB_HEIGHT).abs() < 1e-4);
        assert!(bob(1.0).abs() < 1e-4);
    }
}
