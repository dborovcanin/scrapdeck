//! Links drawn as curves between the facing sides of two blocks, like a canvas of index cards:
//! each leaves one block straight out of a side and bends into the side of the other.

use super::card_bounds;
use crate::store::Space;
use gpui::{Bounds, PathBuilder, Pixels, Point, point, px, size};
use std::collections::HashMap;
use uuid::Uuid;

/// Links sharing a side are spread this far apart at most, in canvas units.
const LANE_SPACING: f32 = 14.;
/// Curve samples used to hit-test a link.
const SAMPLES: usize = 24;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

impl Side {
    fn vertical(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }

    pub const ALL: [Self; 4] = [Self::Top, Self::Right, Self::Bottom, Self::Left];

    /// The unit direction pointing out of the block from this side.
    pub fn normal(self) -> Point<f32> {
        match self {
            Self::Left => point(-1., 0.),
            Self::Right => point(1., 0.),
            Self::Top => point(0., -1.),
            Self::Bottom => point(0., 1.),
        }
    }

    /// The middle of this side of `rect`, moved `lane` along it.
    pub fn anchor(self, rect: Bounds<Pixels>, lane: Pixels) -> Point<Pixels> {
        let center = rect.center();
        match self {
            Self::Left => point(rect.left(), center.y + lane),
            Self::Right => point(rect.right(), center.y + lane),
            Self::Top => point(center.x + lane, rect.top()),
            Self::Bottom => point(center.x + lane, rect.bottom()),
        }
    }
}

/// A block's ID and its place and size on the canvas.
type Block = (Uuid, Bounds<Pixels>);

#[derive(Default)]
pub(super) struct RouteCache {
    space: Option<Uuid>,
    blocks: Vec<Block>,
    links: Vec<(Uuid, Uuid)>,
    routes: Vec<Option<Route>>,
}

pub(super) struct Route {
    /// Start, first control point, second control point, and end of the curve.
    pub curve: [Point<Pixels>; 4],
    /// Points along the curve, for hit-testing.
    pub points: Vec<Point<Pixels>>,
    pub label: Point<Pixels>,
    pub bounds: Bounds<Pixels>,
}

impl RouteCache {
    pub fn get(&mut self, space: &Space) -> &[Option<Route>] {
        let blocks = space.cards.iter().map(|card| (card.id, card_bounds(card)));
        let links = space.links.iter().map(|link| (link.source, link.target));
        if self.space != Some(space.id)
            || !blocks.clone().eq(self.blocks.iter().copied())
            || !links.clone().eq(self.links.iter().copied())
        {
            self.space = Some(space.id);
            self.blocks = blocks.collect();
            self.links = links.collect();
            self.routes = route_links(&self.blocks, &self.links);
        }
        &self.routes
    }
}

struct Port {
    link: usize,
    endpoint: usize,
    peer_position: Pixels,
}

fn route_links(blocks: &[Block], links: &[(Uuid, Uuid)]) -> Vec<Option<Route>> {
    let rectangles: HashMap<_, _> = blocks.iter().copied().collect();
    let mut ports: HashMap<(Uuid, Side), Vec<Port>> = HashMap::new();
    let sides: Vec<_> = links
        .iter()
        .enumerate()
        .map(|(index, &(source, target))| {
            let (&from, &to) = (rectangles.get(&source)?, rectangles.get(&target)?);
            if from.origin == to.origin {
                return None;
            }
            let (start, end) = facing_sides(from, to);
            let vertical = start.vertical();
            ports.entry((source, start)).or_default().push(Port {
                link: index,
                endpoint: 0,
                peer_position: along(to.center(), vertical),
            });
            ports.entry((target, end)).or_default().push(Port {
                link: index,
                endpoint: 1,
                peer_position: along(from.center(), vertical),
            });
            Some((start, end))
        })
        .collect();

    let mut lanes = vec![[px(0.); 2]; links.len()];
    for ((key, side), mut entries) in ports {
        entries.sort_unstable_by(|a, b| {
            f32::from(a.peer_position)
                .total_cmp(&f32::from(b.peer_position))
                .then(a.link.cmp(&b.link))
        });
        let block = rectangles[&key];
        let edge = f32::from(if side.vertical() {
            block.size.width
        } else {
            block.size.height
        });
        let spacing = (edge / (entries.len() as f32 + 1.)).min(LANE_SPACING);
        let center = (entries.len() - 1) as f32 / 2.;
        for (slot, port) in entries.into_iter().enumerate() {
            lanes[port.link][port.endpoint] = px((slot as f32 - center) * spacing);
        }
    }

    links
        .iter()
        .zip(sides)
        .zip(lanes)
        .map(|((&(source, target), sides), lanes)| {
            let (start, end) = sides?;
            Some(route(
                start.anchor(rectangles[&source], lanes[0]),
                start,
                end.anchor(rectangles[&target], lanes[1]),
                end,
            ))
        })
        .collect()
}

