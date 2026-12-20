use copper_board::Board;
use copper_settings::RouterSettings;

pub fn prepare_board(board: &mut Board, settings: &RouterSettings) -> bool {
    let pours_changed = prepare_pours(board, settings);
    let clearances_changed = apply_clearance_settings(board, settings);
    pours_changed || clearances_changed
}

pub fn prepare_pours(board: &mut Board, settings: &RouterSettings) -> bool {
    let discarded = board.discard_pours_on_layers(settings.get_ignore_pour_layers());
    let promoted = board.treat_poured_inner_layers_as_planes();
    let set_aside = board.set_aside_pours_on_signal_layers();
    discarded || promoted || set_aside
}

pub fn apply_clearance_settings(board: &mut Board, settings: &RouterSettings) -> bool {
    let copper_changed = match settings.copper_to_edge_clearance_um {
        Some(clearance_um) => board.apply_copper_to_edge_clearance_override(clearance_um),
        None => false,
    };
    let hole_changed = match settings.hole_clearance_um {
        Some(clearance_um) => board.apply_hole_clearance_override(clearance_um),
        None => false,
    };
    let raised = raise_to_project_minimums(board);
    copper_changed || hole_changed || raised
}

/// Resolved settings always carry a hole clearance (zero by default), so a project
/// minimum has to raise the applied value rather than fill in a missing one.
pub fn raise_to_project_minimums(board: &mut Board) -> bool {
    let mask_raised = board.raise_solder_mask_clearances();
    let Some(constraints) = board.rules.drc_constraints.as_ref() else {
        return mask_raised;
    };
    let copper_minimum = constraints.min_clearance;
    let copper_edge_minimum = constraints.copper_edge_clearance;
    let hole_minimum = constraints.hole_clearance;
    let clearance_raised =
        copper_minimum.is_some_and(|minimum| board.raise_copper_clearances_to(minimum));
    let copper_raised =
        copper_edge_minimum.is_some_and(|minimum| board.raise_copper_to_edge_clearance_to(minimum));
    let hole_raised = hole_minimum.is_some_and(|minimum| board.raise_hole_clearance_to(minimum));
    copper_raised || hole_raised || mask_raised || clearance_raised
}

#[cfg(test)]
mod tests {
    use super::*;
    use copper_board::DrcConstraints;

    #[test]
    fn project_copper_minimum_floors_lower_classes_without_lowering_larger_ones() {
        let json = r#"{"resolution":10000,"layers":[{"name":"F.Cu"},{"name":"B.Cu"}],"netClasses":[{"name":"Default","clearance":0.1,"traceWidth":0.2},{"name":"Wide","clearance":0.3,"traceWidth":0.2}]}"#;
        let copper_dsn::BoardReadResult::Success {
            board: Some(mut board),
            ..
        } = copper_dsn::kicad::read_board(json, None)
        else {
            panic!("fixture must load")
        };
        board
            .rules
            .clearance_matrix
            .append_class("dedicated_non_copper");
        let excluded = board.rules.clearance_matrix.get_class_count() - 1;
        let before = board.rules.clearance_matrix.clone();
        board.rules.drc_constraints = Some(DrcConstraints {
            min_clearance: Some(2000),
            ..DrcConstraints::default()
        });
        assert!(raise_to_project_minimums(&mut board));
        let after = &board.rules.clearance_matrix;
        for layer in 0..2 {
            for a in 0..before.get_class_count() {
                for b in 0..before.get_class_count() {
                    let old = before.get_value(a, b, layer, false);
                    let expected = if a == 0 || b == 0 || a == excluded || b == excluded {
                        old
                    } else {
                        old.max(2000)
                    };
                    assert_eq!(after.get_value(a, b, layer, false), expected);
                }
            }
        }
        assert!(!raise_to_project_minimums(&mut board));
    }
    #[test]
    fn copper_floor_refreshes_compensated_pin_shapes() {
        let json = r#"{"resolution":10000,"layers":[{"name":"F.Cu"},{"name":"B.Cu"}],"netClasses":[{"name":"Default","clearance":0.1,"traceWidth":0.2}],"nets":[{"id":1,"name":"A"}],"components":[{"reference":"J1","position":{"x":0,"y":0},"layer":"F.Cu","pads":[{"name":"1","netName":"A","shape":"rect","size":{"x":1,"y":1},"layers":["F.Cu","B.Cu"]}]}]}"#;
        let copper_dsn::BoardReadResult::Success {
            board: Some(mut board),
            ..
        } = copper_dsn::kicad::read_board(json, None)
        else {
            panic!("fixture must load")
        };
        board.set_clearance_compensation_used(true);
        let tree = board.trees.get_default_tree().id();
        let pin = board.get_pins()[0];
        let before = board
            .get_item(pin)
            .unwrap()
            .get_tree_shape(tree, 0)
            .unwrap()
            .clone();
        assert!(board.raise_copper_clearances_to(2000));
        let after = board
            .get_item(pin)
            .unwrap()
            .get_tree_shape(tree, 0)
            .unwrap();
        assert_ne!(&before, after);
    }

