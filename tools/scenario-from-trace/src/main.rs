//! Convert inputs from a `celeste-next-gym` trace into a Releste scenario TOML.
//!
//! Releste's `--script` command replays a TOML scenario from a fresh session
//! and can write a `releste.trace.v2` JSONL trace (`crates/game/src/devtools.rs`).
//! This tool bridges the input side of a `celeste-next-gym-trace` v1 bundle or
//! a `TasFrameTrace` JSONL file: it maps the external per-frame inputs to
//! Releste's key booleans and merges consecutive equal states into `[[input]]`
//! segments. The resulting scenario can then be run by the game and its trace
//! compared with the external trace using `releste-trace-compare`.
//!
//! It only translates inputs, never states and never aligns spawn/room state:
//! the external and Releste sessions must still start from compatible state
//! before the resulting trace is meaningful.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use clap::Parser;
use serde::Deserialize;
use serde_json::Value;

const EXTERNAL_FORMAT: &str = "celeste-next-gym-trace";
const EXTERNAL_VERSION: u32 = 1;

#[derive(Debug, Parser)]
#[command(
    name = "releste-scenario-from-trace",
    about = "Convert celeste-next-gym trace inputs into a Releste scenario TOML"
)]
struct Args {
    /// celeste-next-gym trace: v1 bundle JSON or TasFrameTrace JSONL
    #[arg(long, value_name = "PATH")]
    external: PathBuf,

    /// Write the scenario TOML here; without it the TOML is printed to stdout
    #[arg(long, value_name = "PATH")]
    out: Option<PathBuf>,

    /// Optional `[scenario] map = ...` value (e.g. `0-Intro.map`)
    #[arg(long, value_name = "NAME")]
    map: Option<String>,

    /// Optional `[scenario] trace = ...` output path for `releste --script`
    #[arg(long, value_name = "PATH")]
    trace: Option<PathBuf>,

    /// Optional `[scenario] note = ...` value
    #[arg(long, value_name = "TEXT")]
    note: Option<String>,
}

/// One Releste frame's key state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct KeyState {
    left: bool,
    right: bool,
    up: bool,
    down: bool,
    jump: bool,
    dash: bool,
    grab: bool,
}

impl KeyState {
    fn any(self) -> bool {
        self.left || self.right || self.up || self.down || self.jump || self.dash || self.grab
    }
}

#[derive(Debug)]
struct Segment {
    from: usize,
    to: usize,
    state: KeyState,
}

#[derive(Debug, Default)]
struct ParsedTrace {
    frames: Vec<KeyState>,
    skipped_rows: usize,
}

#[derive(Debug)]
struct Summary {
    source_kind: &'static str,
    frames: usize,
    skipped_rows: usize,
    segments: usize,
}

fn main() -> ExitCode {
    let args = Args::parse();
    match run(&args) {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::from(2)
        }
    }
}

fn run(args: &Args) -> Result<Summary> {
    let text = fs::read_to_string(&args.external)
        .with_context(|| format!("failed to read external trace {}", args.external.display()))?;
    let at = args.external.display().to_string();
    let (parsed, source_kind) = parse_external(&text, &at)?;
    let segments = merge_segments(&parsed.frames);
    let note = args
        .note
        .clone()
        .unwrap_or_else(|| format!("inputs imported from {source_kind}"));
    let scenario = render_scenario(
        parsed.frames.len(),
        &segments,
        args.map.as_deref(),
        args.trace.as_deref(),
        &note,
    );
    let summary = Summary {
        source_kind,
        frames: parsed.frames.len(),
        skipped_rows: parsed.skipped_rows,
        segments: segments.len(),
    };
    match &args.out {
        Some(path) => {
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create scenario directory {}", parent.display())
                })?;
            }
            fs::write(path, scenario)
                .with_context(|| format!("failed to write scenario {}", path.display()))?;
            println!(
                "scenario written to {}: {} tick(s), {} input segment(s), skipped {} external row(s) ({})",
                path.display(),
                summary.frames,
                summary.segments,
                summary.skipped_rows,
                summary.source_kind
            );
        }
        None => print!("{scenario}"),
    }
    Ok(summary)
}

