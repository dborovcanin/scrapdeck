use super::card_bounds;
use crate::store::Space;
use gpui::{Bounds, Pixels, Point, Size, point, px, size};
use std::collections::HashMap;
use uuid::Uuid;

const CLEARANCE: f32 = 12.;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

impl Side {
    fn vertical(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }

    fn positive(self) -> bool {
        matches!(self, Self::Right | Self::Bottom)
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
                peer_position: axes(to.center(), vertical).y,
            });
            ports.entry((target, end)).or_default().push(Port {
                link: index,
                endpoint: 1,
                peer_position: axes(from.center(), vertical).y,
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
        let spacing = (edge / (entries.len() as f32 + 1.)).min(15.);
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
            let from = rectangles[&source];
            let to = rectangles[&target];
            let vertical = start.vertical();
            let obstacles = rectangles.iter().filter_map(|(id, rect)| {
                (*id != source && *id != target).then_some(oriented(*rect, vertical))
            });
            Some(route(from, to, start, end, lanes, obstacles))
        })
        .collect()
}

/// Routes the links of a block being dragged, spreading links that share a side like the canvas
/// does. Bounds are in screen pixels at `zoom`; each peer is `(id, bounds, outgoing)`.
pub(super) fn drag_routes(
    moving: Block,
    peers: &[(Uuid, Bounds<Pixels>, bool)],
    zoom: f32,
) -> Vec<Vec<Point<Pixels>>> {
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
        .map(|route| route.points.into_iter().map(|point| point * zoom).collect())
        .collect()
}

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
        // Overlapping blocks can connect around a shared outside edge.
        (start, start)
    } else {
        (start, end)
    }
}

fn axes(point: Point<Pixels>, vertical: bool) -> Point<Pixels> {
    if vertical {
        gpui::point(point.y, point.x)
    } else {
        point
    }
}

fn oriented(rect: Bounds<Pixels>, vertical: bool) -> Bounds<Pixels> {
    let Size { width, height } = rect.size;
    Bounds::new(
        axes(rect.origin, vertical),
        if vertical {
            size(height, width)
        } else {
            rect.size
        },
    )
}

fn anchor(rect: Bounds<Pixels>, side: Side, lane: Pixels) -> Point<Pixels> {
    point(
        if side.positive() {
            rect.origin.x + rect.size.width
        } else {
            rect.origin.x
        },
        rect.center().y + lane,
    )
}

