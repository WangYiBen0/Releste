use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_releste-entity-audit"))
        .args(args)
        .output()
        .expect("run releste-entity-audit")
}

fn path_arg(path: &Path) -> &str {
    path.to_str().expect("fixture path is UTF-8")
}

fn kind_report<'a>(
    report: &'a serde_json::Value,
    section: &str,
    kind: &str,
) -> &'a serde_json::Value {
    report[section]
        .as_array()
        .expect("kind array")
        .iter()
        .find(|entry| entry["kind"] == kind)
        .unwrap_or_else(|| panic!("{section} missing {kind}"))
}

#[test]
fn audits_entities_triggers_properties_and_status_counts() {
    let dump = fixture("audit.mapdump.json");
    let output = run(&[path_arg(&dump), "--json"]);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("JSON report on stdout");
    assert_eq!(report["dump_count"], 1);
    assert_eq!(report["room_count"], 2);
    assert_eq!(report["entity_total"], 7);
    assert_eq!(report["trigger_total"], 4);
    assert_eq!(report["entity_status_counts"]["supported"], 2);
    assert_eq!(report["entity_status_counts"]["partial"], 3);
    assert_eq!(report["entity_status_counts"]["placeholder"], 1);
    assert_eq!(report["entity_status_counts"]["unknown"], 1);
    assert_eq!(report["trigger_status_counts"]["supported"], 1);
    assert_eq!(report["trigger_status_counts"]["partial"], 2);
    assert_eq!(report["trigger_status_counts"]["unknown"], 1);

    let lamp = kind_report(&report, "entities", "lamp");
    assert_eq!(lamp["count"], 2);
    assert_eq!(lamp["status"], "supported");
    assert_eq!(lamp["properties"]["id"], 2);
    assert_eq!(lamp["properties"]["broken"], 2);
    let player = kind_report(&report, "entities", "player");
    assert_eq!(player["status"], "partial");
    let bird = kind_report(&report, "entities", "flutterbird");
    assert_eq!(bird["status"], "placeholder");
    let mystery = kind_report(&report, "entities", "mysteryThing");
    assert_eq!(mystery["status"], "unknown");
    let event = kind_report(&report, "triggers", "eventTrigger");
    assert_eq!(event["status"], "partial");
    assert_eq!(event["count"], 1);
}

#[test]
fn deny_fails_when_a_denied_status_is_present() {
    let dump = fixture("audit.mapdump.json");
    let output = run(&[path_arg(&dump), "--deny", "placeholder,unknown"]);
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("result: DENIED"), "{stdout}");
    assert!(stdout.contains("placeholder"), "{stdout}");
    assert!(stdout.contains("flutterbird"), "{stdout}");

    let allowed = run(&[path_arg(&dump), "--deny", "unsupported"]);
    assert!(
        allowed.status.success(),
        "stdout: {}",
        String::from_utf8_lossy(&allowed.stdout)
    );
    let allowed_stdout = String::from_utf8_lossy(&allowed.stdout);
    assert!(
        allowed_stdout.contains("denied statuses absent"),
        "{allowed_stdout}"
    );
}

#[test]
fn custom_manifest_overrides_builtin_classification() {
    let dump = fixture("audit.mapdump.json");
    let manifest = fixture("custom-manifest.json");
    let output = run(&[path_arg(&dump), "--manifest", path_arg(&manifest), "--json"]);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("JSON report on stdout");
    let mystery = kind_report(&report, "entities", "mysteryThing");
    assert_eq!(mystery["status"], "supported");
    assert_eq!(mystery["note"], "Custom test classification");
    assert_eq!(
        kind_report(&report, "entities", "lamp")["status"],
        "unknown"
    );
}

#[test]
fn bad_schema_and_bad_deny_are_input_errors() {
    let bad = fixture("bad-schema.mapdump.json");
    let output = run(&[path_arg(&bad), "--json"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("releste.mapdump.v1"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let dump = fixture("audit.mapdump.json");
    let output = run(&[path_arg(&dump), "--deny", "nonsense"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--deny"));
}
