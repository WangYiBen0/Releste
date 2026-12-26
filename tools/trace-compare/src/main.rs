//! Compare a Releste JSONL trace with a `celeste-next-gym` trace.
//!
//! The external project has two trace shapes:
//! - `celeste-next-gym-trace` v1 JSON (`interactive-recorder`): `states[0]` is
//!   the initial state and each later state follows one input frame.
//! - `TasFrameTrace` JSONL: one executed frame per line, with the raw `p`
//!   player fields and a top-level `state` name.
//!
//! Releste's `releste.trace.v2` JSONL records one snapshot per tick after the
//! tick runs (`tick` is 1-based). Legacy `releste.trace.v1` traces are also
//! accepted. This tool normalizes both sides into the
//! nine-field comparison surface (position, speed, state, facing, dashes,
//! stamina, grounded, ducking, death), applying the Releste anchor offset and
//! px/tick -> px/s conversion. It never drives the game and never reads assets.
//!
//! This is a diagnostic, not a parity gate: Releste deliberately uses `Fx`
//! fixed-point simulation and a 1/2 px collision step, so some error is
//! expected and must be classified before tightening a tolerance.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use clap::Parser;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const RELESTE_SCHEMA_V1: &str = "releste.trace.v1";
const RELESTE_SCHEMA: &str = "releste.trace.v2";
const RELESTE_SCHEMAS: &[&str] = &[RELESTE_SCHEMA_V1, RELESTE_SCHEMA];
const EXTERNAL_FORMAT: &str = "celeste-next-gym-trace";
const EXTERNAL_VERSION: u32 = 1;

/// Releste stores the hitbox top-left; vanilla `Player.Position` is its bottom
/// centre. The collision box is 8x11 (`docs/player-parity.md` 2).
const ANCHOR_X: f64 = 4.0;
const ANCHOR_Y: f64 = 11.0;

/// Player states Releste's simulation actually dispatches on: Normal, Climb
/// and Dash (`crates/game/src/player.rs` module docs). Any other state id in
/// either trace is reported as unsupported rather than silently accepted.
const IMPLEMENTED_STATES: &[i64] = &[0, 1, 2];

#[derive(Debug, Parser)]
#[command(
    name = "releste-trace-compare",
    about = "Compare Releste trace JSONL against a celeste-next-gym trace"
)]
struct Args {
    /// Releste trace JSONL (`releste --headless --trace ...` or scenario trace)
    #[arg(long, value_name = "PATH")]
    releste: PathBuf,

    /// celeste-next-gym trace: v1 bundle JSON or TasFrameTrace JSONL
    #[arg(long, value_name = "PATH")]
    external: PathBuf,

    /// Absolute tolerance for position (px), speed (px/s), and stamina
    #[arg(long, default_value_t = 0.01)]
    tol: f64,

    /// Maximum number of mismatching frames kept in the report
    #[arg(long, default_value_t = 5)]
    max_diffs: usize,

