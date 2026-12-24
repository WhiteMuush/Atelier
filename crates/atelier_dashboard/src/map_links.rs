//! The links of the map: the curves between its zones and its cards, and the dots that run
//! along them.

use gpui::{Bounds, Hsla, PathBuilder, Pixels, Point, Window, point, px, quad, size};

use crate::{
    map::{Map, Rect},
    map_view::METRICS,
    motion,
    pipeline_view::bezier,
};

type Curve = (Point<Pixels>, Point<Pixels>, Point<Pixels>, Point<Pixels>);
/// A curve, and how far its dot is, from 0 to 1.
pub type Link = (Curve, f32);

/// What the links are computed from, for one frame.
pub struct Links<'a> {
    pub map: &'a Map,
    pub rects: &'a [Rect],
    pub width: f32,
    pub zoom: f32,
    /// Seconds since the map was opened.
    pub elapsed: f32,
}

fn corner(rect: Rect, fx: f32, fy: f32) -> Point<Pixels> {
    point(px(rect.x + rect.w * fx), px(rect.y + rect.h * fy))
}

/// From left to right, `down` from the top of each side.
fn across(from: Rect, to: Rect, down: f32) -> Curve {
    let start = point(px(from.x + from.w), px(from.y + down.min(from.h)));
    let end = point(px(to.x), px(to.y + down.min(to.h)));
    let bend = px((to.x - from.x - from.w).max(0.) * 0.5);
    (
        start,
        start + point(bend, px(0.)),
        end - point(bend, px(0.)),
        end,
    )
}

/// Where the link to `index` leaves the side it shares with those to `of`, sorted by `key`.
fn spread(index: usize, of: &[usize], key: &dyn Fn(usize) -> f32) -> f32 {
    let mut sorted = of.to_vec();
    sorted.sort_by(|a, b| key(*a).total_cmp(&key(*b)));
    let position = sorted.iter().position(|&other| other == index).unwrap_or(0);
    (position as f32 + 1.) / (sorted.len() as f32 + 1.)
}

impl Links<'_> {
    fn header_middle(&self) -> f32 {
        METRICS.header * self.zoom * 0.5
    }

    fn between(&self, from: Rect, to: Rect, out_at: f32, in_at: f32) -> Curve {
        if to.y >= from.y + from.h {
            let (start, end) = (corner(from, out_at, 1.), corner(to, in_at, 0.));
            let bend = px(((to.y - from.y - from.h) * 0.5).max(24.));
            (
                start,
                start + point(px(0.), bend),
                end - point(px(0.), bend),
                end,
            )
        } else if from.y >= to.y + to.h {
            let (start, end) = (corner(from, out_at, 0.), corner(to, in_at, 1.));
            let bend = px(((from.y - to.y - to.h) * 0.5).max(24.));
            (
                start,
                start - point(px(0.), bend),
                end + point(px(0.), bend),
                end,
            )
        } else if to.x >= from.x + from.w
            && to.x - from.x - from.w <= METRICS.zone_gap * self.zoom * 1.7
        {
            across(from, to, self.header_middle())
        } else {
            let (start, end) = (corner(from, out_at, 0.), corner(to, in_at, 0.));
            // The farther, the higher: arcs over the same row stay apart.
            let distance = ((to.x - from.x).abs() / self.width.max(1.)).min(1.);
            let arc = METRICS.arc_room * self.zoom * (0.45 + 0.75 * distance);
            let arc = px(arc + (from.y - to.y).max(0.));
            (
                start,
                start - point(px(0.), arc),
                end - point(px(0.), arc),
                end,
            )
        }
    }

    /// Between zones: one arrow per pair, leaving under the source and landing on top of
    /// the target, or arching over the row when both sit side by side.
    pub fn between_zones(&self) -> Vec<Link> {
        let (map, rects) = (self.map, self.rects);
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        for &(from, to) in &map.edges {
            let pair = (map.root_of(from), map.root_of(to));
            if pair.0 != pair.1 && !pairs.contains(&pair) {
                pairs.push(pair);
            }
        }
        pairs
            .iter()
            .enumerate()
            .map(|(edge_index, &(from, to))| {
                let outgoing: Vec<usize> = pairs
                    .iter()
                    .filter(|pair| pair.0 == from)
                    .map(|pair| pair.1)
                    .collect();
                let incoming: Vec<usize> = pairs
                    .iter()
                    .filter(|pair| pair.1 == to)
                    .map(|pair| pair.0)
                    .collect();
                let x_of = |index: usize| rects[index].x;
                let curve = self.between(
                    rects[from],
                    rects[to],
                    spread(to, &outgoing, &x_of),
                    spread(from, &incoming, &x_of),
                );
                let period = 2.8;
                let offset = (edge_index % 4) as f32 * (period / 4.);
                (
                    curve,
                    motion::ease_in_out_sine(((self.elapsed + offset) % period) / period),
                )
            })
            .collect()
    }

    /// From the header of a step to the header of the next one, in turn.
    pub fn between_steps(&self) -> Vec<Link> {
        let (map, rects) = (self.map, self.rects);
        let steps: Vec<(usize, usize)> = map
            .edges
            .iter()
            .copied()
            .filter(|&(from, to)| map.nodes[from].step && map.nodes[to].step)
            .collect();
        let turn = (self.elapsed * 1.2) % (steps.len() as f32 + 1.);
        steps
            .iter()
            .enumerate()
            .map(|(index, &(from, to))| {
                (
                    across(rects[from], rects[to], self.header_middle()),
                    motion::ease_in_out_sine((turn - index as f32).clamp(0., 1.)),
                )
            })
            .collect()
    }

    /// Between the cards of two steps in a row: who talks to whom.
    pub fn between_cards(&self) -> Vec<Link> {
        let (map, rects) = (self.map, self.rects);
        let in_step = |index: usize| {
            let parent = map.nodes[index].parent;
            !map.nodes[index].zone && parent.is_some_and(|parent| map.nodes[parent].step)
        };
        let reach = (METRICS.zone_gap * 1.6 + METRICS.gap * 2.) * self.zoom + 1.;
        map.edges
            .iter()
            .filter(|&&(from, to)| in_step(from) && in_step(to))
            .map(|&(from, to)| (rects[from], rects[to]))
            .filter(|(from, to)| {
                let distance = to.x - from.x - from.w;
                (0. ..=reach).contains(&distance)
            })
            .enumerate()
            .map(|(index, (from, to))| {
                let phase = (self.elapsed * 0.4 + index as f32 * 0.17) % 1.;
                (
                    across(from, to, from.h * 0.5),
                    motion::ease_in_out_sine(phase),
                )
            })
            .collect()
    }

    /// The links of one card, for the card under the mouse.
    pub fn of_card(&self, card: usize) -> Vec<Link> {
        let (map, rects) = (self.map, self.rects);
        map.edges
            .iter()
            .filter(|(from, to)| *from == card || *to == card)
            .map(|&(from, to)| {
                let period = 1.6;
                let (source, target) = (rects[from], rects[to]);
                let same_chain =
                    map.root_of(from) == map.root_of(to) && target.x >= source.x + source.w;
                (
                    if same_chain {
                        across(source, target, source.h * 0.5)
                    } else {
                        self.between(source, target, 0.5, 0.5)
                    },
                    motion::ease_in_out_sine((self.elapsed % period) / period),
                )
            })
            .collect()
    }
}

