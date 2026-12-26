use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_releste-map-compare"))
        .args(args)
        .output()
        .expect("run releste-map-compare")
}

fn path_arg(path: &Path) -> &str {
    path.to_str().expect("fixture path is UTF-8")
}

#[test]
fn matches_a_wrapped_gym_observation() {
    let releste = fixture("releste.mapdump.json");
    let external = fixture("geometry-match.json");
    let output = run(&[
        "--releste",
        path_arg(&releste),
        "--external",
        path_arg(&external),
        "--json",
    ]);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("JSON report on stdout");
    assert_eq!(report["matched"], true);
    assert_eq!(report["room"], "lvl_0");
    assert_eq!(report["cells_compared"], 2);
    assert_eq!(report["tile_mismatches"], 0);
    assert_eq!(report["bounds"]["max_error"], 0.0);
}

#[test]
fn reports_bounds_and_tile_mismatches_and_exits_one() {
    let releste = fixture("releste.mapdump.json");
    let external = fixture("geometry-mismatch.json");
    let output = run(&[
        "--releste",
        path_arg(&releste),
        "--external",
        path_arg(&external),
    ]);
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("result: MISMATCH"), "{stdout}");
    assert!(stdout.contains("tile (0, 0)"), "{stdout}");
    assert!(stdout.contains("bounds: external"), "{stdout}");
}

#[test]
fn bounds_tolerance_is_configurable_and_still_checks_tiles() {
    let releste = fixture("releste.mapdump.json");
    let external = fixture("geometry-bounds-mismatch.json");
    let strict = run(&[
        "--releste",
        path_arg(&releste),
        "--external",
        path_arg(&external),
        "--room",
        "lvl_0",
    ]);
    assert_eq!(strict.status.code(), Some(1));

    let tolerant = run(&[
        "--releste",
        path_arg(&releste),
        "--external",
        path_arg(&external),
        "--room",
        "lvl_0",
        "--tol",
        "1.0",
    ]);
    assert!(
        tolerant.status.success(),
        "stdout: {}",
        String::from_utf8_lossy(&tolerant.stdout)
    );
}

#[test]
fn room_override_selects_another_releste_room_and_can_be_used_for_bare_geometry() {
    let releste = fixture("releste.mapdump.json");
    let external = fixture("geometry-bounds-mismatch.json");
    let output = run(&[
        "--releste",
        path_arg(&releste),
        "--external",
        path_arg(&external),
        "--room",
        "lvl_1",
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("JSON report on stdout");
    assert_eq!(report["room"], "lvl_1");
    assert_eq!(report["external_room"], serde_json::Value::Null);
    assert_eq!(
        report["bounds"]["releste"],
        serde_json::json!([8.0, 0.0, 16.0, 8.0])
    );
}

#[test]
fn ambiguous_room_without_override_is_an_input_error() {
    let releste = fixture("releste.mapdump.json");
    let external = fixture("geometry-bounds-mismatch.json");
    let output = run(&[
        "--releste",
        path_arg(&releste),
        "--external",
        path_arg(&external),
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("--room"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn matches_spawn_entities_triggers_and_collider_rectangles() {
    let releste = fixture("releste-observations.mapdump.json");
    let external = fixture("observation-match.json");
    let output = run(&[
        "--releste",
        path_arg(&releste),
        "--external",
        path_arg(&external),
        "--json",
    ]);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("JSON report on stdout");
    assert_eq!(report["matched"], true);
    assert_eq!(report["spawn"]["compared"], true);
    assert_eq!(report["spawn"]["matched"], true);
    assert_eq!(report["spawn"]["releste_spawn_count"], 2);
    assert_eq!(report["entities"]["external_present"], true);
    assert_eq!(report["entities"]["matched_pairs"], 3);
    assert_eq!(report["entities"]["collider_compared"], 2);
    assert_eq!(report["triggers"]["matched_pairs"], 2);
    assert_eq!(report["triggers"]["collider_compared"], 2);
    assert_eq!(report["unmapped_external_types"]["Monocle.Entity"], 1);
    assert_eq!(report["unmapped_releste_entities"]["mysteryThing"], 1);
}

#[test]
fn reports_spawn_and_collider_mismatches_and_exits_one() {
    let releste = fixture("releste-observations.mapdump.json");
    let external = fixture("observation-mismatch.json");
    let output = run(&[
        "--releste",
        path_arg(&releste),
        "--external",
        path_arg(&external),
    ]);
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("spawn: MISMATCH"), "{stdout}");
    assert!(stdout.contains("entities: MISMATCH"), "{stdout}");
    assert!(stdout.contains("collider: external world"), "{stdout}");
    assert!(
        stdout.contains("unmatched releste: WindTrigger `windTrigger`"),
        "{stdout}"
    );
}

#[test]
fn bare_geometry_reports_entities_and_triggers_as_uncompared() {
    let releste = fixture("releste-observations.mapdump.json");
    let external = fixture("geometry-bare-observations.json");
    let output = run(&[
        "--releste",
        path_arg(&releste),
        "--external",
        path_arg(&external),
        "--json",
    ]);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("JSON report on stdout");
    assert_eq!(report["matched"], true);
    assert_eq!(report["entities"]["external_present"], false);
    assert_eq!(report["triggers"]["external_present"], false);
    assert_eq!(report["spawn"]["compared"], false);
}