    /// Print one JSON report on stdout instead of the human summary
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    let args = Args::parse();
    match run(&args) {
        Ok(report) => {
            if args.json {
                match serde_json::to_string_pretty(&report) {
                    Ok(text) => println!("{text}"),
                    Err(error) => {
                        eprintln!("error: failed to encode report: {error}");
                        return ExitCode::from(2);
                    }
                }
            } else {
                print_human(&report);
            }
            if report.matched {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::from(2)
        }
    }
}

fn run(args: &Args) -> Result<Report> {
    ensure!(
        args.tol.is_finite() && args.tol >= 0.0,
        "--tol must be a finite, non-negative number"
    );
    compare_traces(&args.releste, &args.external, args.tol, args.max_diffs)
}

// ---------------------------------------------------------------------------
// Releste JSONL
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct RelesteFrame {
    tick: u64,
    room: Option<String>,
    x: f64,
    y: f64,
    vx_ps: f64,
    vy_ps: f64,
    on_ground: bool,
    facing: i64,
    state: i64,
    dashes: i64,
    stamina: f64,
    ducking: bool,
    dead: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct RelesteRow {
    tick: u64,
    #[serde(default)]
    room: Option<String>,
    x: f64,
    y: f64,
    vx_ps: f64,
    vy_ps: f64,
    on_ground: bool,
    facing: i64,
    state: i64,
    dashes: i64,
    stamina: f64,
    ducking: bool,
    #[serde(default)]
    dead: Option<bool>,
}

struct RelesteSource {
    path: PathBuf,
    reader: BufReader<File>,
    line_no: u64,
}

impl RelesteSource {
    fn open(path: &Path) -> Result<Self> {
        let file = File::open(path)
            .with_context(|| format!("failed to open Releste trace {}", path.display()))?;
        let mut reader = BufReader::new(file);
        let mut line_no = 0u64;
        let banner_line = loop {
            let mut line = String::new();
            let read = reader
                .read_line(&mut line)
                .with_context(|| format!("failed to read {}", path.display()))?;
            ensure!(
                read > 0,
                "{}: Releste trace has no schema banner",
                path.display()
            );
            line_no += 1;
            if !line.trim().is_empty() {
                break line;
            }
        };
        let banner: Value = serde_json::from_str(banner_line.trim())
            .with_context(|| format!("{}:{line_no}: invalid trace banner", path.display()))?;
        let schema = banner.get("schema").and_then(Value::as_str);
        ensure!(
            schema.is_some_and(|name| RELESTE_SCHEMAS.contains(&name)),
            "{}:{line_no}: expected trace schema `{RELESTE_SCHEMA}` (or legacy `{RELESTE_SCHEMA_V1}`), got {:?}",
            path.display(),
            schema
        );
        Ok(Self {
            path: path.to_path_buf(),
            reader,
            line_no,
        })
    }

    fn next_frame(&mut self) -> Result<Option<RelesteFrame>> {
        loop {
            let mut line = String::new();
            let read = self
                .reader
                .read_line(&mut line)
                .with_context(|| format!("failed to read {}", self.path.display()))?;
            if read == 0 {
                return Ok(None);
            }
            self.line_no += 1;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let row: RelesteRow = serde_json::from_str(trimmed).with_context(|| {
                format!(
                    "{}:{}: invalid Releste snapshot",
                    self.path.display(),
                    self.line_no
                )
            })?;
            let at = format!("{}:{}", self.path.display(), self.line_no);
            ensure_finite(&at, "x", row.x)?;
            ensure_finite(&at, "y", row.y)?;
            ensure_finite(&at, "vx_ps", row.vx_ps)?;
            ensure_finite(&at, "vy_ps", row.vy_ps)?;
            ensure_finite(&at, "stamina", row.stamina)?;
            ensure!(
                row.facing == -1 || row.facing == 1,
                "{at}: facing must be -1 or 1, got {}",
                row.facing
            );
            return Ok(Some(RelesteFrame {
                tick: row.tick,
                room: row.room,
                x: row.x,
                y: row.y,
                vx_ps: row.vx_ps,
                vy_ps: row.vy_ps,
                on_ground: row.on_ground,
                facing: row.facing,
                state: row.state,
                dashes: row.dashes,
                stamina: row.stamina,
                ducking: row.ducking,
                dead: row.dead,
            }));
        }
    }
}

// ---------------------------------------------------------------------------
// celeste-next-gym traces
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
enum StateValue {
    Id(i64),
    Name(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Serialize)]
struct SegmentKey {
    #[serde(skip_serializing_if = "Option::is_none")]
    sid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    room: Option<String>,
}

#[derive(Debug, Clone)]
struct ExternalFrame {
    label: Option<i64>,
    segment: SegmentKey,
    pos: [f64; 2],
    speed: [f64; 2],
    state: StateValue,
    facing: i64,
    dashes: i64,
    stamina: f64,
    on_ground: bool,
    ducking: Option<bool>,
    dead: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct Bundle {
    format: String,
    version: u32,
    #[serde(default)]
    map: Option<BundleMap>,
    inputs: Vec<Value>,
    states: Vec<BundleState>,
}

#[derive(Debug, Deserialize)]
struct BundleMap {
    #[serde(default)]
    sid: Option<String>,
    #[serde(default)]
    room: Option<String>,
}

#[derive(Debug, Deserialize)]
struct BundleState {
    #[serde(default)]
    frame: Option<i64>,
    pos: [f64; 2],
    speed: [f64; 2],
    state: Value,
    facing: Value,
    dashes: i64,
    stamina: f64,
    on_ground: bool,
    #[serde(default)]
    ducking: Option<bool>,
    #[serde(default)]
    dead: Option<bool>,
}

impl BundleState {
    fn into_frame(self, label: i64, segment: SegmentKey, at: &str) -> Result<ExternalFrame> {
        for (index, value) in self.pos.iter().enumerate() {
            ensure_finite(at, &format!("pos[{index}]"), *value)?;
        }
        for (index, value) in self.speed.iter().enumerate() {
            ensure_finite(at, &format!("speed[{index}]"), *value)?;
        }
        ensure_finite(at, "stamina", self.stamina)?;
        Ok(ExternalFrame {
            label: Some(label),
            segment,
            pos: self.pos,
            speed: self.speed,
            state: parse_state(&self.state, at)?,
            facing: parse_facing(&self.facing, at)?,
            dashes: self.dashes,
            stamina: self.stamina,
            on_ground: self.on_ground,
            ducking: self.ducking,
            dead: self.dead,
        })
    }
}

enum ExternalSource {
    Bundle {
        frames: std::vec::IntoIter<ExternalFrame>,
        skipped: usize,
    },
    TasJsonl {
        path: PathBuf,
        reader: BufReader<File>,
        pending: Option<String>,
        line_no: u64,
        skipped: usize,
    },
}

impl ExternalSource {
    fn open(path: &Path) -> Result<Self> {
        let file = File::open(path)
            .with_context(|| format!("failed to open external trace {}", path.display()))?;
        let mut probe = BufReader::new(file);
        let first: String;
        let mut first_line_no = 0u64;
        loop {
            let mut line = String::new();
            let read = probe
                .read_line(&mut line)
                .with_context(|| format!("failed to read {}", path.display()))?;
            ensure!(read > 0, "{}: external trace is empty", path.display());
            first_line_no += 1;
            if !line.trim().is_empty() {
                first = line;
                break;
            }
        }
        let trimmed = first.trim();
        let looks_like_bundle =
            trimmed == "{" || (trimmed.starts_with('{') && trimmed.contains(EXTERNAL_FORMAT));
        if looks_like_bundle {
            let file =
                File::open(path).with_context(|| format!("failed to reopen {}", path.display()))?;
            let bundle: Bundle = serde_json::from_reader(BufReader::new(file))
                .with_context(|| format!("{}: invalid v1 trace bundle", path.display()))?;
            ensure!(
                bundle.format == EXTERNAL_FORMAT,
                "{}: expected format `{EXTERNAL_FORMAT}`, got {:?}",
                path.display(),
                bundle.format
            );
            ensure!(
                bundle.version == EXTERNAL_VERSION,
                "{}: unsupported trace version {} (expected {EXTERNAL_VERSION})",
                path.display(),
                bundle.version
            );
            ensure!(
                bundle.states.len() == bundle.inputs.len() + 1,
                "{}: states length {} must equal inputs length {} + 1",
                path.display(),
                bundle.states.len(),
                bundle.inputs.len()
            );
            let segment = SegmentKey {
                sid: bundle.map.as_ref().and_then(|map| map.sid.clone()),
                mode: None,
                room: bundle.map.as_ref().and_then(|map| map.room.clone()),
            };
            let mut frames = Vec::with_capacity(bundle.states.len().saturating_sub(1));
            for (index, state) in bundle.states.into_iter().enumerate().skip(1) {
                let label = state.frame.unwrap_or(index as i64);
                let at = format!("{}: state[{index}]", path.display());
                frames.push(state.into_frame(label, segment.clone(), &at)?);
            }
            return Ok(Self::Bundle {
                frames: frames.into_iter(),
                skipped: 0,
            });
        }
        Ok(Self::TasJsonl {
            path: path.to_path_buf(),
            reader: probe,
            pending: Some(first),
            line_no: first_line_no,
            skipped: 0,
        })
    }

    fn next_frame(&mut self) -> Result<Option<ExternalFrame>> {
        match self {
            Self::Bundle { frames, .. } => Ok(frames.next()),
            Self::TasJsonl {
                path,
                reader,
                pending,
                line_no,
                skipped,
            } => loop {
                let line = if let Some(line) = pending.take() {
                    line
                } else {
                    let mut line = String::new();
                    let read = reader
                        .read_line(&mut line)
                        .with_context(|| format!("failed to read {}", path.display()))?;
                    if read == 0 {
                        return Ok(None);
                    }
                    *line_no += 1;
                    line
                };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let value: Value = serde_json::from_str(trimmed).with_context(|| {
                    format!(
                        "{}:{}: invalid TasFrameTrace JSON row",
                        path.display(),
                        *line_no
                    )
                })?;
                let at = format!("{}:{}", path.display(), *line_no);
                match parse_tas_row(&value, &at)? {
                    Some(frame) => return Ok(Some(frame)),
                    None => *skipped += 1,
                }
            },
        }
    }

    fn skipped_rows(&self) -> usize {
        match self {
            Self::Bundle { skipped, .. } | Self::TasJsonl { skipped, .. } => *skipped,
        }
    }
}

fn parse_tas_row(value: &Value, at: &str) -> Result<Option<ExternalFrame>> {
    let object = value
        .as_object()
        .ok_or_else(|| anyhow!("{at}: row must be a JSON object"))?;
    let Some(scene) = object.get("scene").and_then(Value::as_str) else {
        return Ok(None);
    };
    if scene != "Level" {
        return Ok(None);
    }
    let Some(player) = object.get("p") else {
        return Ok(None);
    };
    let player = player
        .as_object()
        .ok_or_else(|| anyhow!("{at}: `p` must be an object"))?;
    let get = |key: &str| -> Result<&Value> {
        player
            .get(key)
            .ok_or_else(|| anyhow!("{at}: missing player field `{key}`"))
    };
    let pos = parse_vec2(get("Position")?, at, "p.Position")?;
    let speed = parse_vec2(get("Speed")?, at, "p.Speed")?;
    let dashes = parse_int(get("Dashes")?, at, "p.Dashes")?;
    let stamina = parse_f64(get("Stamina")?, at, "p.Stamina")?;
    let on_ground = get("onGround")?
        .as_bool()
        .ok_or_else(|| anyhow!("{at}: `p.onGround` must be a boolean"))?;
    let facing = parse_facing(get("Facing")?, at)?;
    let state = parse_state(
        object
            .get("state")
            .ok_or_else(|| anyhow!("{at}: missing `state`"))?,
        at,
    )?;
    let label = object.get("f").and_then(Value::as_i64);
    let segment = SegmentKey {
        sid: optional_string(object, "sid", at)?,
        mode: optional_i64(object, "mode", at)?,
        room: optional_string(object, "room", at)?,
    };
    let ducking = object
        .get("ducking")
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| anyhow!("{at}: `ducking` must be a boolean"))
        })
        .transpose()?;
    let dead = player
        .get("<Dead>k__BackingField")
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| anyhow!("{at}: `p.<Dead>k__BackingField` must be a boolean"))
        })
        .transpose()?;
    Ok(Some(ExternalFrame {
        label,
        segment,
        pos,
        speed,
        state,
        facing,
        dashes,
        stamina,
        on_ground,
        ducking,
        dead,
    }))
}