/// `reveal` goes from 0 to 1 while the links are drawn for the first time.
pub fn paint(
    links: &[Link],
    reveal: f32,
    color: Hsla,
    thickness: f32,
    origin: Point<Pixels>,
    window: &mut Window,
) {
    for ((start, control_a, control_b, end), progress) in links {
        let (start, control_a, control_b, end) = (
            *start + origin,
            *control_a + origin,
            *control_b + origin,
            *end + origin,
        );
        let mut builder = PathBuilder::stroke(px(thickness));
        builder.move_to(start);
        let steps = 28;
        let drawn = (steps as f32 * motion::ease_out_cubic(reveal)).ceil() as usize;
        for step in 1..=drawn {
            builder.line_to(bezier(
                start,
                control_a,
                control_b,
                end,
                step as f32 / steps as f32,
            ));
        }
        if drawn > 0
            && let Ok(path) = builder.build()
        {
            window.paint_path(path, color.opacity(0.35 + 0.65 * reveal));
        }
        if reveal >= 1. {
            for (at, radius) in [
                (bezier(start, control_a, control_b, end, *progress), 2.),
                (end, 2.5),
            ] {
                let radius = px(radius);
                let dot = Bounds::new(at - point(radius, radius), size(radius * 2., radius * 2.));
                window.paint_quad(quad(dot, radius, color, px(0.), color, Default::default()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::{self, Input, Status};

    #[test]
    fn links_zones_once_and_cards_one_by_one() {
        let container = |name: &str| (name.into(), "running".into(), "Up".into(), "shop:1".into());
        let map = map::build(Input {
            root_name: "shop".into(),
            dockerfile: Some("FROM node:22\nUSER node\n".into()),
            dockerignore: true,
            containers: vec![container("web"), container("worker")],
            ..Input::default()
        });
        let (rects, width, _) = map.layout(METRICS);
        let links = Links {
            map: &map,
            rects: &rects,
            width,
            zoom: 1.,
            elapsed: 3.3,
        };
        let image = map
            .nodes
            .iter()
            .position(|node| !node.zone && node.status == Status::Ok)
            .expect("the image has a card");
        assert_eq!(map.edges.len(), 2);
        assert_eq!(links.between_zones().len(), 1);
        assert_eq!(links.of_card(image).len(), 2);
        assert!(links.between_steps().is_empty());
        for (_, progress) in links.between_zones().iter().chain(&links.of_card(image)) {
            assert!((0. ..=1.).contains(progress));
        }
    }

    #[test]
    fn spreads_the_links_that_share_a_side() {
        let x_of = |index: usize| [30., 10., 20.][index];
        assert_eq!(spread(1, &[0, 1, 2], &x_of), 0.25);
        assert_eq!(spread(2, &[0, 1, 2], &x_of), 0.5);
        assert_eq!(spread(0, &[0, 1, 2], &x_of), 0.75);
    }
}
