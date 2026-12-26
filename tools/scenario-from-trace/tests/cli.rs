use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_releste-scenario-from-trace"))
        .args(args)
        .output()
        .expect("run releste-scenario-from-trace")
}

fn path_arg(path: &Path) -> &str {
    path.to_str().expect("fixture path is UTF-8")
}

#[test]
fn bundle_inputs_become_merged_scenario_segments() {
    let external = fixture("bundle.trace.json");
    let output = run(&[
        "--external",
        path_arg(&external),
        "--map",
        "0-Intro.map",
        "--trace",
        "out.jsonl",
        "--note",
        "bundle import",
    ]);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).expect("UTF-8 TOML");
    let scenario: toml::Value = toml::from_str(&text).expect("valid TOML");
    let meta = scenario["scenario"].as_table().expect("scenario table");
    assert_eq!(meta["ticks"].as_integer(), Some(4));
    assert_eq!(meta["map"].as_str(), Some("0-Intro.map"));
    assert_eq!(meta["trace"].as_str(), Some("out.jsonl"));
    assert_eq!(meta["note"].as_str(), Some("bundle import"));
    let inputs = scenario["input"].as_array().expect("input array");
    assert_eq!(inputs.len(), 3);
    assert_eq!(inputs[0]["from"].as_integer(), Some(1));
    assert_eq!(inputs[0]["to"].as_integer(), Some(2));
    assert_eq!(inputs[0]["right"].as_bool(), Some(true));
    assert_eq!(inputs[0]["jump"].as_bool(), Some(true));
    assert_eq!(inputs[1]["from"].as_integer(), Some(3));
    assert_eq!(inputs[1]["down"].as_bool(), Some(true));
    assert_eq!(inputs[1]["dash"].as_bool(), Some(true));
    assert_eq!(inputs[1]["grab"].as_bool(), Some(true));
    assert_eq!(inputs[2]["from"].as_integer(), Some(4));
    assert_eq!(inputs[2]["to"].as_integer(), Some(4));
    assert_eq!(inputs[2]["jump"].as_bool(), Some(true));
}

#[test]
fn tas_jsonl_skips_non_level_and_playerless_rows() {
    let external = fixture("tas.trace.jsonl");
    let output = run(&["--external", path_arg(&external), "--note", "tas import"]);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).expect("UTF-8 TOML");
    let scenario: toml::Value = toml::from_str(&text).expect("valid TOML");
    assert_eq!(scenario["scenario"]["ticks"].as_integer(), Some(3));
    let inputs = scenario["input"].as_array().expect("input array");
    assert_eq!(inputs.len(), 3);
    assert_eq!(inputs[0]["right"].as_bool(), Some(true));
    assert_eq!(inputs[0]["jump"].as_bool(), Some(true));
    assert_eq!(inputs[1]["up"].as_bool(), Some(true));
    assert_eq!(inputs[1]["grab"].as_bool(), Some(true));
    assert_eq!(inputs[2]["down"].as_bool(), Some(true));
    assert_eq!(inputs[2]["dash"].as_bool(), Some(true));
}

#[test]
fn writes_scenario_to_file_and_prints_summary() {
    let external = fixture("bundle.trace.json");
    let out = std::env::temp_dir().join(format!(
        "releste-scenario-from-trace-{}.toml",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&out);
    let output = run(&["--external", path_arg(&external), "--out", path_arg(&out)]);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("4 tick(s)"), "{stdout}");
    assert!(stdout.contains("3 input segment(s)"), "{stdout}");
    let written = std::fs::read_to_string(&out).expect("scenario written");
    assert!(written.contains("[scenario]"));
    let _ = std::fs::remove_file(&out);
}

#[test]
fn malformed_trace_is_an_input_error() {
    let external = fixture("bundle.trace.json");
    let text = std::fs::read_to_string(&external).unwrap();
    let broken = text.replace(
        "\"format\": \"celeste-next-gym-trace\"",
        "\"format\": \"other\"",
    );
    let out = std::env::temp_dir().join(format!(
        "releste-scenario-from-trace-bad-{}.json",
        std::process::id()
    ));
    std::fs::write(&out, broken).unwrap();
    let output = run(&["--external", path_arg(&out)]);
    let _ = std::fs::remove_file(&out);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("format"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