fn optional_string(
    object: &serde_json::Map<String, Value>,
    key: &str,
    at: &str,
) -> Result<Option<String>> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .map(|text| Some(text.to_owned()))
            .ok_or_else(|| anyhow!("{at}: `{key}` must be a string or null")),
    }
}

fn optional_i64(
    object: &serde_json::Map<String, Value>,
    key: &str,
    at: &str,
) -> Result<Option<i64>> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_i64()
            .map(Some)
            .ok_or_else(|| anyhow!("{at}: `{key}` must be an integer or null")),
    }
}

fn parse_vec2(value: &Value, at: &str, what: &str) -> Result<[f64; 2]> {
    let array = value
        .as_array()
        .ok_or_else(|| anyhow!("{at}: `{what}` must be a two-element array"))?;
    ensure!(
        array.len() == 2,
        "{at}: `{what}` must be a two-element array"
    );
    let x = parse_f64(&array[0], at, what)?;
    let y = parse_f64(&array[1], at, what)?;
    Ok([x, y])
}

fn parse_f64(value: &Value, at: &str, what: &str) -> Result<f64> {
    let number = value
        .as_f64()
        .ok_or_else(|| anyhow!("{at}: `{what}` must be a number"))?;
    ensure_finite(at, what, number)?;
    Ok(number)
}