fn route(
    from: Bounds<Pixels>,
    to: Bounds<Pixels>,
    start_side: Side,
    end_side: Side,
    lanes: [Pixels; 2],
    obstacles: impl Iterator<Item = Bounds<Pixels>>,
) -> Route {
    let vertical = start_side.vertical();
    let from = oriented(from, vertical);
    let to = oriented(to, vertical);
    let start = anchor(from, start_side, lanes[0]);
    let end = anchor(to, end_side, lanes[1]);
    let same_edge = start_side == end_side;
    let stub = if same_edge {
        px(CLEARANCE)
    } else {
        ((end.x - start.x).abs() / 3.).min(px(CLEARANCE))
    };
    let start_guard = start.x + if start_side.positive() { stub } else { -stub };
    let end_guard = end.x + if end_side.positive() { stub } else { -stub };
    let initial_bend = if same_edge {
        if start_side.positive() {
            start_guard.max(end_guard)
        } else {
            start_guard.min(end_guard)
        }
    } else {
        (start.x + end.x) / 2.
    };

    let straight = vec![
        start,
        point(initial_bend, start.y),
        point(initial_bend, end.y),
        end,
    ];
    let min_x = start.x.min(end.x).min(initial_bend);
    let max_x = start.x.max(end.x).max(initial_bend);
    let nearby: Vec<_> = obstacles
        .filter(|rect| {
            rect.origin.x - px(CLEARANCE) <= max_x
                && rect.origin.x + rect.size.width + px(CLEARANCE) >= min_x
        })
        .collect();
    let mut best_score = score(&straight, &nearby);
    let mut best = straight;
    if best_score.0 > 0 {
        let mut lanes = vec![
            from.origin.y.min(to.origin.y) - px(CLEARANCE),
            (from.origin.y + from.size.height).max(to.origin.y + to.size.height) + px(CLEARANCE),
        ];
        for obstacle in &nearby {
            if obstacle.origin.y <= start.y.max(end.y) + px(CLEARANCE)
                && obstacle.origin.y + obstacle.size.height >= start.y.min(end.y) - px(CLEARANCE)
            {
                lanes.push(obstacle.origin.y - px(CLEARANCE));
                lanes.push(obstacle.origin.y + obstacle.size.height + px(CLEARANCE));
            }
        }
        let middle = (start.y + end.y) / 2.;
        lanes.sort_unstable_by(|a, b| {
            f32::from((*a - middle).abs())
                .total_cmp(&f32::from((*b - middle).abs()))
                .then_with(|| f32::from(*a).total_cmp(&f32::from(*b)))
        });
        lanes.dedup();
        let (start_guard, end_guard) = if same_edge {
            (initial_bend, initial_bend)
        } else {
            (start_guard, end_guard)
        };
        // Try a small number of nearby corridors. The least obstructed route wins.
        for lane in lanes.into_iter().take(12) {
            let candidate = vec![
                start,
                point(start_guard, start.y),
                point(start_guard, lane),
                point(end_guard, lane),
                point(end_guard, end.y),
                end,
            ];
            let candidate_score = score(&candidate, &nearby);
            if candidate_score < best_score {
                best = candidate;
                best_score = candidate_score;
            }
        }
    }
    let label = best
        .windows(2)
        .max_by(|a, b| length(a[0], a[1]).total_cmp(&length(b[0], b[1])))
        .map_or(start, |segment| (segment[0] + segment[1]) / 2.);
    let mut points: Vec<_> = best
        .into_iter()
        .map(|point| axes(point, vertical))
        .collect();
    points.dedup();
    let (mut min, mut max) = (points[0], points[0]);
    for p in &points {
        min = point(min.x.min(p.x), min.y.min(p.y));
        max = point(max.x.max(p.x), max.y.max(p.y));
    }
    let margin = px(CLEARANCE);
    Route {
        points,
        label: axes(label, vertical),
        bounds: Bounds::new(
            min - point(margin, margin),
            size(max.x - min.x + margin * 2., max.y - min.y + margin * 2.),
        ),
    }
}

fn length(a: Point<Pixels>, b: Point<Pixels>) -> f32 {
    f32::from((a.x - b.x).abs() + (a.y - b.y).abs())
}

fn score(points: &[Point<Pixels>], obstacles: &[Bounds<Pixels>]) -> (usize, f32) {
    let hits = obstacles
        .iter()
        .filter(|rect| {
            points
                .windows(2)
                .any(|segment| intersects(segment[0], segment[1], **rect))
        })
        .count();
    let distance = points
        .windows(2)
        .map(|segment| length(segment[0], segment[1]))
        .sum();
    (hits, distance)
}

fn intersects(a: Point<Pixels>, b: Point<Pixels>, rect: Bounds<Pixels>) -> bool {
    let gap = px(6.);
    let min = rect.origin - point(gap, gap);
    let max = rect.origin + point(rect.size.width + gap, rect.size.height + gap);
    a.x.min(b.x) < max.x && a.x.max(b.x) > min.x && a.y.min(b.y) < max.y && a.y.max(b.y) > min.y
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
            let ends = [*routes[0].last().unwrap(), *routes[1].first().unwrap()];
            assert!(ends[0].x != ends[1].x, "{ends:?}");
            assert!(ends.iter().all(|end| end.y == px(400.) * zoom), "{ends:?}");
        }
    }

    #[test]
    fn routes_around_a_block_and_keeps_the_arrow_attached() {
        let (a, b, blocker) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        let bounds = Bounds::new(point(px(310.), px(20.)), size(px(WIDTH), px(HEIGHT)));
        let routes = route_links(
            &[(a, block(0., 0.)), (b, block(640., 90.)), (blocker, bounds)],
            &[(a, b)],
        );
        let route = routes[0].as_ref().unwrap();
        assert_eq!(route.points[0].x, px(WIDTH));
        assert_eq!(route.points.last().unwrap().x, px(640.));
        for segment in route.points.windows(2) {
            assert!(segment[0].x == segment[1].x || segment[0].y == segment[1].y);
            assert!(!intersects(segment[0], segment[1], bounds));
        }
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
        assert_ne!(outgoing.points[0].x, incoming.points.last().unwrap().x);
        assert_eq!(outgoing.points[0].y, px(-320. + HEIGHT));
        assert_eq!(incoming.points.last().unwrap().y, px(-320. + HEIGHT));
    }
}