    fn board_with_pours() -> Board {
        let square = r#"[{"x":0,"y":0},{"x":10,"y":0},{"x":10,"y":10},{"x":0,"y":10}]"#;
        let json = format!(
            r#"{{"resolution":10000,
                "layers":[{{"name":"F.Cu"}},{{"name":"In1.Cu","type":"plane"}},{{"name":"B.Cu"}}],
                "netClasses":[{{"name":"Default","clearance":0.1,"traceWidth":0.2}}],
                "nets":[{{"id":1,"name":"GND","containsPlane":true}},
                        {{"id":2,"name":"+5V","containsPlane":true}}],
                "conductionAreas":[
                    {{"netName":"GND","layerIndex":0,"polygon":{square}}},
                    {{"netName":"GND","layerIndex":1,"polygon":{square}}},
                    {{"netName":"+5V","layerIndex":2,"polygon":{square}}},
                    {{"netName":"","layerIndex":2,"isObstacle":true,"polygon":{square}}}]}}"#
        );
        let copper_dsn::BoardReadResult::Success {
            board: Some(board), ..
        } = copper_dsn::kicad::read_board(&json, None)
        else {
            panic!("fixture must load")
        };
        *board
    }

    fn pours_left(ignored: &[&str]) -> (Vec<usize>, Vec<bool>) {
        let mut board = board_with_pours();
        let mut settings = RouterSettings::new();
        settings.ignore_pour_layers = Some(ignored.iter().map(ToString::to_string).collect());
        prepare_board(&mut board, &settings);
        let mut layers: Vec<usize> = board
            .get_conduction_areas()
            .into_iter()
            .filter_map(|id| match board.get_item(id) {
                Some(copper_board::Item::ConductionArea(area)) => Some(area.get_layer()),
                _ => None,
            })
            .collect();
        layers.sort_unstable();
        let planes = ["GND", "+5V"]
            .iter()
            .map(|name| {
                board
                    .rules
                    .nets
                    .get_by_name_and_subnet(name, 1)
                    .expect("the net exists")
                    .contains_plane()
            })
            .collect();
        (layers, planes)
    }

    #[test]
    fn pours_on_signal_layers_are_set_aside_and_only_the_power_layer_pour_connects() {
        assert_eq!(pours_left(&[]), (vec![1, 2], vec![true, false]));
    }

    #[test]
    fn a_pour_on_an_ignored_power_layer_stops_its_net_being_a_plane_net() {
        assert_eq!(pours_left(&["In1.Cu"]), (vec![2], vec![false, false]));
    }

    fn backing(ignored: &[&str]) -> Vec<bool> {
        let mut board = board_with_pours();
        let mut settings = RouterSettings::new();
        settings.ignore_pour_layers = Some(ignored.iter().map(ToString::to_string).collect());
        prepare_board(&mut board, &settings);
        ["GND", "+5V"]
            .iter()
            .map(|name| {
                let net = board.rules.nets.get_by_name_and_subnet(name, 1).unwrap();
                board.has_backing_pour(net.net_number)
            })
            .collect()
    }

    #[test]
    fn a_net_poured_on_a_signal_layer_has_a_backing_pour() {
        assert_eq!(backing(&[]), vec![true, true]);
    }

    #[test]
    fn an_ignored_signal_layer_pour_backs_nothing() {
        assert_eq!(backing(&["B.Cu"]), vec![true, false]);
    }

    fn four_layer_board(inner_type: &str, pours: &str, traces: &str) -> Board {
        let json = format!(
            r#"{{"resolution":10000,
                "layers":[{{"name":"F.Cu"}},{{"name":"In1.Cu"{inner_type}}},{{"name":"In2.Cu"}},
                          {{"name":"B.Cu"}}],
                "outline":{{"corners":[{{"x":0,"y":0}},{{"x":10,"y":0}},{{"x":10,"y":10}},
                                       {{"x":0,"y":10}}]}},
                "netClasses":[{{"name":"Default","clearance":0.1,"traceWidth":0.2}}],
                "nets":[{{"id":1,"name":"GND","containsPlane":true}},
                        {{"id":2,"name":"+5V","containsPlane":true}},
                        {{"id":3,"name":"sig"}}],
                "traces":[{traces}],
                "conductionAreas":[{pours}]}}"#
        );
        let copper_dsn::BoardReadResult::Success {
            board: Some(mut board),
            ..
        } = copper_dsn::kicad::read_board(&json, None)
        else {
            panic!("fixture must load")
        };
        prepare_board(&mut board, &RouterSettings::new());
        *board
    }

    fn pour(net: &str, layer: usize, width: u32, height: u32) -> String {
        format!(
            r#"{{"netName":"{net}","layerIndex":{layer},"polygon":[{{"x":0,"y":0}},
                {{"x":{width},"y":0}},{{"x":{width},"y":{height}}},{{"x":0,"y":{height}}}]}}"#
        )
    }

    fn trace(net: &str, layer: usize, from_x: u32, to_x: u32) -> String {
        format!(
            r#"{{"netName":"{net}","width":0.2,"layerIndex":{layer},
                "points":[{{"x":{from_x},"y":5}},{{"x":{to_x},"y":5}}]}}"#
        )
    }

    fn inner_layer_is_a_plane(board: &Board) -> bool {
        !board.layer_structure().layers[1].is_signal
    }

    #[test]
    fn a_pour_covering_most_of_an_inner_signal_layer_makes_it_a_plane_layer() {
        let board = four_layer_board("", &pour("GND", 1, 10, 6), "");
        assert!(inner_layer_is_a_plane(&board));
        assert_eq!(board.get_conduction_areas().len(), 1);
    }

    #[test]
    fn two_pours_sharing_an_inner_layer_count_together() {
        let pours = [pour("GND", 1, 10, 3), pour("+5V", 1, 3, 10)].join(",");
        assert!(inner_layer_is_a_plane(&four_layer_board("", &pours, "")));
    }

    #[test]
    fn a_small_inner_pour_is_set_aside_and_the_layer_stays_routable() {
        let board = four_layer_board("", &pour("GND", 1, 4, 4), "");
        assert!(!inner_layer_is_a_plane(&board));
        assert!(board.get_conduction_areas().is_empty());
        assert!(board.has_backing_pour(1));
    }

    #[test]
    fn an_inner_layer_that_already_carries_a_track_stays_routable() {
        let board = four_layer_board("", &pour("GND", 1, 10, 10), &trace("sig", 1, 2, 8));
        assert!(!inner_layer_is_a_plane(&board));
    }

    #[test]
    fn a_pour_covering_an_outer_layer_never_makes_it_a_plane_layer() {
        let board = four_layer_board("", &pour("GND", 0, 10, 10), "");
        assert!(board.layer_structure().layers[0].is_signal);
        assert!(board.has_backing_pour(1));
    }

    fn only_trace_is_backed(pours: &str, traces: &str) -> bool {
        let board = four_layer_board("", pours, traces);
        let backed: Vec<bool> = board
            .items
            .iter()
            .filter_map(|(_, item)| match item {
                copper_board::Item::Trace(trace) => Some(board.is_trace_backed_by_pour(trace)),
                _ => None,
            })
            .collect();
        assert_eq!(backed.len(), 1, "the fixture carries one trace");
        backed[0]
    }

    #[test]
    fn a_track_inside_its_own_nets_set_aside_pour_is_backed() {
        assert!(only_trace_is_backed(
            &pour("GND", 0, 10, 10),
            &trace("GND", 0, 2, 8)
        ));
    }

    #[test]
    fn a_track_leaving_the_pour_outline_is_not_backed() {
        assert!(!only_trace_is_backed(
            &pour("GND", 0, 5, 10),
            &trace("GND", 0, 2, 8)
        ));
    }

    #[test]
    fn a_track_of_another_net_is_not_backed() {
        assert!(!only_trace_is_backed(
            &pour("GND", 0, 10, 10),
            &trace("sig", 0, 2, 8)
        ));
    }

    #[test]
    fn a_track_on_a_layer_without_the_pour_is_not_backed() {
        assert!(!only_trace_is_backed(
            &pour("GND", 0, 10, 10),
            &trace("GND", 3, 2, 8)
        ));
    }
}