fn parse_int(value: &Value, at: &str, what: &str) -> Result<i64> {
    value
        .as_i64()
        .ok_or_else(|| anyhow!("{at}: `{what}` must be an integer"))
}

fn parse_facing(value: &Value, at: &str) -> Result<i64> {
    let facing = match value {
        Value::Bool(true) => Some(1),
        Value::Bool(false) => Some(-1),
        Value::String(text) if text == "Right" => Some(1),
        Value::String(text) if text == "Left" => Some(-1),
        Value::Number(number) => match number.as_i64() {
            Some(1) => Some(1),
            Some(-1) => Some(-1),
            _ => None,
        },
        _ => None,
    };
    facing.ok_or_else(|| {
        anyhow!("{at}: invalid facing {value}; expected true/false, Left/Right, or -1/1")
    })
}

fn parse_state(value: &Value, at: &str) -> Result<StateValue> {
    match value {
        Value::Number(number) => {
            let id = number
                .as_i64()
                .ok_or_else(|| anyhow!("{at}: state number must be an integer"))?;
            Ok(StateValue::Id(id))
        }
        Value::String(name) => Ok(match state_id_from_name(name) {
            Some(id) => StateValue::Id(id),
            None => StateValue::Name(name.clone()),
        }),
        _ => bail!("{at}: `state` must be an integer or a string"),
    }
}

/// `Player.St*` ids (`references/Celeste.exe.cs.d/Celeste/Player.cs:349-397`).
/// The exporter writes either `StNormal` or the shorter `Normal` alias.
fn state_id_from_name(name: &str) -> Option<i64> {
    let short = name.strip_prefix("St").unwrap_or(name);
    let id = match short {
        "Normal" => 0,
        "Climb" => 1,
        "Dash" => 2,
        "Swim" => 3,
        "Boost" => 4,
        "RedDash" => 5,
        "HitSquash" => 6,
        "Launch" => 7,
        "Pickup" => 8,
        "DreamDash" => 9,
        "SummitLaunch" => 10,
        "Dummy" => 11,
        "IntroWalk" => 12,
        "IntroJump" => 13,
        "IntroRespawn" => 14,
        "IntroWakeUp" => 15,
        "BirdDashTutorial" => 16,
        "Frozen" => 17,
        "ReflectionFall" => 18,
        "StarFly" => 19,
        "TempleFall" => 20,
        "CassetteFly" => 21,
        "Attract" => 22,
        "IntroMoonJump" => 23,
        "FlingBird" => 24,
        "IntroThinkForABit" => 25,
        _ => return None,
    };
    Some(id)
}

