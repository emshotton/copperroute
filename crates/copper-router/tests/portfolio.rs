use std::time::Duration;

use copper_board::items::Item;
use copper_board::prelude::*;
use copper_geometry::{IntBox, IntOctagon, IntPoint, Point, Polyline, Shape, TileShape};
use copper_router::pipeline::portfolio::{
    NetOrder, RouteVariation, another_attempt_fits, best_of_attempts,
};
use copper_router::pipeline::{
    BatchAutorouter, BatchLoopExit, BatchLoopResult, RouterBudget, RouterStop, StopRequestState,
    TaskState,
};
use copper_settings::RouterSettings;

const BOUNDING_BOX: IntBox = IntBox {
    ll: IntPoint {
        x: -10_000,
        y: -10_000,
    },
    ur: IntPoint {
        x: 10_000,
        y: 10_000,
    },
};

fn p(x: i32, y: i32) -> Point {
    Point::new(x, y)
}

fn empty_board() -> Board {
    let layers = LayerStructure::new(vec![Layer::new("front", true), Layer::new("back", true)]);
    let clearance_matrix = ClearanceMatrix::get_default_instance(&layers, 200);
    let mut rules = BoardRules::new(layers.clone(), clearance_matrix);
    rules.trace_angle_restriction = AngleRestriction::None;
    let mut padstacks = Padstacks::new(layers);
    let via_shape = Shape::Tile(TileShape::Octagon(IntOctagon::new(
        -70, -70, 70, 70, -140, 140, -140, 140,
    )));
    padstacks.add(
        "thru",
        vec![Some(via_shape.clone()), Some(via_shape)],
        true,
        false,
    );
    let mut board = Board::new(
        Vec::new(),
        0,
        BOUNDING_BOX,
        rules,
        BoardLibrary::new(padstacks, Packages::new()),
        Components::new(),
        Communication::default(),
    );
    for name in ["N1", "N2", "N3", "N4"] {
        let default_class = board.rules.get_default_net_class();
        board.rules.nets.add(name, 0, false, default_class);
    }
    board
}

fn trace(board: &mut Board, corners: &[Point], net: i32, fixed: FixedState) -> ItemId {
    board
        .insert_trace_without_cleaning(Polyline::from_points(corners), 0, 30, vec![net], 1, fixed)
        .expect("a two-corner polyline always inserts")
}

struct Stubs {
    board: Board,
    starts: [ItemId; 3],
}

fn three_open_nets() -> Stubs {
    let mut board = empty_board();
    let fixed = FixedState::UserFixed;
    let loose = FixedState::Unfixed;
    let c1 = trace(&mut board, &[p(-9000, -9000), p(-9000, -8000)], 1, fixed);
    trace(&mut board, &[p(-9000, -7000), p(-9000, -6000)], 1, loose);
    let c2 = trace(&mut board, &[p(0, -9000), p(0, -8000)], 2, fixed);
    trace(&mut board, &[p(0, -6000), p(0, -5000)], 2, loose);
    trace(&mut board, &[p(0, 5000), p(0, 6000)], 2, loose);
    trace(&mut board, &[p(0, 8000), p(0, 9000)], 2, loose);
    trace(&mut board, &[p(300, -9000), p(300, -8000)], 4, loose);
    trace(&mut board, &[p(600, -9000), p(600, -8000)], 4, loose);
    let c3 = trace(&mut board, &[p(9000, -9000), p(9000, -8000)], 3, fixed);
    trace(&mut board, &[p(9000, -1000), p(9000, 0)], 3, loose);
    Stubs {
        board,
        starts: [c1, c2, c3],
    }
}

fn work_list_nets(variation: RouteVariation) -> Vec<i32> {
    let stubs = three_open_nets();
    let settings = RouterSettings::new();
    let mut router =
        BatchAutorouter::for_routing_job(&stubs.board, &settings, RouterBudget::disabled());
    router.variation = variation;
    let nets: Vec<i32> = router
        .autoroute_items(&stubs.board)
        .into_iter()
        .filter(|(item, _)| stubs.starts.contains(item))
        .map(|(_, net)| net)
        .collect();
    nets
}

fn ordered(order: NetOrder) -> RouteVariation {
    RouteVariation { order, seed: 0 }
}

#[test]
fn each_net_order_sorts_the_work_list_its_own_way() {
    assert_eq!(work_list_nets(RouteVariation::default()), vec![1, 2, 3]);
    assert_eq!(work_list_nets(ordered(NetOrder::Longest)), vec![3, 2, 1]);
    assert_eq!(
        work_list_nets(ordered(NetOrder::MostPins)),
        vec![2, 1, 3],
        "net 2 has four items, the others two"
    );
    assert_eq!(
        work_list_nets(ordered(NetOrder::MostCrowded)),
        vec![2, 1, 3],
        "net 2's start has two tracks of net 4 beside it"
    );
}

#[test]
fn a_seed_swaps_only_connections_of_nearly_equal_length() {
    for seed in 1..20 {
        let variation = RouteVariation {
            order: NetOrder::Shortest,
            seed,
        };
        assert_eq!(
            work_list_nets(variation),
            vec![1, 2, 3],
            "±10% cannot swap 2000, 3000 and 8000"
        );
    }
}