fn parse_external(text: &str, at: &str) -> Result<(ParsedTrace, &'static str)> {
    let first = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| anyhow!("{at}: external trace is empty"))?;
    let looks_like_bundle =
        first == "{" || (first.starts_with('{') && first.contains(EXTERNAL_FORMAT));
    if looks_like_bundle {
        Ok((parse_bundle(text, at)?, "celeste-next-gym-trace v1 bundle"))
    } else {
        Ok((parse_tas_jsonl(text, at)?, "TasFrameTrace JSONL"))
    }
}

#[derive(Debug, Deserialize)]
struct Bundle {
    format: String,
    version: u32,
    inputs: Vec<Value>,
    states: Vec<Value>,
}

fn parse_bundle(text: &str, at: &str) -> Result<ParsedTrace> {
    let bundle: Bundle =
        serde_json::from_str(text).with_context(|| format!("{at}: invalid v1 trace bundle"))?;
    ensure!(
        bundle.format == EXTERNAL_FORMAT,
        "{at}: expected format `{EXTERNAL_FORMAT}`, got {:?}",
        bundle.format
    );
    ensure!(
        bundle.version == EXTERNAL_VERSION,
        "{at}: unsupported trace version {} (expected {EXTERNAL_VERSION})",
        bundle.version
    );
    ensure!(
        bundle.states.len() == bundle.inputs.len() + 1,
        "{at}: states length {} must equal inputs length {} + 1",
        bundle.states.len(),
        bundle.inputs.len()
    );
    let mut frames = Vec::with_capacity(bundle.inputs.len());
    for (index, value) in bundle.inputs.iter().enumerate() {
        let input_at = format!("{at}: inputs[{index}]");
        let object = value
            .as_object()
            .ok_or_else(|| anyhow!("{input_at}: input must be an object"))?;
        let move_x = parse_axis(object, "move_x", &input_at)?;
        let move_y = parse_axis(object, "move_y", &input_at)?;
        let jump = parse_bool(object, "jump_held", &input_at)?
            || parse_bool(object, "jump_pressed", &input_at)?;
        let dash = parse_bool(object, "dash_pressed", &input_at)?
            || parse_bool(object, "crouch_dash_pressed", &input_at)?;
        let grab = parse_bool(object, "grab_held", &input_at)?;
        if object.contains_key("talk_pressed") {
            let _ = parse_bool(object, "talk_pressed", &input_at)?;
        }
        frames.push(map_input(move_x, move_y, jump, dash, grab));
    }
    Ok(ParsedTrace {
        frames,
        skipped_rows: 0,
    })
}

fn parse_tas_jsonl(text: &str, at: &str) -> Result<ParsedTrace> {
    let mut frames = Vec::new();
    let mut skipped_rows = 0usize;
    for (index, line) in text.lines().enumerate() {
        let line_no = index + 1;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let row_at = format!("{at}:{line_no}");
        let value: Value = serde_json::from_str(trimmed)
            .with_context(|| format!("{row_at}: invalid TasFrameTrace JSON row"))?;
        let object = value
            .as_object()
            .ok_or_else(|| anyhow!("{row_at}: row must be a JSON object"))?;
        let Some(scene) = object.get("scene").and_then(Value::as_str) else {
            skipped_rows += 1;
            continue;
        };
        if scene != "Level" {
            skipped_rows += 1;
            continue;
        }
        let Some(player) = object.get("p") else {
            skipped_rows += 1;
            continue;
        };
        ensure!(player.is_object(), "{row_at}: `p` must be an object");
        let input = object
            .get("in")
            .ok_or_else(|| anyhow!("{row_at}: Level row is missing `in` object"))?;
        let input = input
            .as_object()
            .ok_or_else(|| anyhow!("{row_at}: `in` must be an object"))?;
        let move_x = parse_axis(input, "mx", &row_at)?;
        let move_y = parse_axis(input, "my", &row_at)?;
        let jump = optional_bool(input, "jump", &row_at)?
            || optional_bool(input, "jumpP0", &row_at)?
            || optional_bool(input, "jumpP", &row_at)?;
        let dash = optional_bool(input, "dash", &row_at)?
            || optional_bool(input, "dashP0", &row_at)?
            || optional_bool(input, "dashP", &row_at)?
            || optional_bool(input, "cdash", &row_at)?
            || optional_bool(input, "cdashP0", &row_at)?
            || optional_bool(input, "cdashP", &row_at)?;
        let grab = optional_bool(input, "grab", &row_at)?;
        frames.push(map_input(move_x, move_y, jump, dash, grab));
    }
    Ok(ParsedTrace {
        frames,
        skipped_rows,
    })
}