fn state_name(id: i64) -> Option<&'static str> {
    Some(match id {
        0 => "Normal",
        1 => "Climb",
        2 => "Dash",
        3 => "Swim",
        4 => "Boost",
        5 => "RedDash",
        6 => "HitSquash",
        7 => "Launch",
        8 => "Pickup",
        9 => "DreamDash",
        10 => "SummitLaunch",
        11 => "Dummy",
        12 => "IntroWalk",
        13 => "IntroJump",
        14 => "IntroRespawn",
        15 => "IntroWakeUp",
        16 => "BirdDashTutorial",
        17 => "Frozen",
        18 => "ReflectionFall",
        19 => "StarFly",
        20 => "TempleFall",
        21 => "CassetteFly",
        22 => "Attract",
        23 => "IntroMoonJump",
        24 => "FlingBird",
        25 => "IntroThinkForABit",
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Comparison and report
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
struct FieldDiff {
    field: &'static str,
    expected: Value,
    actual: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
struct Mismatch {
    frame: usize,
    releste_tick: u64,
    external_frame: Option<i64>,
    fields: Vec<FieldDiff>,
}

#[derive(Debug, Default, Serialize)]
struct FieldMismatchCounts {
    position: usize,
    speed: usize,
    state: usize,
    facing: usize,
    dashes: usize,
    stamina: usize,
    grounded: usize,
    ducking: usize,
    death: usize,
}

impl FieldMismatchCounts {
    fn bump(&mut self, field: &str) {
        match field {
            "position" => self.position += 1,
            "speed" => self.speed += 1,
            "state" => self.state += 1,
            "facing" => self.facing += 1,
            "dashes" => self.dashes += 1,
            "stamina" => self.stamina += 1,
            "grounded" => self.grounded += 1,
            "ducking" => self.ducking += 1,
            "death" => self.death += 1,
            _ => unreachable!("unknown field {field}"),
        }
    }
}

#[derive(Debug, Serialize)]
struct Lengths {
    releste: usize,
    external: usize,
    compared: usize,
}

#[derive(Debug, Default, Serialize)]
struct RoomSegment {
    room: String,
    frames: usize,
    mismatched_frames: usize,
    max_position_error: f64,
    max_speed_error: f64,
}

#[derive(Debug, Default, Serialize)]
struct ExternalSegment {
    #[serde(flatten)]
    segment: SegmentKey,
    frames: usize,
    mismatched_frames: usize,
}

#[derive(Debug, Serialize)]
struct Report {
    matched: bool,
    tolerance: f64,
    compared_frames: usize,
    mismatched_frames: usize,
    first_mismatch: Option<Mismatch>,
    mismatches: Vec<Mismatch>,
    field_mismatch_counts: FieldMismatchCounts,
    max_position_error: f64,
    max_speed_error: f64,
    length: Lengths,
    releste_rooms: Vec<RoomSegment>,
    external_segments: Vec<ExternalSegment>,
    implemented_states: Vec<i64>,
    unsupported_releste_states: BTreeMap<String, usize>,
    unsupported_external_states: BTreeMap<String, usize>,
    uncompared_fields: Vec<&'static str>,
    external_rows_skipped: usize,
}

fn state_is_implemented(state: &StateValue) -> bool {
    match state {
        StateValue::Id(id) => IMPLEMENTED_STATES.contains(id),
        StateValue::Name(_) => false,
    }
}

fn state_label(state: &StateValue) -> String {
    match state {
        StateValue::Id(id) => match state_name(*id) {
            Some(name) => format!("{id} ({name})"),
            None => id.to_string(),
        },
        StateValue::Name(name) => name.clone(),
    }
}

fn segment_label(segment: &SegmentKey) -> String {
    let mut parts = Vec::new();
    if let Some(sid) = &segment.sid {
        parts.push(format!("sid={sid}"));
    }
    if let Some(mode) = segment.mode {
        parts.push(format!("mode={mode}"));
    }
    if let Some(room) = &segment.room {
        parts.push(format!("room={room}"));
    }
    if parts.is_empty() {
        "(unspecified)".to_string()
    } else {
        parts.join(", ")
    }
}

fn compare_traces(
    releste_path: &Path,
    external_path: &Path,
    tol: f64,
    max_diffs: usize,
) -> Result<Report> {
    let mut releste = RelesteSource::open(releste_path)?;
    let mut external = ExternalSource::open(external_path)?;

    let mut releste_len = 0usize;
    let mut external_len = 0usize;
    let mut compared = 0usize;
    let mut mismatched_frames = 0usize;
    let mut first_mismatch = None;
    let mut mismatches = Vec::new();
    let mut field_counts = FieldMismatchCounts::default();
    let mut max_position_error = 0.0f64;
    let mut max_speed_error = 0.0f64;
    let mut uncompared = BTreeSet::new();
    let mut releste_rooms: BTreeMap<String, RoomSegment> = BTreeMap::new();
    let mut external_segments: BTreeMap<SegmentKey, ExternalSegment> = BTreeMap::new();
    let mut unsupported_releste_states: BTreeMap<String, usize> = BTreeMap::new();
    let mut unsupported_external_states: BTreeMap<String, usize> = BTreeMap::new();

    loop {
        let releste_frame = releste.next_frame()?;
        let external_frame = external.next_frame()?;
        if releste_frame.is_none() && external_frame.is_none() {
            break;
        }
        if releste_frame.is_some() {
            releste_len += 1;
        }
        if external_frame.is_some() {
            external_len += 1;
        }
        if let Some(frame) = &releste_frame {
            let state = StateValue::Id(frame.state);
            if !state_is_implemented(&state) {
                *unsupported_releste_states
                    .entry(state_label(&state))
                    .or_insert(0) += 1;
            }
        }
        if let Some(frame) = &external_frame
            && !state_is_implemented(&frame.state)
        {
            *unsupported_external_states
                .entry(state_label(&frame.state))
                .or_insert(0) += 1;
        }
        let (Some(releste_frame), Some(external_frame)) = (releste_frame, external_frame) else {
            continue;
        };
        let room = releste_frame
            .room
            .clone()
            .unwrap_or_else(|| "(unknown)".to_string());
        let room_stats = releste_rooms
            .entry(room.clone())
            .or_insert_with(|| RoomSegment {
                room,
                ..RoomSegment::default()
            });
        room_stats.frames += 1;
        let segment_stats = external_segments
            .entry(external_frame.segment.clone())
            .or_insert_with(|| ExternalSegment {
                segment: external_frame.segment.clone(),
                ..ExternalSegment::default()
            });
        segment_stats.frames += 1;
        if releste_frame.dead.is_none() || external_frame.dead.is_none() {
            uncompared.insert("death");
        }
        if external_frame.ducking.is_none() {
            uncompared.insert("ducking");
        }

        let mut fields = Vec::new();
        let position_error = max_abs_diff(
            [releste_frame.x + ANCHOR_X, releste_frame.y + ANCHOR_Y],
            external_frame.pos,
        );
        let speed_error = max_abs_diff(
            [releste_frame.vx_ps, releste_frame.vy_ps],
            external_frame.speed,
        );
        max_position_error = max_position_error.max(position_error);
        max_speed_error = max_speed_error.max(speed_error);
        room_stats.max_position_error = room_stats.max_position_error.max(position_error);
        room_stats.max_speed_error = room_stats.max_speed_error.max(speed_error);

        if position_error > tol {
            push_diff(
                &mut fields,
                &mut field_counts,
                "position",
                json!(external_frame.pos),
                json!([releste_frame.x + ANCHOR_X, releste_frame.y + ANCHOR_Y]),
                Some(position_error),
            );
        }
        if speed_error > tol {
            push_diff(
                &mut fields,
                &mut field_counts,
                "speed",
                json!(external_frame.speed),
                json!([releste_frame.vx_ps, releste_frame.vy_ps]),
                Some(speed_error),
            );
        }
        let actual_state = StateValue::Id(releste_frame.state);
        if actual_state != external_frame.state {
            push_diff(
                &mut fields,
                &mut field_counts,
                "state",
                state_to_json(&external_frame.state),
                state_to_json(&actual_state),
                None,
            );
        }
        if releste_frame.facing != external_frame.facing {
            push_diff(
                &mut fields,
                &mut field_counts,
                "facing",
                json!(external_frame.facing),
                json!(releste_frame.facing),
                None,
            );
        }
        if releste_frame.dashes != external_frame.dashes {
            push_diff(
                &mut fields,
                &mut field_counts,
                "dashes",
                json!(external_frame.dashes),
                json!(releste_frame.dashes),
                None,
            );
        }
        let stamina_error = (releste_frame.stamina - external_frame.stamina).abs();
        if stamina_error > tol {
            push_diff(
                &mut fields,
                &mut field_counts,
                "stamina",
                json!(external_frame.stamina),
                json!(releste_frame.stamina),
                Some(stamina_error),
            );
        }
        if releste_frame.on_ground != external_frame.on_ground {
            push_diff(
                &mut fields,
                &mut field_counts,
                "grounded",
                json!(external_frame.on_ground),
                json!(releste_frame.on_ground),
                None,
            );
        }
        if let Some(ducking) = external_frame.ducking
            && releste_frame.ducking != ducking
        {
            push_diff(
                &mut fields,
                &mut field_counts,
                "ducking",
                json!(ducking),
                json!(releste_frame.ducking),
                None,
            );
        }
        if let (Some(dead), Some(external_dead)) = (releste_frame.dead, external_frame.dead)
            && dead != external_dead
        {
            push_diff(
                &mut fields,
                &mut field_counts,
                "death",
                json!(external_dead),
                json!(dead),
                None,
            );
        }

        if !fields.is_empty() {
            mismatched_frames += 1;
            room_stats.mismatched_frames += 1;
            segment_stats.mismatched_frames += 1;
            let mismatch = Mismatch {
                frame: compared,
                releste_tick: releste_frame.tick,
                external_frame: external_frame.label,
                fields,
            };
            if first_mismatch.is_none() {
                first_mismatch = Some(mismatch.clone());
            }
            if mismatches.len() < max_diffs {
                mismatches.push(mismatch);
            }
        }
        compared += 1;
    }

    let lengths_equal = releste_len == external_len;
    let matched = mismatched_frames == 0 && lengths_equal && compared == releste_len;
    Ok(Report {
        matched,
        tolerance: tol,
        compared_frames: compared,
        mismatched_frames,
        first_mismatch,
        mismatches,
        field_mismatch_counts: field_counts,
        max_position_error,
        max_speed_error,
        length: Lengths {
            releste: releste_len,
            external: external_len,
            compared,
        },
        releste_rooms: releste_rooms.into_values().collect(),
        external_segments: external_segments.into_values().collect(),
        implemented_states: IMPLEMENTED_STATES.to_vec(),
        unsupported_releste_states,
        unsupported_external_states,
        uncompared_fields: uncompared.into_iter().collect(),
        external_rows_skipped: external.skipped_rows(),
    })
}

fn push_diff(
    fields: &mut Vec<FieldDiff>,
    counts: &mut FieldMismatchCounts,
    field: &'static str,
    expected: Value,
    actual: Value,
    error: Option<f64>,
) {
    counts.bump(field);
    fields.push(FieldDiff {
        field,
        expected,
        actual,
        error,
    });
}

fn state_to_json(state: &StateValue) -> Value {
    match state {
        StateValue::Id(id) => json!(id),
        StateValue::Name(name) => json!(name),
    }
}

fn max_abs_diff(actual: [f64; 2], expected: [f64; 2]) -> f64 {
    (actual[0] - expected[0])
        .abs()
        .max((actual[1] - expected[1]).abs())
}

fn ensure_finite(at: &str, what: &str, value: f64) -> Result<()> {
    ensure!(
        value.is_finite(),
        "{at}: `{what}` must be a finite number, got {value}"
    );
    Ok(())
}

fn print_human(report: &Report) {
    println!(
        "trace compare: {} frame(s) compared, tolerance={:.4}",
        report.compared_frames, report.tolerance
    );
    if report.matched {
        println!("result: matched");
    } else {
        println!(
            "result: MISMATCH ({} mismatching frame(s), length releste={} external={})",
            report.mismatched_frames, report.length.releste, report.length.external
        );
    }
    if let Some(mismatch) = &report.first_mismatch {
        let external_frame = mismatch
            .external_frame
            .map(|frame| frame.to_string())
            .unwrap_or_else(|| "?".to_string());
        println!(
            "first mismatch: frame {} (releste tick {}, external frame {})",
            mismatch.frame, mismatch.releste_tick, external_frame
        );
        for diff in &mismatch.fields {
            let expected = format_field_value(diff.field, &diff.expected);
            let actual = format_field_value(diff.field, &diff.actual);
            match diff.error {
                Some(error) => println!(
                    "  {:<8} expected {expected}, got {actual} (error {:.6})",
                    diff.field, error
                ),
                None => println!("  {:<8} expected {expected}, got {actual}", diff.field),
            }
        }
    }
    if !report.mismatches.is_empty() && report.mismatched_frames > 1 {
        let later = &report.mismatches[1..];
        if !later.is_empty() {
            println!(
                "additional mismatches (first {} kept):",
                report.mismatches.len()
            );
            for mismatch in later {
                let fields: Vec<&str> = mismatch.fields.iter().map(|field| field.field).collect();
                println!(
                    "  frame {} (releste tick {}): {}",
                    mismatch.frame,
                    mismatch.releste_tick,
                    fields.join(", ")
                );
            }
        }
    }
    println!(
        "max position error: {:.6} px, max speed error: {:.6} px/s",
        report.max_position_error, report.max_speed_error
    );
    let counts = &report.field_mismatch_counts;
    let total = counts.position
        + counts.speed
        + counts.state
        + counts.facing
        + counts.dashes
        + counts.stamina
        + counts.grounded
        + counts.ducking
        + counts.death;
    if total > 0 {
        println!(
            "field mismatches: position={} speed={} state={} facing={} dashes={} stamina={} grounded={} ducking={} death={}",
            counts.position,
            counts.speed,
            counts.state,
            counts.facing,
            counts.dashes,
            counts.stamina,
            counts.grounded,
            counts.ducking,
            counts.death
        );
    }
    if !report.releste_rooms.is_empty() {
        println!("releste room segments:");
        for segment in &report.releste_rooms {
            println!(
                "  room {}: {} frame(s), {} mismatching, max position error {:.6} px, max speed error {:.6} px/s",
                segment.room,
                segment.frames,
                segment.mismatched_frames,
                segment.max_position_error,
                segment.max_speed_error
            );
        }
    }
    if !report.external_segments.is_empty() {
        println!("external segments:");
        for segment in &report.external_segments {
            println!(
                "  {}: {} frame(s), {} mismatching",
                segment_label(&segment.segment),
                segment.frames,
                segment.mismatched_frames
            );
        }
    }
    if !report.unsupported_releste_states.is_empty() {
        println!(
            "unsupported states in releste trace (not dispatched by Releste): {}",
            format_state_counts(&report.unsupported_releste_states)
        );
    }
    if !report.unsupported_external_states.is_empty() {
        println!(
            "unsupported states in external trace (not dispatched by Releste): {}",
            format_state_counts(&report.unsupported_external_states)
        );
    }
    if !report.uncompared_fields.is_empty() {
        println!(
            "uncompared fields (missing in one trace): {}",
            report.uncompared_fields.join(", ")
        );
    }
    if report.external_rows_skipped > 0 {
        println!(
            "external rows skipped (non-Level or no player): {}",
            report.external_rows_skipped
        );
    }
}

fn format_state_counts(counts: &BTreeMap<String, usize>) -> String {
    counts
        .iter()
        .map(|(state, count)| format!("{state} x{count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_field_value(field: &str, value: &Value) -> String {
    if field == "state"
        && let Some(id) = value.as_i64()
    {
        return match state_name(id) {
            Some(name) => format!("{id} ({name})"),
            None => id.to_string(),
        };
    }
    serde_json::to_string(value).unwrap_or_else(|_| "?".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_names_map_to_vanilla_ids() {
        assert_eq!(state_id_from_name("StNormal"), Some(0));
        assert_eq!(state_id_from_name("Normal"), Some(0));
        assert_eq!(state_id_from_name("StDash"), Some(2));
        assert_eq!(state_id_from_name("StIntroThinkForABit"), Some(25));
        assert_eq!(state_id_from_name("StUnknown"), None);
        assert_eq!(state_name(15), Some("IntroWakeUp"));
    }

    #[test]
    fn facing_accepts_external_spellings() {
        assert_eq!(parse_facing(&json!(true), "t").unwrap(), 1);
        assert_eq!(parse_facing(&json!(false), "t").unwrap(), -1);
        assert_eq!(parse_facing(&json!("Right"), "t").unwrap(), 1);
        assert_eq!(parse_facing(&json!("Left"), "t").unwrap(), -1);
        assert_eq!(parse_facing(&json!(1), "t").unwrap(), 1);
        assert_eq!(parse_facing(&json!(-1), "t").unwrap(), -1);
        assert!(parse_facing(&json!(0), "t").is_err());
    }

    #[test]
    fn max_component_error_matches_external_comparator() {
        assert_eq!(max_abs_diff([1.0, 2.0], [1.5, -2.0]), 4.0);
        assert_eq!(max_abs_diff([3.0, 4.0], [3.0, 4.0]), 0.0);
    }

    #[test]
    fn unknown_state_string_is_not_silently_dropped() {
        assert_eq!(
            parse_state(&json!("StMystery"), "t").unwrap(),
            StateValue::Name("StMystery".to_string())
        );
    }

    #[test]
    fn state_support_lists_only_dispatched_states() {
        assert!(state_is_implemented(&StateValue::Id(0)));
        assert!(state_is_implemented(&StateValue::Id(1)));
        assert!(state_is_implemented(&StateValue::Id(2)));
        assert!(!state_is_implemented(&StateValue::Id(3)));
        assert!(!state_is_implemented(&StateValue::Name(
            "StMystery".to_string()
        )));
        assert_eq!(state_label(&StateValue::Id(3)), "3 (Swim)");
        assert_eq!(state_label(&StateValue::Id(99)), "99");
        assert_eq!(
            state_label(&StateValue::Name("StMystery".to_string())),
            "StMystery"
        );
    }

    #[test]
    fn segment_label_formats_available_fields() {
        assert_eq!(segment_label(&SegmentKey::default()), "(unspecified)");
        assert_eq!(
            segment_label(&SegmentKey {
                sid: Some("Celeste/0-Intro".to_string()),
                mode: Some(0),
                room: Some("lvl_0".to_string()),
            }),
            "sid=Celeste/0-Intro, mode=0, room=lvl_0"
        );
    }
}