#[test]
fn the_first_attempt_is_the_unvaried_route_and_later_ones_all_differ() {
    assert_eq!(RouteVariation::for_attempt(0), RouteVariation::default());
    let eight: Vec<RouteVariation> = (0..8).map(RouteVariation::for_attempt).collect();
    for (index, variation) in eight.iter().enumerate() {
        assert!(
            !eight[..index].contains(variation),
            "attempt {index} repeats an earlier one"
        );
    }
    assert_eq!(
        eight[..4].iter().map(|v| v.seed).collect::<Vec<_>>(),
        vec![0; 4],
        "the first four attempts differ by order alone"
    );
}

const NET_X: [i32; 2] = [-9000, 0];

fn connect(board: &mut Board, net: i32) {
    let x = NET_X[usize::try_from(net - 1).unwrap()];
    trace(board, &[p(x, -8000), p(x, -6000)], net, FixedState::Unfixed);
}

/// Two nets count as open until `connect` has laid a track for them.
fn open_connections(board: &mut Board) -> usize {
    2 - board
        .get_items()
        .filter(|item| matches!(item, Item::Trace(_)))
        .count()
}

fn finished(passes_run: i32) -> BatchLoopResult {
    BatchLoopResult {
        state: TaskState::Finished,
        exit: BatchLoopExit::Completed,
        continue_routing: true,
        passes_run,
        fanout: None,
        per_pass: Vec::new(),
    }
}

#[test]
fn a_fully_routed_first_attempt_ends_the_portfolio() {
    let mut board = empty_board();
    let mut calls = 0;
    best_of_attempts(
        &mut board,
        4,
        &RouterStop::new(),
        open_connections,
        |board, _| {
            calls += 1;
            connect(board, 1);
            connect(board, 2);
            Ok(finished(1))
        },
    )
    .unwrap();
    assert_eq!(calls, 1);
    assert_eq!(open_connections(&mut board), 0);
}

#[test]
fn the_attempt_with_the_fewest_open_connections_is_kept() {
    let mut board = empty_board();
    let mut seen = Vec::new();
    let result = best_of_attempts(
        &mut board,
        3,
        &RouterStop::new(),
        open_connections,
        |board, variation| {
            assert_eq!(open_connections(board), 2, "every attempt starts unrouted");
            let attempt = seen.len();
            seen.push(variation);
            if attempt == 1 {
                connect(board, 2);
            }
            Ok(finished(i32::try_from(attempt).unwrap()))
        },
    )
    .unwrap();
    assert_eq!(
        seen,
        (0..3).map(RouteVariation::for_attempt).collect::<Vec<_>>()
    );
    assert_eq!(
        result.passes_run, 1,
        "the result describes the kept attempt"
    );
    assert_eq!(open_connections(&mut board), 1);
}

#[test]
fn a_later_attempt_that_is_no_better_does_not_replace_the_first() {
    let mut board = empty_board();
    let mut attempt = 0;
    let result = best_of_attempts(
        &mut board,
        2,
        &RouterStop::new(),
        open_connections,
        |board, _| {
            connect(board, if attempt == 0 { 1 } else { 2 });
            attempt += 1;
            Ok(finished(attempt))
        },
    )
    .unwrap();
    assert_eq!(result.passes_run, 1);
    assert_eq!(attempt, 2);
}

#[test]
fn one_attempt_routes_once() {
    let mut board = empty_board();
    let mut calls = 0;
    best_of_attempts(
        &mut board,
        1,
        &RouterStop::new(),
        open_connections,
        |_, _| {
            calls += 1;
            Ok(finished(1))
        },
    )
    .unwrap();
    assert_eq!(calls, 1);
}

#[test]
fn a_cancelled_or_timed_out_job_gets_no_further_attempt() {
    let mut board = empty_board();
    let stop = RouterStop::new();
    let mut calls = 0;
    best_of_attempts(&mut board, 4, &stop, open_connections, |_, _| {
        calls += 1;
        stop.request_stop();
        Ok(finished(1))
    })
    .unwrap();
    assert_eq!(calls, 1);
}

#[test]
fn an_attempt_that_gave_up_by_itself_is_followed_by_a_fresh_one() {
    let mut board = empty_board();
    let stop = RouterStop::new();
    let mut calls = 0;
    best_of_attempts(&mut board, 2, &stop, open_connections, |_, _| {
        assert_eq!(stop.state(), StopRequestState::None);
        calls += 1;
        stop.request_stop_auto_router();
        Ok(finished(1))
    })
    .unwrap();
    assert_eq!(calls, 2);
}

#[test]
fn another_attempt_needs_the_longest_attempts_time_before_the_deadline() {
    let ten = Duration::from_secs(10);
    assert!(another_attempt_fits(ten, None), "no deadline, no limit");
    assert!(another_attempt_fits(ten, Some(Duration::from_secs(10))));
    assert!(!another_attempt_fits(ten, Some(Duration::from_secs(9))));
}
