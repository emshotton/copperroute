#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

const PORT: &str = env!("CARGO_BIN_EXE_copperroute");

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("fr-kicad-pcb-input").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    dir
}

fn run(argv: &[&str]) -> (String, String, i32) {
    let (stdout, stderr, code) = testkit::run_port_binary(Path::new(PORT), argv);
    (
        String::from_utf8_lossy(&stdout).into_owned(),
        String::from_utf8_lossy(&stderr).into_owned(),
        code,
    )
}

#[test]
fn it_reports_a_board_summary_for_a_kicad_board() {
    let board = testkit::workspace_root().join("web/example.kicad_pcb");
    let (stdout, stderr, code) = run(&["info", &board.to_string_lossy()]);
    assert_eq!(code, 0, "info failed: {stderr}");

    let summary: serde_json::Value =
        serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("info emits JSON: {e}: {stdout}"));

    let layers = summary
        .get("layers")
        .unwrap_or_else(|| panic!("no layers in summary: {summary}"));
    assert_eq!(
        layers.as_array().map(Vec::len),
        Some(2),
        "expected the two copper layers from web/example.kicad_pcb, got {layers}"
    );

    let nets = summary
        .get("nets")
        .unwrap_or_else(|| panic!("no nets in summary: {summary}"));
    let net_names: Vec<&str> = nets
        .as_array()
        .unwrap_or_else(|| panic!("nets is not an array: {nets}"))
        .iter()
        .filter_map(|net| net.get("name").and_then(|n| n.as_str()))
        .collect();
    assert!(
        net_names.contains(&"Signal") && net_names.contains(&"Return"),
        "expected Signal and Return nets from web/example.kicad_pcb, got {net_names:?}"
    );
}

#[test]
fn it_prints_the_loaders_warnings_when_inspecting_a_kicad_board() {
    let board = testkit::workspace_root().join("web/examples/easyduino/nano.kicad_pcb");

    let (_, stderr, code) = run(&["info", &board.to_string_lossy()]);
    assert_eq!(code, 0, "info failed: {stderr}");
    assert!(
        stderr.contains("copper zones are read as pours"),
        "expected read_pcb's zone warning on stderr, got:\n{stderr}"
    );
    assert!(
        stderr.contains("Curved board edges are approximated"),
        "expected read_pcb's outline warning on stderr, got:\n{stderr}"
    );
}

#[test]
fn it_warns_loudly_when_no_kicad_pro_is_found_for_a_kicad_board() {
    let board = testkit::workspace_root().join("web/example.kicad_pcb");
    let (_, stderr, code) = run(&["info", &board.to_string_lossy()]);
    assert_eq!(code, 0, "info failed: {stderr}");
    assert!(
        stderr.contains("No KiCad project file found") && stderr.contains("built-in default"),
        "expected the loud no-project warning on stderr, got:\n{stderr}"
    );
}

#[test]
fn it_discovers_an_adjacent_kicad_pro_without_the_flag() {
    let board = testkit::workspace_root().join("web/examples/easyduino/nano.kicad_pcb");
    let (_, stderr, code) = run(&["info", &board.to_string_lossy()]);
    assert_eq!(code, 0, "info failed: {stderr}");
    assert!(
        stderr.contains("Found KiCad project file") && stderr.contains("nano.kicad_pro"),
        "expected the discovery message on stderr, got:\n{stderr}"
    );
    assert!(
        !stderr.contains("No KiCad project file found"),
        "an adjacent project was found, so the loud warning must not fire, got:\n{stderr}"
    );
}

#[test]
fn it_routes_a_kicad_board_to_a_session_that_actually_connects_the_nets() {
    let board = testkit::workspace_root().join("web/example.kicad_pcb");
    let dir = scratch("routes-to-session");
    let output = dir.join("out.ses");

    let (_, stderr, code) = run(&[
        "route",
        &board.to_string_lossy(),
        "-o",
        &output.to_string_lossy(),
        "--max-passes",
        "1",
        "--timeout",
        "120",
    ]);
    assert_eq!(code, 0, "route failed: {stderr}");

    let session = std::fs::read_to_string(&output).expect("a session was written");
    assert!(
        session.starts_with("(session"),
        "got {}",
        &session[..40.min(session.len())]
    );

    let wire_count = session.matches("(wire").count();
    assert_eq!(
        wire_count, 2,
        "expected one routed wire per net (Signal, Return), got {wire_count} in:\n{session}"
    );
    assert!(
        session.contains("Signal") && session.contains("Return"),
        "the session should name both nets from web/example.kicad_pcb, got:\n{session}"
    );
}

/// A pour only makes an inner layer a plane while that layer carries no tracks.
fn nano_without_inner_layer_tracks() -> String {
    let routed = std::fs::read_to_string(
        testkit::workspace_root().join("web/examples/easyduino/nano.kicad_pcb"),
    )
    .expect("the example board is readable");
    let mut kept = String::new();
    let mut segment: Option<String> = None;
    for line in routed.lines() {
        match &mut segment {
            None if line == "\t(segment" => segment = Some(format!("{line}\n")),
            None => {
                kept.push_str(line);
                kept.push('\n');
            }
            Some(block) => {
                block.push_str(line);
                block.push('\n');
                if line == "\t)" {
                    let block = segment.take().expect("a segment is open");
                    if !block.contains("(layer \"In") {
                        kept.push_str(&block);
                    }
                }
            }
        }
    }
    kept
}

fn plane_nets(settings_dir: &str, ignored: &[&str]) -> (Vec<String>, String) {
    let dir = scratch(settings_dir);
    let board = dir.join("nano.kicad_pcb");
    std::fs::write(&board, nano_without_inner_layer_tracks()).expect("the board is written");
    let settings = dir.join("settings.json");
    std::fs::write(
        &settings,
        serde_json::json!({ "router": { "ignore_pour_layers": ignored } }).to_string(),
    )
    .expect("the settings file is written");
    let (stdout, stderr, code) = run(&[
        "--settings",
        &settings.to_string_lossy(),
        "info",
        &board.to_string_lossy(),
    ]);
    assert_eq!(code, 0, "info failed: {stderr}");
    let summary: serde_json::Value = serde_json::from_str(&stdout).expect("info emits JSON");
    let mut nets: Vec<String> = summary["nets"]
        .as_array()
        .expect("nets")
        .iter()
        .filter(|net| net["contains_plane"] == true)
        .map(|net| net["name"].as_str().expect("a name").to_string())
        .collect();
    nets.sort();
    (nets, stderr)
}

#[test]
fn zones_make_their_nets_plane_nets_unless_their_layers_are_ignored() {
    assert_eq!(plane_nets("pours-all", &[]).0, ["+5V", "GND"]);
    assert_eq!(
        plane_nets("pours-outer", &["F.Cu", "B.Cu"]).0,
        ["+5V", "GND"]
    );
    assert_eq!(plane_nets("pours-in1", &["In1.Cu"]).0, ["+5V"]);
    assert_eq!(plane_nets("pours-5v", &["F.Cu", "In2.Cu"]).0, ["GND"]);
}

#[test]
fn an_unknown_ignored_pour_layer_is_reported() {
    let (nets, stderr) = plane_nets("pours-typo", &["F.Cuu"]);
    assert_eq!(nets, ["+5V", "GND"]);
    assert!(
        stderr.contains("ignore_pour_layers names F.Cuu")
            && stderr.contains("F.Cu, In1.Cu, In2.Cu, B.Cu"),
        "expected the unknown layer and the real ones on stderr, got:\n{stderr}"
    );
}
