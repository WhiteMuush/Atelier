//! Moving around a large diagram, as on a map: drag with the left button, Ctrl+wheel to zoom.

use gpui::{Pixels, Point, ScrollDelta, ScrollHandle, point, px};

/// Below this distance a press is a click, not a drag.
const THRESHOLD: f32 = 4.;

#[derive(Default)]
pub struct Pan {
    /// Where the press started, and the scroll offset then.
    start: Option<(Point<Pixels>, Point<Pixels>)>,
    moved: bool,
}

/// The scroll offset after dragging by `delta` from `offset`, kept within the content.
/// Offsets are negative: dragging right or down shows what is left or above.
pub fn offset_after(
    offset: Point<Pixels>,
    delta: Point<Pixels>,
    max: Point<Pixels>,
) -> Point<Pixels> {
    let clamp = |value: Pixels, max: Pixels| value.min(px(0.)).max(-max);
    point(
        clamp(offset.x + delta.x, max.x),
        clamp(offset.y + delta.y, max.y),
    )
}

pub const MIN_ZOOM: f32 = 0.5;
pub const MAX_ZOOM: f32 = 2.5;
const ZOOM_STEP: f32 = 1.1;
/// Travel of a touchpad that counts as one notch of a wheel.
const PIXELS_PER_NOTCH: f32 = 40.;

/// The zoom after a wheel or touchpad movement.
pub fn zoom_after(zoom: f32, delta: &ScrollDelta) -> f32 {
    let notches = match delta {
        // Systems send one to several lines per notch: only the direction is the same everywhere.
        ScrollDelta::Lines(lines) if lines.y == 0. => 0.,
        ScrollDelta::Lines(lines) => lines.y.signum(),
        ScrollDelta::Pixels(pixels) => f32::from(pixels.y) / PIXELS_PER_NOTCH,
    };
    (zoom * ZOOM_STEP.powf(notches)).clamp(MIN_ZOOM, MAX_ZOOM)
}

/// The scroll offset that keeps the point under `cursor` in place when the content grows by
/// `ratio`. `cursor` is relative to the top-left corner of the view.
pub fn offset_after_zoom(
    offset: Point<Pixels>,
    cursor: Point<Pixels>,
    ratio: f32,
) -> Point<Pixels> {
    cursor - (cursor - offset) * ratio
}

impl Pan {
    pub fn press(&mut self, position: Point<Pixels>, scroll: &ScrollHandle) {
        self.start = Some((position, scroll.offset()));
        self.moved = false;
    }

    /// Scrolls with the pointer; true when the view moved and needs a redraw.
    pub fn drag(&mut self, position: Point<Pixels>, pressed: bool, scroll: &ScrollHandle) -> bool {
        let Some((start, offset)) = self.start else {
            return false;
        };
        if !pressed {
            self.start = None;
            return false;
        }
        let delta = position - start;
        if !self.moved && f32::from(delta.x.abs() + delta.y.abs()) < THRESHOLD {
            return false;
        }
        self.moved = true;
        scroll.set_offset(offset_after(offset, delta, scroll.max_offset()));
        true
    }

    pub fn release(&mut self) {
        self.start = None;
    }

    pub fn dragging(&self) -> bool {
        self.start.is_some() && self.moved
    }

    /// True once after a drag, so the click that ends it does not select a card.
    pub fn take_drag(&mut self) -> bool {
        std::mem::take(&mut self.moved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wheel_zooms_by_even_steps_within_bounds() {
        let wheel = |lines: f32| ScrollDelta::Lines(point(0., lines));
        assert_eq!(zoom_after(1., &wheel(3.)), zoom_after(1., &wheel(1.)));
        let there_and_back = zoom_after(zoom_after(1., &wheel(1.)), &wheel(-1.));
        assert!((there_and_back - 1.).abs() < 1e-5);
        assert_eq!(zoom_after(MAX_ZOOM, &wheel(1.)), MAX_ZOOM);
        assert_eq!(zoom_after(MIN_ZOOM, &wheel(-1.)), MIN_ZOOM);
        assert_eq!(zoom_after(1.5, &wheel(0.)), 1.5);
    }

    #[test]
    fn zooming_keeps_the_point_under_the_cursor() {
        let (offset, cursor) = (point(px(-100.), px(-40.)), point(px(300.), px(200.)));
        let (before, after) = (1., 1.5);
        let moved = offset_after_zoom(offset, cursor, after / before);
        let content = |offset: Point<Pixels>, zoom: f32| (cursor - offset) * (1. / zoom);
        let (old, new) = (content(offset, before), content(moved, after));
        assert!(f32::from((old.x - new.x).abs()) < 0.01);
        assert!(f32::from((old.y - new.y).abs()) < 0.01);
        assert_eq!(offset_after_zoom(offset, cursor, 1.), offset);
    }

    #[test]
    fn dragging_moves_the_view_within_its_content() {
        let max = point(px(500.), px(300.));
        let moved = offset_after(point(px(-100.), px(-100.)), point(px(40.), px(-30.)), max);
        assert_eq!(moved, point(px(-60.), px(-130.)));
        // Past the edges the view stops at the content.
        let left = offset_after(point(px(-10.), px(0.)), point(px(80.), px(50.)), max);
        assert_eq!(left, point(px(0.), px(0.)));
        let right = offset_after(point(px(-480.), px(-290.)), point(px(-80.), px(-50.)), max);
        assert_eq!(right, point(px(-500.), px(-300.)));
    }
}