fn parse_axis(object: &serde_json::Map<String, Value>, key: &str, at: &str) -> Result<i8> {
    let value = object
        .get(key)
        .ok_or_else(|| anyhow!("{at}: missing `{key}`"))?;
    let value = value
        .as_i64()
        .ok_or_else(|| anyhow!("{at}: `{key}` must be -1, 0, or 1"))?;
    match value {
        -1 => Ok(-1),
        0 => Ok(0),
        1 => Ok(1),
        _ => bail!("{at}: `{key}` must be -1, 0, or 1, got {value}"),
    }
}

fn parse_bool(object: &serde_json::Map<String, Value>, key: &str, at: &str) -> Result<bool> {
    let value = object
        .get(key)
        .ok_or_else(|| anyhow!("{at}: missing `{key}`"))?;
    value
        .as_bool()
        .ok_or_else(|| anyhow!("{at}: `{key}` must be a boolean"))
}

fn optional_bool(object: &serde_json::Map<String, Value>, key: &str, at: &str) -> Result<bool> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(value) => value
            .as_bool()
            .ok_or_else(|| anyhow!("{at}: `{key}` must be a boolean or null")),
    }
}

fn map_input(move_x: i8, move_y: i8, jump: bool, dash: bool, grab: bool) -> KeyState {
    // Vanilla `Celeste.Input.MoveX`/`MoveY`: negative = left/up, positive =
    // right/down (`references/Celeste.exe.cs.d/Celeste/Input.cs:140-148`).
    KeyState {
        left: move_x < 0,
        right: move_x > 0,
        up: move_y < 0,
        down: move_y > 0,
        jump,
        dash,
        grab,
    }
}

fn merge_segments(frames: &[KeyState]) -> Vec<Segment> {
    let mut segments = Vec::new();
    let mut start = 0usize;
    while start < frames.len() {
        let state = frames[start];
        let mut end = start + 1;
        while end < frames.len() && frames[end] == state {
            end += 1;
        }
        if state.any() {
            segments.push(Segment {
                from: start + 1,
                to: end,
                state,
            });
        }
        start = end;
    }
    segments
}

fn render_scenario(
    ticks: usize,
    segments: &[Segment],
    map: Option<&str>,
    trace: Option<&Path>,
    note: &str,
) -> String {
    let mut out = String::new();
    out.push_str("# Generated by releste-scenario-from-trace.\n");
    out.push_str("# Inputs only: starting state/spawn must match before trace comparison.\n\n");
    out.push_str("[scenario]\n");
    out.push_str(&format!("ticks = {ticks}\n"));
    if let Some(map) = map {
        out.push_str(&format!("map = {}\n", toml_string(map)));
    }
    if let Some(trace) = trace {
        out.push_str(&format!(
            "trace = {}\n",
            toml_string(&trace.to_string_lossy())
        ));
    }
    out.push_str(&format!("note = {}\n", toml_string(note)));
    for segment in segments {
        out.push_str("\n[[input]]\n");
        out.push_str(&format!("from = {}\n", segment.from));
        out.push_str(&format!("to = {}\n", segment.to));
        let state = segment.state;
        for (key, enabled) in [
            ("left", state.left),
            ("right", state.right),
            ("up", state.up),
            ("down", state.down),
            ("jump", state.jump),
            ("dash", state.dash),
            ("grab", state.grab),
        ] {
            if enabled {
                out.push_str(&format!("{key} = true\n"));
            }
        }
    }
    out
}

