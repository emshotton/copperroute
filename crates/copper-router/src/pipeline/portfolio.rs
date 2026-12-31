use std::time::Duration;

use copper_board::{Board, ItemId};
use copper_geometry::{IntBox, IntPoint, SplitMix64};
use web_time::Instant;

use crate::error::RouterError;
use crate::pipeline::stop::RouterStop;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NetOrder {
    #[default]
    Shortest,
    Longest,
    MostPins,
    MostCrowded,
}

/// How one routing attempt differs from the plain route: the order its connections are routed
/// in, and a seed that shuffles connections of nearly equal length.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RouteVariation {
    pub order: NetOrder,
    pub seed: i64,
}

const ORDERS: [NetOrder; 4] = [
    NetOrder::Shortest,
    NetOrder::Longest,
    NetOrder::MostCrowded,
    NetOrder::MostPins,
];

const SEED_JITTER: f64 = 0.2;

impl RouteVariation {
    #[must_use]
    pub fn for_attempt(attempt: usize) -> RouteVariation {
        RouteVariation {
            order: ORDERS[attempt % ORDERS.len()],
            seed: i64::try_from(attempt / ORDERS.len()).unwrap_or(i64::MAX),
        }
    }

    /// One sort key per work-list entry, smallest first.
    #[must_use]
    pub fn order_keys(
        &self,
        board: &Board,
        entries: &[(ItemId, i32)],
        distances: &[f64],
    ) -> Vec<(f64, f64)> {
        let jittered: Vec<f64> = entries
            .iter()
            .zip(distances)
            .map(|((item, _), distance)| {
                if self.seed == 0 || *distance == f64::MAX {
                    *distance
                } else {
                    distance * (1.0 + SEED_JITTER * (unit_noise(self.seed, *item) - 0.5))
                }
            })
            .collect();
        match self.order {
            NetOrder::Shortest => jittered.iter().map(|d| (*d, 0.0)).collect(),
            NetOrder::Longest => jittered.iter().map(|d| (-*d, 0.0)).collect(),
            NetOrder::MostPins => entries
                .iter()
                .zip(&jittered)
                .map(|((_, net), d)| (-(board.connectable_item_count(*net) as f64), *d))
                .collect(),
            NetOrder::MostCrowded => crowding(board, entries)
                .iter()
                .zip(&jittered)
                .map(|(count, d)| (-(*count as f64), *d))
                .collect(),
        }
    }
}

fn unit_noise(seed: i64, item: ItemId) -> f64 {
    SplitMix64::new(seed.wrapping_mul(1_000_003).wrapping_add(i64::from(item.0))).next_double()
}

fn grown_by_own_size(bounds: &IntBox) -> IntBox {
    let margin = bounds.width().max(bounds.height()).max(1);
    IntBox::new(
        IntPoint::new(bounds.ll.x - margin, bounds.ll.y - margin),
        IntPoint::new(bounds.ur.x + margin, bounds.ur.y + margin),
    )
}

fn crowding(board: &Board, entries: &[(ItemId, i32)]) -> Vec<usize> {
    let connectable: Vec<IntBox> = board
        .items_in_board_order()
        .into_iter()
        .filter(|id| {
            board
                .get_item(*id)
                .is_some_and(|item| item.as_connectable().is_some())
        })
        .map(|id| board.get_bounding_box_of_items([id]))
        .collect();
    entries
        .iter()
        .map(|(item, _)| {
            let window = grown_by_own_size(&board.get_bounding_box_of_items([*item]));
            connectable
                .iter()
                .filter(|other| window.intersects(other))
                .count()
        })
        .collect()
}

/// A further attempt is assumed to take as long as the longest so far.
#[must_use]
pub fn another_attempt_fits(longest_attempt: Duration, time_left: Option<Duration>) -> bool {
    time_left.is_none_or(|left| left >= longest_attempt)
}

/// Runs `route` on the board up to `attempts` times, each from its unrouted state with its own
/// variation, and leaves the result with the fewest `open_connections` in `board`. An attempt
/// follows only one that ended by itself with connections still open.
pub fn best_of_attempts<R>(
    board: &mut Board,
    attempts: usize,
    stop: &RouterStop,
    open_connections: impl Fn(&mut Board) -> usize,
    mut route: impl FnMut(&mut Board, RouteVariation) -> Result<R, RouterError>,
) -> Result<R, RouterError> {
    if attempts <= 1 {
        return route(board, RouteVariation::default());
    }
    let unrouted = board.clone();
    let started = Instant::now();
    let mut best = route(board, RouteVariation::default())?;
    let mut longest_attempt = started.elapsed();
    let mut fewest_open = open_connections(board);

    for attempt in 1..attempts {
        if fewest_open == 0
            || stop.is_stop_requested()
            || !another_attempt_fits(longest_attempt, stop.time_left())
        {
            break;
        }
        stop.begin_next_attempt();
        let started = Instant::now();
        let mut candidate = unrouted.clone();
        let result = route(&mut candidate, RouteVariation::for_attempt(attempt))?;
        longest_attempt = longest_attempt.max(started.elapsed());
        let open = open_connections(&mut candidate);
        if open < fewest_open {
            *board = candidate;
            best = result;
            fewest_open = open;
        }
    }
    Ok(best)
}