/// Routes the links of a block being dragged, spreading links that share a side like the canvas
/// does. Bounds are in screen pixels at `zoom`; each peer is `(id, bounds, outgoing)`.
pub(super) fn drag_routes(
    moving: Block,
    peers: &[(Uuid, Bounds<Pixels>, bool)],
    zoom: f32,
) -> Vec<[Point<Pixels>; 4]> {
    let world = |bounds: Bounds<Pixels>| {
        Bounds::new(
            bounds.origin / zoom,
            size(bounds.size.width / zoom, bounds.size.height / zoom),
        )
    };
    let blocks: Vec<_> = std::iter::once(moving)
        .chain(peers.iter().map(|&(id, bounds, _)| (id, bounds)))
        .map(|(id, bounds)| (id, world(bounds)))
        .collect();
    let links: Vec<_> = peers
        .iter()
        .map(|&(peer, _, outgoing)| {
            if outgoing {
                (moving.0, peer)
            } else {
                (peer, moving.0)
            }
        })
        .collect();
    route_links(&blocks, &links)
        .into_iter()
        .flatten()
        .map(|route| route.curve.map(|point| point * zoom))
        .collect()
}

/// The sides two blocks link through: the pair that face each other across the wider gap.
fn facing_sides(from: Bounds<Pixels>, to: Bounds<Pixels>) -> (Side, Side) {
    let delta = to.center() - from.center();
    let horizontal_gap = delta.x.abs() - (from.size.width + to.size.width) / 2.;
    let vertical_gap = delta.y.abs() - (from.size.height + to.size.height) / 2.;
    let vertical = vertical_gap / from.size.height > horizontal_gap / from.size.width;
    let (major, gap) = if vertical {
        (delta.y, vertical_gap)
    } else {
        (delta.x, horizontal_gap)
    };
    let (positive, negative) = if vertical {
        (Side::Bottom, Side::Top)
    } else {
        (Side::Right, Side::Left)
    };
    let (start, end) = if major >= px(0.) {
        (positive, negative)
    } else {
        (negative, positive)
    };
    if gap < px(0.) {
        // Overlapping blocks connect around a shared outside edge.
        (start, start)
    } else {
        (start, end)
    }
}

/// The position along a side: x for a top or bottom side, y for a left or right one.
fn along(point: Point<Pixels>, vertical: bool) -> Pixels {
    if vertical { point.x } else { point.y }
}

/// How far a curve's control points reach out of its sides.
fn reach(start: Point<Pixels>, end: Point<Pixels>) -> Pixels {
    px((distance(start, end) * 0.45).clamp(24., 220.))
}

fn distance(a: Point<Pixels>, b: Point<Pixels>) -> f32 {
    f32::from(a.x - b.x).hypot(f32::from(a.y - b.y))
}

/// The curve from a block's side to the pointer while a new link is being drawn.
pub(super) fn open_curve(
    start: Point<Pixels>,
    side: Side,
    end: Point<Pixels>,
) -> [Point<Pixels>; 4] {
    let normal = side.normal();
    let reach = reach(start, end);
    [
        start,
        start + point(reach * normal.x, reach * normal.y),
        end,
        end,
    ]
}

fn route(start: Point<Pixels>, start_side: Side, end: Point<Pixels>, end_side: Side) -> Route {
    let reach = reach(start, end);
    let out = |side: Side| point(reach * side.normal().x, reach * side.normal().y);
    let curve = [start, start + out(start_side), end + out(end_side), end];
    let points: Vec<_> = (0..=SAMPLES)
        .map(|step| bezier(&curve, step as f32 / SAMPLES as f32))
        .collect();
    let (mut min, mut max) = (curve[0], curve[0]);
    for p in &curve {
        min = point(min.x.min(p.x), min.y.min(p.y));
        max = point(max.x.max(p.x), max.y.max(p.y));
    }
    let margin = px(LANE_SPACING);
    Route {
        label: bezier(&curve, 0.5),
        curve,
        points,
        bounds: Bounds::new(
            min - point(margin, margin),
            size(max.x - min.x + margin * 2., max.y - min.y + margin * 2.),
        ),
    }
}