fn toml_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_consecutive_states_and_omits_idle_segments() {
        let idle = KeyState::default();
        let right = KeyState {
            right: true,
            ..KeyState::default()
        };
        let right_jump = KeyState {
            right: true,
            jump: true,
            ..KeyState::default()
        };
        let frames = [idle, right, right, right_jump, idle, right, right];
        let segments = merge_segments(&frames);
        assert_eq!(segments.len(), 3);
        assert_eq!((segments[0].from, segments[0].to), (2, 3));
        assert_eq!(segments[0].state, right);
        assert_eq!((segments[1].from, segments[1].to), (4, 4));
        assert_eq!(segments[1].state, right_jump);
        assert_eq!((segments[2].from, segments[2].to), (6, 7));
    }

    #[test]
    fn parses_bundle_inputs_and_maps_edges_to_held_state() {
        let text = r#"{
            "format": "celeste-next-gym-trace",
            "version": 1,
            "inputs": [
                {"move_x": -1, "move_y": -1, "jump_pressed": true, "jump_held": true,
                 "dash_pressed": false, "crouch_dash_pressed": true, "grab_held": false},
                {"move_x": 0, "move_y": 1, "jump_pressed": false, "jump_held": false,
                 "dash_pressed": false, "crouch_dash_pressed": false, "grab_held": true}
            ],
            "states": [{}, {}, {}]
        }"#;
        let parsed = parse_bundle(text, "test").unwrap();
        assert_eq!(parsed.frames.len(), 2);
        assert_eq!(
            parsed.frames[0],
            KeyState {
                left: true,
                up: true,
                jump: true,
                dash: true,
                ..KeyState::default()
            }
        );
        assert_eq!(
            parsed.frames[1],
            KeyState {
                down: true,
                grab: true,
                ..KeyState::default()
            }
        );
    }

    #[test]
    fn parses_tas_rows_skipping_non_level_and_missing_player() {
        let text = r#"{"scene":"Overworld OuiChapterPanel"}
{"scene":"Level","sid":"x","room":"1","in":{"mx":1,"my":0,"jump":true,"jumpP0":false,"dash":false,"grab":false},"p":{"Position":[0,0]}}
{"scene":"Level","sid":"x","room":"1","in":{"mx":0,"my":0,"jump":false,"dash":false,"grab":false}}
"#;
        let parsed = parse_tas_jsonl(text, "test").unwrap();
        assert_eq!(parsed.skipped_rows, 2);
        assert_eq!(parsed.frames.len(), 1);
        assert!(parsed.frames[0].right);
        assert!(parsed.frames[0].jump);
    }

    #[test]
    fn renders_escaped_scenario_toml() {
        let state = KeyState {
            left: true,
            dash: true,
            ..KeyState::default()
        };
        let segments = vec![Segment {
            from: 1,
            to: 3,
            state,
        }];
        let text = render_scenario(
            3,
            &segments,
            Some("a\"b.map"),
            Some(Path::new("out\\t.jsonl")),
            "line\nnote",
        );
        assert!(text.contains("ticks = 3\n"));
        assert!(text.contains("map = \"a\\\"b.map\"\n"));
        assert!(text.contains("trace = \"out\\\\t.jsonl\"\n"));
        assert!(text.contains("note = \"line\\nnote\"\n"));
        assert!(text.contains("from = 1\nto = 3\nleft = true\ndash = true\n"));
        assert!(!text.contains("right = true"));
    }

    #[test]
    fn rejects_invalid_axes_and_missing_fields() {
        let bad = r#"{"format":"celeste-next-gym-trace","version":1,
            "inputs":[{"move_x":2,"move_y":0,"jump_pressed":false,"jump_held":false,
                       "dash_pressed":false,"crouch_dash_pressed":false,"grab_held":false}],
            "states":[{},{}]}"#;
        assert!(parse_bundle(bad, "test").is_err());
        let missing =
            r#"{"format":"celeste-next-gym-trace","version":1,"inputs":[{}],"states":[{},{}]}"#;
        assert!(parse_bundle(missing, "test").is_err());
    }
}
