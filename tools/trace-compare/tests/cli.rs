use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_releste-trace-compare"))
        .args(args)
        .output()
        .expect("run releste-trace-compare")
}

fn path_arg(path: &Path) -> &str {
    path.to_str().expect("fixture path is UTF-8")
}

#[test]
fn matches_a_next_gym_bundle_and_skips_its_initial_state() {
    let releste = fixture("releste.trace.jsonl");
    let external = fixture("bundle.trace.json");
    let output = run(&[
        "--releste",
        path_arg(&releste),
        "--external",
        path_arg(&external),
    ]);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("result: matched"), "{stdout}");
    assert!(stdout.contains("2 frame(s) compared"), "{stdout}");
}

#[test]
fn matches_tas_jsonl_after_skipping_non_level_and_playerless_rows() {
    let releste = fixture("releste.trace.jsonl");
    let external = fixture("tas.trace.jsonl");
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
    assert_eq!(report["compared_frames"], 2);
    assert_eq!(report["external_rows_skipped"], 2);
}

#[test]
fn reports_the_first_mismatch_and_exits_one() {
    let releste = fixture("releste-mismatch.trace.jsonl");
    let external = fixture("bundle.trace.json");
    let output = run(&[
        "--releste",
        path_arg(&releste),
        "--external",
        path_arg(&external),
    ]);
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("result: MISMATCH"), "{stdout}");
    assert!(stdout.contains("first mismatch: frame 1"), "{stdout}");
    assert!(stdout.contains("position"), "{stdout}");
    assert!(stdout.contains("error 1.000000"), "{stdout}");
}

#[test]
fn reports_a_death_mismatch_from_v2_traces() {
    let releste = fixture("releste-dead.trace.jsonl");
    let external = fixture("bundle.trace.json");
    let output = run(&[
        "--releste",
        path_arg(&releste),
        "--external",
        path_arg(&external),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("JSON report on stdout");
    assert_eq!(report["matched"], false);
    assert_eq!(report["mismatches"][0]["fields"][0]["field"], "death");
    assert_eq!(report["field_mismatch_counts"]["death"], 1);
    assert!(
        report["uncompared_fields"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "v2 trace should provide death, got {}",
        report["uncompared_fields"]
    );
}

#[test]
fn loosened_tolerance_accepts_the_fixed_point_offset() {
    let releste = fixture("releste-mismatch.trace.jsonl");
    let external = fixture("bundle.trace.json");
    let output = run(&[
        "--releste",
        path_arg(&releste),
        "--external",
        path_arg(&external),
        "--tol",
        "2.0",
    ]);
    assert!(
        output.status.success(),
        "stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn reports_room_segments_and_unsupported_states() {
    let releste = fixture("releste-segments.trace.jsonl");
    let external = fixture("tas-segments.trace.jsonl");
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
    assert_eq!(report["releste_rooms"].as_array().unwrap().len(), 2);
    assert_eq!(report["releste_rooms"][0]["room"], "lvl_0");
    assert_eq!(report["releste_rooms"][0]["frames"], 1);
    assert_eq!(report["releste_rooms"][1]["room"], "lvl_1");
    assert_eq!(report["releste_rooms"][1]["mismatched_frames"], 0);
    assert_eq!(report["external_segments"].as_array().unwrap().len(), 2);
    assert_eq!(report["external_segments"][0]["room"], "lvl_0");
    assert_eq!(report["external_segments"][0]["sid"], "Celeste/0-Intro");
    assert_eq!(report["external_segments"][0]["mode"], 0);
    assert_eq!(report["unsupported_releste_states"]["3 (Swim)"], 1);
    assert_eq!(report["unsupported_external_states"]["3 (Swim)"], 1);
    // The fixture is a legacy v1 trace without `dead`; death is reported as
    // uncompared instead of pretending the old trace agreed.
    assert_eq!(report["uncompared_fields"], serde_json::json!(["death"]));

    let human = run(&[
        "--releste",
        path_arg(&releste),
        "--external",
        path_arg(&external),
    ]);
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("releste room segments:"), "{stdout}");
    assert!(
        stdout.contains("unsupported states in releste trace"),
        "{stdout}"
    );
    assert!(stdout.contains("3 (Swim) x1"), "{stdout}");
}