fn bezier(curve: &[Point<Pixels>; 4], t: f32) -> Point<Pixels> {
    let u = 1. - t;
    curve[0] * (u * u * u)
        + curve[1] * (3. * u * u * t)
        + curve[2] * (3. * u * t * t)
        + curve[3] * (t * t * t)
}

/// Adds a link's curve to `line` and its arrowhead to `heads`, offset by `origin`. `size` is the
/// arrowhead's length in screen pixels.
pub(super) fn append_curve(
    line: &mut PathBuilder,
    heads: &mut PathBuilder,
    curve: &[Point<Pixels>; 4],
    origin: Point<Pixels>,
    size: f32,
) {
    let [start, first, second, end] = curve.map(|point| origin + point);
    line.move_to(start);
    line.cubic_bezier_to(end, first, second);
    // The arrow points along the curve's last stretch.
    let Some(behind) = [second, first, start]
        .into_iter()
        .find(|point| *point != end)
    else {
        return;
    };
    let length = distance(end, behind);
    let direction = (end - behind) / length;
    let normal = point(-direction.y, direction.x);
    let base = end - direction * size;
    heads.move_to(end);
    heads.line_to(base + normal * (size * 0.45));
    heads.line_to(base - normal * (size * 0.45));
    heads.close();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{BLOCK_HEIGHT as HEIGHT, BLOCK_WIDTH as WIDTH};

    fn block(x: f32, y: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(WIDTH), px(HEIGHT)))
    }

    #[test]
    fn dragged_links_on_one_side_keep_separate_lanes() {
        let scale = |bounds: Bounds<Pixels>, zoom: f32| {
            Bounds::new(
                bounds.origin * zoom,
                size(bounds.size.width * zoom, bounds.size.height * zoom),
            )
        };
        let moving = (Uuid::from_u128(1), block(300., 400.));
        // Two blocks above, both linking into the dragged block's top edge.
        let peers = [
            (Uuid::from_u128(2), block(40., 0.), false),
            (Uuid::from_u128(3), block(560., 0.), true),
        ];
        for zoom in [1., 0.5] {
            let scaled = (moving.0, scale(moving.1, zoom));
            let peers = peers.map(|(id, at, outgoing)| (id, scale(at, zoom), outgoing));
            let routes = drag_routes(scaled, &peers, zoom);
            assert_eq!(routes.len(), 2);
            let ends = [routes[0][3], routes[1][0]];
            assert!(ends[0].x != ends[1].x, "{ends:?}");
            assert!(ends.iter().all(|end| end.y == px(400.) * zoom), "{ends:?}");
        }
    }

    #[test]
    fn curves_leave_and_enter_facing_sides_head_on() {
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let routes = route_links(&[(a, block(0., 0.)), (b, block(640., 90.))], &[(a, b)]);
        let route = routes[0].as_ref().unwrap();
        let [start, first, second, end] = route.curve;
        assert_eq!(start, point(px(WIDTH), px(HEIGHT / 2.)));
        assert_eq!(end, point(px(640.), px(90. + HEIGHT / 2.)));
        // Straight out of the right side, straight into the left side.
        assert!(first.x > start.x && first.y == start.y);
        assert!(second.x < end.x && second.y == end.y);
        assert_eq!(route.points.first(), Some(&start));
        assert_eq!(route.points.last(), Some(&end));
        assert!(route.bounds.contains(&route.label));
    }

    #[test]
    fn reciprocal_links_use_different_attachment_points() {
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let routes = route_links(
            &[(a, block(-100., -320.)), (b, block(-100., 100.))],
            &[(a, b), (b, a)],
        );
        let outgoing = routes[0].as_ref().unwrap();
        let incoming = routes[1].as_ref().unwrap();
        assert_ne!(outgoing.curve[0].x, incoming.curve[3].x);
        assert_eq!(outgoing.curve[0].y, px(-320. + HEIGHT));
        assert_eq!(incoming.curve[3].y, px(-320. + HEIGHT));
    }

    #[test]
    fn resized_blocks_attach_links_to_their_own_edges() {
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let wide = Bounds::new(point(px(0.), px(0.)), size(px(600.), px(400.)));
        let routes = route_links(&[(a, wide), (b, block(900., 100.))], &[(a, b)]);
        let route = routes[0].as_ref().unwrap();
        assert_eq!(route.curve[0], point(px(600.), px(200.)));
    }
}
