//! Moving around a large diagram by holding the left button and dragging, as on a map.

use gpui::{Pixels, Point, ScrollHandle, point, px};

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
