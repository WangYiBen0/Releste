//! Compare a Releste `releste.mapdump.v1` snapshot with a `celeste-next-gym`
//! room geometry capture.
//!
//! The external collector's `gym_reset` observation carries `room_geometry`
//! (an 8 px tile grid of `'0'` / `'1'` solid cells plus the vanilla room
//! bounds), `player.pos` and `entities` (`mods/CelesteGymCollector/Source/
//! GymCapture.cs`, `Protocol.cs`). Releste's `--dump-map` writes
//! `releste.mapdump.v1`, whose rooms hold the parsed bounds, raw tile ids per
//! row, entities and triggers.
//!
//! This tool compares room bounds, dimensions and the solid grid, the room
//! spawn point, runtime entity/trigger lists grouped by vanilla runtime class,
//! and known collider rectangles. It reads files only: it never runs the game,
//! talks to a collector, or parses original `.bin` data (AGENTS.md 4.6). Use
//! it to catch content-pipeline conversion mistakes before comparing player
//! physics.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use clap::Parser;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const RELESTE_SCHEMA: &str = "releste.mapdump.v1";
const EXTERNAL_TILE_SIZE: u64 = 8;

#[derive(Debug, Parser)]
#[command(
    name = "releste-map-compare",
    about = "Compare a Releste map dump with a celeste-next-gym room_geometry capture"
)]
struct Args {
    /// Releste map dump JSON (`releste ... --dump-map PATH`)
    #[arg(long, value_name = "PATH")]
    releste: PathBuf,

    /// External room geometry JSON: a gym observation, response wrapper, or
    /// bare room_geometry object
    #[arg(long, value_name = "PATH")]
    external: PathBuf,

    /// Room name to compare; defaults to the external `room` field
    #[arg(long, value_name = "NAME")]
    room: Option<String>,

    /// Absolute tolerance in px for room bounds (x, y, width, height)
    #[arg(long, default_value_t = 0.0)]
    tol: f64,

    /// Maximum number of differing tiles kept in the report
    #[arg(long, default_value_t = 10)]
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
    let dump = load_releste(&args.releste)?;
    let external = load_external(&args.external)?;
    let room_name = select_room(&dump, &external, args.room.as_deref())?;
    let room = dump
        .rooms
        .iter()
        .find(|room| room.name == room_name)
        .ok_or_else(|| {
            let available: Vec<&str> = dump.rooms.iter().map(|room| room.name.as_str()).collect();
            anyhow!(
                "Releste dump {} has no room {room_name:?}; available: {}",
                args.releste.display(),
                available.join(", ")
            )
        })?;
    Ok(compare(room, &external, args.tol, args.max_diffs))
}

// ---------------------------------------------------------------------------
// Releste map dump
// ---------------------------------------------------------------------------

struct Dump {
    rooms: Vec<Room>,
}

struct Room {
    name: String,
    bounds: Bounds,
    tiles: TileGrid,
    entities: Vec<MapEntity>,
    triggers: Vec<MapTrigger>,
}

#[derive(Debug, Clone)]
struct MapEntity {
    kind: String,
    /// Room-local position, as written by `--dump-map`.
    x: f64,
    y: f64,
    width: Option<f64>,
    height: Option<f64>,
}

#[derive(Debug, Clone)]
struct MapTrigger {
    kind: String,
    /// Room-local position.
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Bounds {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Bounds {
    fn values(self) -> [f64; 4] {
        [self.x, self.y, self.w, self.h]
    }
}

struct TileGrid {
    width: usize,
    height: usize,
    rows: Vec<Vec<u16>>,
}

#[derive(Debug, Deserialize)]
struct RawDump {
    schema: String,
    rooms: Vec<RawRoom>,
}

#[derive(Debug, Deserialize)]
struct RawRoom {
    name: String,
    bounds: Bounds,
    tiles: RawTiles,
    #[serde(default)]
    entities: Vec<RawEntity>,
    #[serde(default)]
    triggers: Vec<RawTrigger>,
}

#[derive(Debug, Deserialize)]
struct RawEntity {
    kind: String,
    x: f64,
    y: f64,
    #[serde(default)]
    width: Option<f64>,
    #[serde(default)]
    height: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct RawTrigger {
    kind: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[derive(Debug, Deserialize)]
struct RawTiles {
    width: u64,
    height: u64,
    rows: Vec<String>,
}

fn load_releste(path: &Path) -> Result<Dump> {
    let text = fs::read_to_string(path)
        .with_context(|| format!("failed to read Releste map dump {}", path.display()))?;
    let raw: RawDump = serde_json::from_str(&text)
        .with_context(|| format!("{}: invalid Releste map dump JSON", path.display()))?;
    ensure!(
        raw.schema == RELESTE_SCHEMA,
        "{}: expected schema `{RELESTE_SCHEMA}`, got {:?}",
        path.display(),
        raw.schema
    );
    let mut rooms = Vec::with_capacity(raw.rooms.len());
    for raw_room in raw.rooms {
        let at = format!("{}: room {:?}", path.display(), raw_room.name);
        for (name, value) in [
            ("x", raw_room.bounds.x),
            ("y", raw_room.bounds.y),
            ("w", raw_room.bounds.w),
            ("h", raw_room.bounds.h),
        ] {
            ensure_finite(&at, name, value)?;
        }
        ensure!(
            raw_room.tiles.width > 0 && raw_room.tiles.height > 0,
            "{at}: tile dimensions must be non-zero, got {}x{}",
            raw_room.tiles.width,
            raw_room.tiles.height
        );
        let width = usize::try_from(raw_room.tiles.width)
            .map_err(|_| anyhow!("{at}: tile width does not fit in usize"))?;
        let height = usize::try_from(raw_room.tiles.height)
            .map_err(|_| anyhow!("{at}: tile height does not fit in usize"))?;
        ensure!(
            raw_room.tiles.rows.len() == height,
            "{at}: expected {height} tile rows, got {}",
            raw_room.tiles.rows.len()
        );
        let mut rows = Vec::with_capacity(height);
        for (y, row) in raw_room.tiles.rows.iter().enumerate() {
            let tokens: Vec<&str> = row.split_ascii_whitespace().collect();
            ensure!(
                tokens.len() == width,
                "{at}: row {y} has {} tile cells, expected {width}",
                tokens.len()
            );
            let mut cells = Vec::with_capacity(width);
            for (x, token) in tokens.into_iter().enumerate() {
                let value = u16::from_str_radix(token, 16).with_context(|| {
                    format!("{at}: row {y} cell {x} is not a hex tile id: {token:?}")
                })?;
                cells.push(value);
            }
            rows.push(cells);
        }
        let mut entities = Vec::with_capacity(raw_room.entities.len());
        for (index, entity) in raw_room.entities.into_iter().enumerate() {
            let at = format!("{at}: entity[{index}] ({})", entity.kind);
            ensure_finite(&at, "x", entity.x)?;
            ensure_finite(&at, "y", entity.y)?;
            if let Some(width) = entity.width {
                ensure_finite(&at, "width", width)?;
                ensure!(
                    width >= 0.0,
                    "{at}: width must be non-negative, got {width}"
                );
            }
            if let Some(height) = entity.height {
                ensure_finite(&at, "height", height)?;
                ensure!(
                    height >= 0.0,
                    "{at}: height must be non-negative, got {height}"
                );
            }
            entities.push(MapEntity {
                kind: entity.kind,
                x: entity.x,
                y: entity.y,
                width: entity.width,
                height: entity.height,
            });
        }
        let mut triggers = Vec::with_capacity(raw_room.triggers.len());
        for (index, trigger) in raw_room.triggers.into_iter().enumerate() {
            let at = format!("{at}: trigger[{index}] ({})", trigger.kind);
            for (name, value) in [
                ("x", trigger.x),
                ("y", trigger.y),
                ("width", trigger.width),
                ("height", trigger.height),
            ] {
                ensure_finite(&at, name, value)?;
            }
            ensure!(
                trigger.width >= 0.0 && trigger.height >= 0.0,
                "{at}: trigger size must be non-negative, got {}x{}",
                trigger.width,
                trigger.height
            );
            triggers.push(MapTrigger {
                kind: trigger.kind,
                x: trigger.x,
                y: trigger.y,
                width: trigger.width,
                height: trigger.height,
            });
        }
        rooms.push(Room {
            name: raw_room.name,
            bounds: raw_room.bounds,
            tiles: TileGrid {
                width,
                height,
                rows,
            },
            entities,
            triggers,
        });
    }
    Ok(Dump { rooms })
}

// ---------------------------------------------------------------------------
// celeste-next-gym room_geometry
// ---------------------------------------------------------------------------

struct ExternalGeometry {
    room: Option<String>,
    bounds: [f64; 4],
    width: usize,
    height: usize,
    rows: Vec<Vec<bool>>,
    /// `observation.player.pos`, the hitbox bottom-centre anchor at capture.
    player_pos: Option<[f64; 2]>,
    /// `observation.entities`; `None` when the input has no entity list (for
    /// example a bare geometry object).
    entities: Option<Vec<ExternalEntity>>,
}

#[derive(Debug, Clone)]
struct ExternalEntity {
    id: Option<i64>,
    /// Full .NET type name, e.g. `Celeste.IntroCar`.
    type_name: String,
    /// World position (`Entity.Position`).
    position: [f64; 2],
    /// Collider-local `[left, top, width, height]` relative to `position`.
    collider: Option<[f64; 4]>,
}

fn load_external(path: &Path) -> Result<ExternalGeometry> {
    let text = fs::read_to_string(path)
        .with_context(|| format!("failed to read external geometry {}", path.display()))?;
    let value: Value = serde_json::from_str(&text)
        .with_context(|| format!("{}: invalid external geometry JSON", path.display()))?;
    let at = path.display().to_string();
    parse_external(&value, &at)
}

fn parse_external(value: &Value, at: &str) -> Result<ExternalGeometry> {
    let object = value
        .as_object()
        .ok_or_else(|| anyhow!("{at}: external geometry must be a JSON object"))?;

    // A collector HTTP response wraps the observation; an observation carries
    // `room_geometry`; a saved geometry object is the geometry itself.
    let envelope = match object.get("observation") {
        Some(Value::Object(observation)) => observation,
        Some(_) => bail!("{at}: `observation` must be an object"),
        None => object,
    };
    let room = envelope
        .get("room")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let geometry = match envelope.get("room_geometry") {
        Some(geometry) => geometry,
        None => value,
    };
    let player_pos = parse_external_player_pos(envelope, at)?;
    let entities = parse_external_entities(envelope, at)?;
    let geometry = geometry
        .as_object()
        .ok_or_else(|| anyhow!("{at}: `room_geometry` must be an object or null"))?;

    let tile_size = get_uint(geometry, "tile_size", at)?;
    ensure!(
        tile_size == EXTERNAL_TILE_SIZE,
        "{at}: expected tile_size {EXTERNAL_TILE_SIZE}, got {tile_size}"
    );

    let bounds_value = geometry
        .get("bounds")
        .ok_or_else(|| anyhow!("{at}: missing `bounds`"))?
        .as_array()
        .ok_or_else(|| anyhow!("{at}: `bounds` must be [x, y, width, height]"))?;
    ensure!(
        bounds_value.len() == 4,
        "{at}: `bounds` must have 4 elements, got {}",
        bounds_value.len()
    );
    let mut bounds = [0.0f64; 4];
    for (index, item) in bounds_value.iter().enumerate() {
        let number = item
            .as_f64()
            .ok_or_else(|| anyhow!("{at}: `bounds[{index}]` must be a number"))?;
        ensure_finite(at, &format!("bounds[{index}]"), number)?;
        bounds[index] = number;
    }

    // Validate the two fields vanilla uses to locate the grid in map-tile
    // coordinates. Releste has no map-wide tile origin (each room owns its
    // grid), so they are checked but not compared.
    if let Some(origin) = geometry.get("tile_origin") {
        let origin = origin
            .as_array()
            .ok_or_else(|| anyhow!("{at}: `tile_origin` must be [x, y]"))?;
        ensure!(
            origin.len() == 2,
            "{at}: `tile_origin` must have 2 elements, got {}",
            origin.len()
        );
        for (index, item) in origin.iter().enumerate() {
            ensure!(
                item.as_i64().is_some(),
                "{at}: `tile_origin[{index}]` must be an integer"
            );
        }
    }

    let width = get_count(geometry, "width", at)?;
    let height = get_count(geometry, "height", at)?;
    ensure!(
        width > 0 && height > 0,
        "{at}: room geometry dimensions must be non-zero, got {width}x{height}"
    );

    let solids = geometry
        .get("solids")
        .ok_or_else(|| anyhow!("{at}: missing `solids`"))?
        .as_array()
        .ok_or_else(|| anyhow!("{at}: `solids` must be an array of row strings"))?;
    ensure!(
        solids.len() == height,
        "{at}: `solids` has {} rows, expected height {height}",
        solids.len()
    );
    let mut rows = Vec::with_capacity(height);
    for (y, row) in solids.iter().enumerate() {
        let row = row
            .as_str()
            .ok_or_else(|| anyhow!("{at}: `solids[{y}]` must be a string"))?;
        let cells: Vec<char> = row.chars().collect();
        ensure!(
            cells.len() == width,
            "{at}: `solids[{y}]` has {} cells, expected width {width}",
            cells.len()
        );
        let mut parsed = Vec::with_capacity(width);
        for (x, cell) in cells.into_iter().enumerate() {
            match cell {
                '0' => parsed.push(false),
                '1' => parsed.push(true),
                other => bail!("{at}: `solids[{y}]` cell {x} must be '0' or '1', got {other:?}"),
            }
        }
        rows.push(parsed);
    }

    Ok(ExternalGeometry {
        room,
        bounds,
        width,
        height,
        rows,
        player_pos,
        entities,
    })
}

fn parse_external_player_pos(
    envelope: &serde_json::Map<String, Value>,
    at: &str,
) -> Result<Option<[f64; 2]>> {
    let Some(player) = envelope.get("player") else {
        return Ok(None);
    };
    let player = player
        .as_object()
        .ok_or_else(|| anyhow!("{at}: `player` must be an object"))?;
    let Some(pos) = player.get("pos") else {
        return Ok(None);
    };
    let pos = pos
        .as_array()
        .ok_or_else(|| anyhow!("{at}: `player.pos` must be [x, y]"))?;
    ensure!(
        pos.len() == 2,
        "{at}: `player.pos` must have 2 elements, got {}",
        pos.len()
    );
    let x = pos[0]
        .as_f64()
        .ok_or_else(|| anyhow!("{at}: `player.pos[0]` must be a number"))?;
    let y = pos[1]
        .as_f64()
        .ok_or_else(|| anyhow!("{at}: `player.pos[1]` must be a number"))?;
    ensure_finite(at, "player.pos[0]", x)?;
    ensure_finite(at, "player.pos[1]", y)?;
    Ok(Some([x, y]))
}

fn parse_external_entities(
    envelope: &serde_json::Map<String, Value>,
    at: &str,
) -> Result<Option<Vec<ExternalEntity>>> {
    let Some(entities) = envelope.get("entities") else {
        return Ok(None);
    };
    let entities = entities
        .as_array()
        .ok_or_else(|| anyhow!("{at}: `entities` must be an array"))?;
    let mut parsed = Vec::with_capacity(entities.len());
    for (index, entity) in entities.iter().enumerate() {
        let at = format!("{at}: entities[{index}]");
        let object = entity
            .as_object()
            .ok_or_else(|| anyhow!("{at}: entity must be an object"))?;
        let type_name = object
            .get("type")
            .ok_or_else(|| anyhow!("{at}: missing `type`"))?
            .as_str()
            .ok_or_else(|| anyhow!("{at}: `type` must be a string"))?
            .to_owned();
        let position_value = object
            .get("position")
            .ok_or_else(|| anyhow!("{at}: missing `position`"))?
            .as_array()
            .ok_or_else(|| anyhow!("{at}: `position` must be [x, y]"))?;
        ensure!(
            position_value.len() == 2,
            "{at}: `position` must have 2 elements, got {}",
            position_value.len()
        );
        let mut position = [0.0; 2];
        for (axis, value) in position_value.iter().enumerate() {
            let number = value
                .as_f64()
                .ok_or_else(|| anyhow!("{at}: `position[{axis}]` must be a number"))?;
            ensure_finite(&at, &format!("position[{axis}]"), number)?;
            position[axis] = number;
        }
        let collider = match object.get("collider") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let values = value.as_array().ok_or_else(|| {
                    anyhow!("{at}: `collider` must be [left, top, width, height]")
                })?;
                ensure!(
                    values.len() == 4,
                    "{at}: `collider` must have 4 elements, got {}",
                    values.len()
                );
                let mut rect = [0.0; 4];
                for (part, value) in values.iter().enumerate() {
                    let number = value
                        .as_f64()
                        .ok_or_else(|| anyhow!("{at}: `collider[{part}]` must be a number"))?;
                    ensure_finite(&at, &format!("collider[{part}]"), number)?;
                    rect[part] = number;
                }
                ensure!(
                    rect[2] >= 0.0 && rect[3] >= 0.0,
                    "{at}: collider width/height must be non-negative, got {}x{}",
                    rect[2],
                    rect[3]
                );
                Some(rect)
            }
        };
        if let Some(collider_type) = object.get("collider_type")
            && !collider_type.is_null()
            && !collider_type.is_string()
        {
            bail!("{at}: `collider_type` must be a string or null");
        }
        let id = object.get("id").and_then(Value::as_i64);
        parsed.push(ExternalEntity {
            id,
            type_name,
            position,
            collider,
        });
    }
    Ok(Some(parsed))
}

fn get_uint(object: &serde_json::Map<String, Value>, key: &str, at: &str) -> Result<u64> {
    object
        .get(key)
        .ok_or_else(|| anyhow!("{at}: missing `{key}`"))?
        .as_u64()
        .ok_or_else(|| anyhow!("{at}: `{key}` must be a non-negative integer"))
}

fn get_count(object: &serde_json::Map<String, Value>, key: &str, at: &str) -> Result<usize> {
    let value = get_uint(object, key, at)?;
    usize::try_from(value).map_err(|_| anyhow!("{at}: `{key}` does not fit in usize"))
}

// ---------------------------------------------------------------------------
// Selection and comparison
// ---------------------------------------------------------------------------

fn select_room<'a>(
    dump: &'a Dump,
    external: &'a ExternalGeometry,
    override_name: Option<&'a str>,
) -> Result<String> {
    if let Some(name) = override_name {
        return Ok(name.to_owned());
    }
    if let Some(name) = &external.room {
        return Ok(name.clone());
    }
    match dump.rooms.as_slice() {
        [only] => Ok(only.name.clone()),
        [] => bail!("Releste dump has no rooms"),
        _ => bail!(
            "external geometry has no `room`; pass --room NAME (Releste rooms: {})",
            dump.rooms
                .iter()
                .map(|room| room.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Vanilla map entity kind -> runtime class name used by the collector's
/// `GymEntityFrame.type`. The table covers every top-level `Level.cs` entity
/// `case` that constructs one unambiguous runtime class. Several kinds share a
/// class (for example the four spike orientations), so comparison groups by
/// runtime class. Five kinds are deliberately unmapped because one map record
/// does not map one-to-one to a class: `npc` (class chosen by its `npc`
/// attribute), `rotatingPlatforms` (spawns N platforms), and
/// `yellowBlocks`/`redBlocks`/`greenBlocks` (tile generators).
const ENTITY_RUNTIME_TYPES: &[(&str, &str)] = &[
    ("SoundTest3d", "_3dSoundTest"),
    ("SummitBackgroundManager", "AscendManager"),
    ("badelineBoost", "BadelineBoost"),
    ("bigSpinner", "Bumper"),
    ("bigWaterfall", "BigWaterfall"),
    ("bird", "BirdNPC"),
    ("birdForsakenCityGem", "ForsakenCitySatellite"),
    ("birdPath", "BirdPath"),
    ("blackGem", "HeartGem"),
    ("blockField", "BlockField"),
    ("bonfire", "Bonfire"),
    ("booster", "Booster"),
    ("bounceBlock", "BounceBlock"),
    ("bridge", "Bridge"),
    ("bridgeFixed", "BridgeFixed"),
    ("cassette", "Cassette"),
    ("cassetteBlock", "CassetteBlock"),
    ("chaserBarrier", "ChaserBarrier"),
    ("checkpoint", "Checkpoint"),
    ("cliffflag", "CliffFlags"),
    ("cliffside_flag", "CliffsideWindFlag"),
    ("clothesline", "Clothesline"),
    ("cloud", "Cloud"),
    ("clutterCabinet", "ClutterCabinet"),
    ("clutterDoor", "ClutterDoor"),
    ("cobweb", "Cobweb"),
    ("colorSwitch", "ClutterSwitch"),
    ("conditionBlock", "ExitBlock"),
    ("coreMessage", "CoreMessage"),
    ("coreModeToggle", "CoreModeToggle"),
    ("coverupWall", "CoverupWall"),
    ("crumbleBlock", "CrumblePlatform"),
    ("crumbleWallOnRumble", "CrumbleWallOnRumble"),
    ("crushBlock", "CrushBlock"),
    ("cutsceneNode", "CutsceneNode"),
    ("darkChaser", "BadelineOldsite"),
    ("dashBlock", "DashBlock"),
    ("dashSwitchH", "DashSwitch"),
    ("dashSwitchV", "DashSwitch"),
    ("door", "Door"),
    ("dreamBlock", "DreamBlock"),
    ("dreamHeartGem", "DreamHeartGem"),
    ("dreammirror", "DreamMirror"),
    ("exitBlock", "ExitBlock"),
    ("eyebomb", "Puffer"),
    ("fakeBlock", "FakeWall"),
    ("fakeHeart", "FakeHeart"),
    ("fakeWall", "FakeWall"),
    ("fallingBlock", "FallingBlock"),
    ("finalBoss", "FinalBoss"),
    ("finalBossFallingBlock", "FallingBlock"),
    ("finalBossMovingBlock", "FinalBossMovingBlock"),
    ("fireBall", "FireBall"),
    ("fireBarrier", "FireBarrier"),
    ("flingBird", "FlingBird"),
    ("flingBirdIntro", "FlingBirdIntro"),
    ("floatingDebris", "FloatingDebris"),
    ("floatySpaceBlock", "FloatySpaceBlock"),
    ("flutterbird", "FlutterBird"),
    ("foregroundDebris", "ForegroundDebris"),
    ("friendlyGhost", "AngryOshiro"),
    ("glassBlock", "GlassBlock"),
    ("glider", "Glider"),
    ("goldenBerry", "Strawberry"),
    ("goldenBlock", "GoldenBlock"),
    ("gondola", "Gondola"),
    ("hahaha", "Hahaha"),
    ("hanginglamp", "HangingLamp"),
    ("heartGemDoor", "HeartGemDoor"),
    ("iceBlock", "IceBlock"),
    ("infiniteStar", "FlyFeather"),
    ("introCar", "IntroCar"),
    ("introCrusher", "IntroCrusher"),
    ("invisibleBarrier", "InvisibleBarrier"),
    ("jumpThru", "JumpthruPlatform"),
    ("kevins_pc", "KevinsPC"),
    ("key", "Key"),
    ("killbox", "Killbox"),
    ("lamp", "Lamp"),
    ("light", "PropLight"),
    ("lightbeam", "LightBeam"),
    ("lightning", "Lightning"),
    ("lightningBlock", "LightningBreakerBox"),
    ("lockBlock", "LockBlock"),
    ("memorial", "Memorial"),
    ("memorialTextController", "Strawberry"),
    ("moonCreature", "MoonCreature"),
    ("moveBlock", "MoveBlock"),
    ("movingPlatform", "MovingPlatform"),
    ("negaBlock", "NegaBlock"),
    ("oshirodoor", "MrOshiroDoor"),
    ("payphone", "Payphone"),
    ("picoconsole", "PicoConsole"),
    ("plateau", "Plateau"),
    ("playbackBillboard", "PlaybackBillboard"),
    ("playbackTutorial", "PlayerPlayback"),
    ("playerSeeker", "PlayerSeeker"),
    ("powerSourceNumber", "PowerSourceNumber"),
    ("refill", "Refill"),
    ("reflectionHeartStatue", "ReflectionHeartStatue"),
    ("resortLantern", "ResortLantern"),
    ("resortRoofEnding", "ResortRoofEnding"),
    ("resortmirror", "ResortMirror"),
    ("ridgeGate", "RidgeGate"),
    ("risingLava", "RisingLava"),
    ("rotateSpinner", "StarRotateSpinner"),
    ("sandwichLava", "SandwichLava"),
    ("seeker", "Seeker"),
    ("seekerBarrier", "SeekerBarrier"),
    ("seekerStatue", "SeekerStatue"),
    ("sinkingPlatform", "SinkingPlatform"),
    ("slider", "Slider"),
    ("soundSource", "SoundSourceEntity"),
    ("spikesDown", "Spikes"),
    ("spikesLeft", "Spikes"),
    ("spikesRight", "Spikes"),
    ("spikesUp", "Spikes"),
    ("spinner", "DustStaticSpinner"),
    ("spring", "Spring"),
    ("starClimbController", "StarJumpController"),
    ("starJumpBlock", "StarJumpBlock"),
    ("strawberry", "Strawberry"),
    ("summitGemManager", "SummitGemManager"),
    ("summitcheckpoint", "SummitCheckpoint"),
    ("summitcloud", "SummitCloud"),
    ("summitgem", "SummitGem"),
    ("swapBlock", "SwapBlock"),
    ("switchBlock", "SwapBlock"),
    ("switchGate", "SwitchGate"),
    ("templeBigEyeball", "TempleBigEyeball"),
    ("templeCrackedBlock", "TempleCrackedBlock"),
    ("templeEye", "TempleEye"),
    ("templeGate", "TempleGate"),
    ("templeMirror", "TempleMirror"),
    ("templeMirrorPortal", "TempleMirrorPortal"),
    ("tentacles", "ReflectionTentacles"),
    ("theoCrystal", "TheoCrystal"),
    ("theoCrystalPedestal", "TheoCrystalPedestal"),
    ("torch", "Torch"),
    ("touchSwitch", "TouchSwitch"),
    ("towerviewer", "Lookout"),
    ("trackSpinner", "StarTrackSpinner"),
    ("trapdoor", "Trapdoor"),
    ("triggerSpikesDown", "TriggerSpikes"),
    ("triggerSpikesLeft", "TriggerSpikes"),
    ("triggerSpikesRight", "TriggerSpikes"),
    ("triggerSpikesUp", "TriggerSpikes"),
    ("wallBooster", "WallBooster"),
    ("wallSpringLeft", "Spring"),
    ("wallSpringRight", "Spring"),
    ("water", "Water"),
    ("waterfall", "WaterFall"),
    ("wavedashmachine", "WaveDashTutorialMachine"),
    ("whiteblock", "WhiteBlock"),
    ("wire", "Wire"),
    ("zipMover", "ZipMover"),
];

/// Vanilla trigger kind -> runtime class name. The full trigger switch is
/// listed because every trigger is instantiated as a `Trigger` subclass.
const TRIGGER_RUNTIME_TYPES: &[(&str, &str)] = &[
    ("eventTrigger", "EventTrigger"),
    ("musicFadeTrigger", "MusicFadeTrigger"),
    ("musicTrigger", "MusicTrigger"),
    ("altMusicTrigger", "AltMusicTrigger"),
    ("cameraOffsetTrigger", "CameraOffsetTrigger"),
    ("lightFadeTrigger", "LightFadeTrigger"),
    ("bloomFadeTrigger", "BloomFadeTrigger"),
    ("cameraTargetTrigger", "CameraTargetTrigger"),
    ("cameraAdvanceTargetTrigger", "CameraAdvanceTargetTrigger"),
    ("respawnTargetTrigger", "RespawnTargetTrigger"),
    ("changeRespawnTrigger", "ChangeRespawnTrigger"),
    ("windTrigger", "WindTrigger"),
    ("windAttackTrigger", "WindAttackTrigger"),
    ("minitextboxTrigger", "MiniTextboxTrigger"),
    ("oshiroTrigger", "OshiroTrigger"),
    ("interactTrigger", "InteractTrigger"),
    ("checkpointBlockerTrigger", "CheckpointBlockerTrigger"),
    ("lookoutBlocker", "LookoutBlocker"),
    ("stopBoostTrigger", "StopBoostTrigger"),
    ("noRefillTrigger", "NoRefillTrigger"),
    ("ambienceParamTrigger", "AmbienceParamTrigger"),
    ("creditsTrigger", "CreditsTrigger"),
    ("goldenBerryCollectTrigger", "GoldBerryCollectTrigger"),
    ("moonGlitchBackgroundTrigger", "MoonGlitchBackgroundTrigger"),
    ("blackholeStrength", "BlackholeStrengthTrigger"),
    ("rumbleTrigger", "RumbleTrigger"),
    ("birdPathTrigger", "BirdPathTrigger"),
    ("spawnFacingTrigger", "SpawnFacingTrigger"),
    ("detachFollowersTrigger", "DetachStrawberryTrigger"),
];

fn normalize_type_name(type_name: &str) -> &str {
    type_name
        .rsplit(['.', '+'])
        .next()
        .unwrap_or(type_name)
        .trim()
}

fn entity_runtime_class(kind: &str) -> Option<&'static str> {
    ENTITY_RUNTIME_TYPES
        .iter()
        .find_map(|(candidate, class)| (*candidate == kind).then_some(*class))
}

fn trigger_runtime_class(kind: &str) -> Option<&'static str> {
    TRIGGER_RUNTIME_TYPES
        .iter()
        .find_map(|(candidate, class)| (*candidate == kind).then_some(*class))
}

fn trigger_kind_for_runtime_class(class: &str) -> Option<&'static str> {
    TRIGGER_RUNTIME_TYPES
        .iter()
        .find_map(|(kind, candidate)| (*candidate == class).then_some(*kind))
}

fn is_known_entity_runtime_class(class: &str) -> bool {
    ENTITY_RUNTIME_TYPES
        .iter()
        .any(|(_, candidate)| *candidate == class)
}

#[derive(Debug, Clone, Copy, Serialize)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Rect {
    fn values(self) -> [f64; 4] {
        [self.x, self.y, self.w, self.h]
    }
}

#[derive(Debug, Clone)]
struct Item {
    runtime_class: String,
    label: String,
    position: [f64; 2],
    rect: Option<Rect>,
    external_id: Option<i64>,
}

#[derive(Debug, Serialize)]
struct ItemSummary {
    runtime_class: String,
    label: String,
    position: [f64; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    external_id: Option<i64>,
}

impl Item {
    fn summary(&self) -> ItemSummary {
        ItemSummary {
            runtime_class: self.runtime_class.clone(),
            label: self.label.clone(),
            position: self.position,
            external_id: self.external_id,
        }
    }
}

#[derive(Debug, Serialize)]
struct ColliderDiff {
    external_world: [f64; 4],
    releste: [f64; 4],
    max_error: f64,
}

#[derive(Debug, Serialize)]
struct PairMismatch {
    runtime_class: String,
    external_label: String,
    releste_label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    external_id: Option<i64>,
    external_position: [f64; 2],
    releste_position: [f64; 2],
    position_error: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    collider: Option<ColliderDiff>,
}

#[derive(Debug, Default, Serialize)]
struct ComparisonReport {
    external_present: bool,
    external_total: usize,
    releste_total: usize,
    matched_pairs: usize,
    mismatched_pairs: usize,
    collider_compared: usize,
    collider_mismatches: usize,
    collider_uncompared: usize,
    unmatched_external: Vec<ItemSummary>,
    unmatched_releste: Vec<ItemSummary>,
    mismatches: Vec<PairMismatch>,
}

impl ComparisonReport {
    fn matched(&self) -> bool {
        !self.external_present
            || (self.mismatched_pairs == 0
                && self.unmatched_external.is_empty()
                && self.unmatched_releste.is_empty())
    }
}

#[derive(Debug, Serialize)]
struct SpawnReport {
    compared: bool,
    matched: Option<bool>,
    external_player: Option<[f64; 2]>,
    releste_spawn: Option<[f64; 2]>,
    releste_spawn_count: usize,
    max_error: Option<f64>,
}

fn nearest_room_spawn(room: &Room) -> (Option<[f64; 2]>, usize) {
    // Vanilla `Level.DefaultSpawnPoint` -> `Spawns.ClosestTo((Bounds.Left, Bounds.Bottom))`
    // (`references/Celeste.exe.cs.d/Celeste/Level.cs:290`, `Session.cs:256-258`):
    // a strict `<` scan keeps the first spawn on a tie.
    let corner = [room.bounds.x, room.bounds.y + room.bounds.h];
    let mut best: Option<([f64; 2], f64)> = None;
    let mut count = 0usize;
    for entity in &room.entities {
        if entity.kind != "player" {
            continue;
        }
        count += 1;
        let world = [room.bounds.x + entity.x, room.bounds.y + entity.y];
        let dx = world[0] - corner[0];
        let dy = world[1] - corner[1];
        let distance = dx * dx + dy * dy;
        if best.is_none_or(|(_, best_distance)| distance < best_distance) {
            best = Some((world, distance));
        }
    }
    (best.map(|(spawn, _)| spawn), count)
}

fn compare_spawn(room: &Room, external: &ExternalGeometry, tol: f64) -> SpawnReport {
    let (releste_spawn, releste_spawn_count) = nearest_room_spawn(room);
    let external_player = external.player_pos;
    let (compared, matched, max_error) = match (releste_spawn, external_player) {
        (Some(releste), Some(external)) => {
            let error = max_abs_2d(releste, external);
            (true, Some(error <= tol), Some(error))
        }
        _ => (false, None, None),
    };
    SpawnReport {
        compared,
        matched,
        external_player,
        releste_spawn,
        releste_spawn_count,
        max_error,
    }
}

fn max_abs_2d(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).abs().max((a[1] - b[1]).abs())
}

fn max_abs_4d(a: [f64; 4], b: [f64; 4]) -> f64 {
    a.iter()
        .zip(b.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f64, f64::max)
}

fn compare_items(
    releste_items: Vec<Item>,
    external_items: Vec<Item>,
    external_present: bool,
    tol: f64,
    max_diffs: usize,
) -> ComparisonReport {
    let mut report = ComparisonReport {
        external_present,
        external_total: external_items.len(),
        releste_total: releste_items.len(),
        ..ComparisonReport::default()
    };
    if !external_present {
        return report;
    }

    let mut used = vec![false; releste_items.len()];
    for external in external_items {
        let mut candidate: Option<(usize, f64)> = None;
        for (index, releste) in releste_items.iter().enumerate() {
            if used[index] || releste.runtime_class != external.runtime_class {
                continue;
            }
            let error = max_abs_2d(releste.position, external.position);
            if candidate.is_none_or(|(_, best)| error < best) {
                candidate = Some((index, error));
            }
        }
        let Some((index, position_error)) = candidate else {
            report.unmatched_external.push(external.summary());
            continue;
        };
        used[index] = true;
        let releste = &releste_items[index];

        let collider = match (releste.rect, external.rect) {
            (Some(releste_rect), Some(external_rect)) => {
                report.collider_compared += 1;
                let external_values = external_rect.values();
                let releste_values = releste_rect.values();
                let error = max_abs_4d(external_values, releste_values);
                if error > tol {
                    report.collider_mismatches += 1;
                    Some(ColliderDiff {
                        external_world: external_values,
                        releste: releste_values,
                        max_error: error,
                    })
                } else {
                    None
                }
            }
            (Some(_), None) | (None, Some(_)) => {
                report.collider_uncompared += 1;
                None
            }
            (None, None) => None,
        };

        if position_error > tol || collider.is_some() {
            report.mismatched_pairs += 1;
            if report.mismatches.len() < max_diffs {
                report.mismatches.push(PairMismatch {
                    runtime_class: external.runtime_class.clone(),
                    external_label: external.label.clone(),
                    releste_label: releste.label.clone(),
                    external_id: external.external_id,
                    external_position: external.position,
                    releste_position: releste.position,
                    position_error,
                    collider,
                });
            }
        } else {
            report.matched_pairs += 1;
        }
    }

    for (index, releste) in releste_items.iter().enumerate() {
        if !used[index] {
            report.unmatched_releste.push(releste.summary());
        }
    }
    report
}

fn releste_entity_items(room: &Room) -> (Vec<Item>, BTreeMap<String, usize>) {
    let mut items = Vec::new();
    let mut unmapped = BTreeMap::new();
    for entity in &room.entities {
        if entity.kind == "player" {
            // Player spawns are compared through `SpawnReport`, not as runtime entities.
            continue;
        }
        let Some(runtime_class) = entity_runtime_class(&entity.kind) else {
            *unmapped.entry(entity.kind.clone()).or_insert(0) += 1;
            continue;
        };
        let world = [room.bounds.x + entity.x, room.bounds.y + entity.y];
        let local_rect = match entity.kind.as_str() {
            // `IntroCrusher : Solid(position, data.Width, data.Height)`
            // (`IntroCrusher.cs:21-28`) -> Hitbox(width, height) at local (0, 0).
            "introCrusher" => match (entity.width, entity.height) {
                (Some(w), Some(h)) => Some(Rect {
                    x: 0.0,
                    y: 0.0,
                    w,
                    h,
                }),
                _ => None,
            },
            // `JumpThru : Has Collider = new Hitbox(width, 5f)`
            // (`JumpThru.cs:10-16`), with width from `data.Width`.
            "jumpThru" => entity.width.map(|w| Rect {
                x: 0.0,
                y: 0.0,
                w,
                h: 5.0,
            }),
            // `Killbox : Entity` sets `Collider = new Hitbox(data.Width, 32f)`
            // (`Killbox.cs:10-15`, `service.rs::killbox_boxes`).
            "killbox" => entity.width.map(|w| Rect {
                x: 0.0,
                y: 0.0,
                w,
                h: 32.0,
            }),
            _ => None,
        };
        let rect = local_rect.map(|local| Rect {
            x: world[0] + local.x,
            y: world[1] + local.y,
            w: local.w,
            h: local.h,
        });
        items.push(Item {
            runtime_class: runtime_class.to_string(),
            label: entity.kind.clone(),
            position: world,
            rect,
            external_id: None,
        });
    }
    (items, unmapped)
}

fn releste_trigger_items(room: &Room) -> (Vec<Item>, BTreeMap<String, usize>) {
    let mut items = Vec::new();
    let mut unmapped = BTreeMap::new();
    for trigger in &room.triggers {
        let Some(runtime_class) = trigger_runtime_class(&trigger.kind) else {
            *unmapped.entry(trigger.kind.clone()).or_insert(0) += 1;
            continue;
        };
        let world = [room.bounds.x + trigger.x, room.bounds.y + trigger.y];
        items.push(Item {
            runtime_class: runtime_class.to_string(),
            label: trigger.kind.clone(),
            position: world,
            rect: Some(Rect {
                x: world[0],
                y: world[1],
                w: trigger.width,
                h: trigger.height,
            }),
            external_id: None,
        });
    }
    (items, unmapped)
}

struct ExternalItems {
    entities: Vec<Item>,
    triggers: Vec<Item>,
    unmapped_types: BTreeMap<String, usize>,
}

fn external_items(external: &ExternalGeometry) -> ExternalItems {
    let mut entities = Vec::new();
    let mut triggers = Vec::new();
    let mut unmapped_types = BTreeMap::new();
    let Some(raw_entities) = &external.entities else {
        return ExternalItems {
            entities,
            triggers,
            unmapped_types,
        };
    };
    for entity in raw_entities {
        let class = normalize_type_name(&entity.type_name);
        let (target, runtime_class) = if let Some(kind) = trigger_kind_for_runtime_class(class) {
            let _ = kind;
            (&mut triggers, class)
        } else if is_known_entity_runtime_class(class) {
            (&mut entities, class)
        } else {
            *unmapped_types.entry(entity.type_name.clone()).or_insert(0) += 1;
            continue;
        };
        let rect = entity.collider.map(|local| Rect {
            x: entity.position[0] + local[0],
            y: entity.position[1] + local[1],
            w: local[2],
            h: local[3],
        });
        target.push(Item {
            runtime_class: runtime_class.to_string(),
            label: entity.type_name.clone(),
            position: entity.position,
            rect,
            external_id: entity.id,
        });
    }
    ExternalItems {
        entities,
        triggers,
        unmapped_types,
    }
}

#[derive(Debug, Serialize)]
struct BoundsReport {
    matched: bool,
    external: [f64; 4],
    releste: [f64; 4],
    max_error: f64,
}

#[derive(Debug, Serialize)]
struct DimensionsReport {
    matched: bool,
    external: [usize; 2],
    releste: [usize; 2],
}

#[derive(Debug, Clone, Serialize)]
struct TileDiff {
    x: usize,
    y: usize,
    external_solid: bool,
    releste_tile: u16,
    releste_solid: bool,
}

#[derive(Debug, Serialize)]
struct Report {
    matched: bool,
    room: String,
    external_room: Option<String>,
    tolerance: f64,
    bounds: BoundsReport,
    dimensions: DimensionsReport,
    cells_compared: usize,
    tile_mismatches: usize,
    tile_mismatches_listed: usize,
    tile_diffs: Vec<TileDiff>,
    spawn: SpawnReport,
    entities: ComparisonReport,
    triggers: ComparisonReport,
    unmapped_external_types: BTreeMap<String, usize>,
    unmapped_releste_entities: BTreeMap<String, usize>,
    unmapped_releste_triggers: BTreeMap<String, usize>,
}

fn compare(room: &Room, external: &ExternalGeometry, tol: f64, max_diffs: usize) -> Report {
    let releste_bounds = room.bounds.values();
    let mut max_error = 0.0f64;
    for (releste, external) in releste_bounds.iter().zip(external.bounds.iter()) {
        max_error = max_error.max((releste - external).abs());
    }
    let bounds_matched = max_error <= tol;

    let dimensions_matched =
        room.tiles.width == external.width && room.tiles.height == external.height;

    let overlap_width = room.tiles.width.min(external.width);
    let overlap_height = room.tiles.height.min(external.height);
    let mut cells_compared = 0usize;
    let mut tile_mismatches = 0usize;
    let mut tile_diffs = Vec::new();
    for y in 0..overlap_height {
        for x in 0..overlap_width {
            cells_compared += 1;
            let releste_tile = room.tiles.rows[y][x];
            let releste_solid = releste_tile != 0;
            let external_solid = external.rows[y][x];
            if releste_solid != external_solid {
                tile_mismatches += 1;
                if tile_diffs.len() < max_diffs {
                    tile_diffs.push(TileDiff {
                        x,
                        y,
                        external_solid,
                        releste_tile,
                        releste_solid,
                    });
                }
            }
        }
    }

    let spawn = compare_spawn(room, external, tol);
    let (releste_entities, unmapped_releste_entities) = releste_entity_items(room);
    let (releste_triggers, unmapped_releste_triggers) = releste_trigger_items(room);
    let external_items = external_items(external);
    let entities = compare_items(
        releste_entities,
        external_items.entities,
        external.entities.is_some(),
        tol,
        max_diffs,
    );
    let triggers = compare_items(
        releste_triggers,
        external_items.triggers,
        external.entities.is_some(),
        tol,
        max_diffs,
    );
    let matched = bounds_matched
        && dimensions_matched
        && tile_mismatches == 0
        && spawn.matched != Some(false)
        && entities.matched()
        && triggers.matched();
    Report {
        matched,
        room: room.name.clone(),
        external_room: external.room.clone(),
        tolerance: tol,
        bounds: BoundsReport {
            matched: bounds_matched,
            external: external.bounds,
            releste: releste_bounds,
            max_error,
        },
        dimensions: DimensionsReport {
            matched: dimensions_matched,
            external: [external.width, external.height],
            releste: [room.tiles.width, room.tiles.height],
        },
        cells_compared,
        tile_mismatches,
        tile_mismatches_listed: tile_diffs.len(),
        tile_diffs,
        spawn,
        entities,
        triggers,
        unmapped_external_types: external_items.unmapped_types,
        unmapped_releste_entities,
        unmapped_releste_triggers,
    }
}

fn ensure_finite(at: &str, what: &str, value: f64) -> Result<()> {
    ensure!(
        value.is_finite(),
        "{at}: `{what}` must be a finite number, got {value}"
    );
    Ok(())
}

fn format_bounds(values: [f64; 4]) -> String {
    format!(
        "[{}, {}, {}, {}]",
        values[0], values[1], values[2], values[3]
    )
}

fn print_human(report: &Report) {
    println!(
        "map compare: room {}, {}x{} external / {}x{} releste tiles, {} cell(s) compared",
        report.room,
        report.dimensions.external[0],
        report.dimensions.external[1],
        report.dimensions.releste[0],
        report.dimensions.releste[1],
        report.cells_compared
    );
    if report.matched {
        println!("result: matched");
    } else {
        println!(
            "result: MISMATCH (bounds={}, dimensions={}, tiles={}, spawn={}, entities={}, triggers={})",
            ok_label(report.bounds.matched),
            ok_label(report.dimensions.matched),
            if report.tile_mismatches == 0 {
                "ok"
            } else {
                "different"
            },
            optional_ok_label(report.spawn.matched),
            comparison_ok_label(&report.entities),
            comparison_ok_label(&report.triggers)
        );
    }
    if let Some(external_room) = &report.external_room
        && external_room != &report.room
    {
        println!(
            "external observation room: {external_room} (compared with Releste room {})",
            report.room
        );
    }
    if !report.bounds.matched {
        println!(
            "bounds: external {}, releste {} (max error {:.6} px > tol {:.6})",
            format_bounds(report.bounds.external),
            format_bounds(report.bounds.releste),
            report.bounds.max_error,
            report.tolerance
        );
    } else {
        println!(
            "bounds: {}, max error {:.6} px",
            format_bounds(report.bounds.releste),
            report.bounds.max_error
        );
    }
    if !report.dimensions.matched {
        println!(
            "dimensions: external {}x{}, releste {}x{}",
            report.dimensions.external[0],
            report.dimensions.external[1],
            report.dimensions.releste[0],
            report.dimensions.releste[1]
        );
    }
    for diff in &report.tile_diffs {
        println!(
            "  tile ({}, {}): external solid={}, releste solid={} (tile id 0x{:04x})",
            diff.x, diff.y, diff.external_solid, diff.releste_solid, diff.releste_tile
        );
    }
    if report.tile_mismatches > report.tile_mismatches_listed {
        println!(
            "  ... {} more differing tile(s) not listed (--max-diffs {})",
            report.tile_mismatches - report.tile_mismatches_listed,
            report.tile_mismatches_listed
        );
    }
    print_spawn(&report.spawn, report.tolerance);
    print_comparison("entities", &report.entities, report.tolerance);
    print_comparison("triggers", &report.triggers, report.tolerance);
    print_unmapped(
        "unmapped external entity types",
        &report.unmapped_external_types,
    );
    print_unmapped(
        "unmapped Releste entity kinds",
        &report.unmapped_releste_entities,
    );
    print_unmapped(
        "unmapped Releste trigger kinds",
        &report.unmapped_releste_triggers,
    );
}

fn ok_label(ok: bool) -> &'static str {
    if ok { "ok" } else { "different" }
}

fn optional_ok_label(ok: Option<bool>) -> &'static str {
    match ok {
        Some(true) => "ok",
        Some(false) => "different",
        None => "uncompared",
    }
}

fn comparison_ok_label(report: &ComparisonReport) -> &'static str {
    if !report.external_present {
        "uncompared"
    } else if report.matched() {
        "ok"
    } else {
        "different"
    }
}

fn format_rect(rect: [f64; 4]) -> String {
    format!("[{}, {}, {}, {}]", rect[0], rect[1], rect[2], rect[3])
}

fn print_spawn(spawn: &SpawnReport, tol: f64) {
    if !spawn.compared {
        println!(
            "spawn: not compared (external player pos={}, releste room spawns={})",
            spawn
                .external_player
                .map(format_point)
                .unwrap_or_else(|| "missing".to_string()),
            spawn.releste_spawn_count
        );
        return;
    }
    let releste = spawn
        .releste_spawn
        .expect("compared spawn has a Releste value");
    let external = spawn
        .external_player
        .expect("compared spawn has an external value");
    if spawn.matched == Some(true) {
        println!(
            "spawn: {} (error {:.6} px, {} room spawn(s))",
            format_point(releste),
            spawn.max_error.unwrap_or(0.0),
            spawn.releste_spawn_count
        );
    } else {
        println!(
            "spawn: MISMATCH external {}, releste {} (error {:.6} px > tol {:.6})",
            format_point(external),
            format_point(releste),
            spawn.max_error.unwrap_or(0.0),
            tol
        );
    }
}

fn format_point(point: [f64; 2]) -> String {
    format!("[{}, {}]", point[0], point[1])
}

fn print_comparison(label: &str, report: &ComparisonReport, tol: f64) {
    if !report.external_present {
        println!("{label}: not compared (external input has no `entities` array)");
        return;
    }
    let status = if report.matched() {
        "matched"
    } else {
        "MISMATCH"
    };
    println!(
        "{label}: {status} ({} releste, {} external; {} matched pair(s), {} mismatched, {} collider compared, {} collider uncompared)",
        report.releste_total,
        report.external_total,
        report.matched_pairs,
        report.mismatched_pairs,
        report.collider_compared,
        report.collider_uncompared
    );
    for mismatch in &report.mismatches {
        let id = mismatch
            .external_id
            .map(|id| format!(" (id {id})"))
            .unwrap_or_default();
        if mismatch.position_error > tol {
            println!(
                "  {} {} vs {}{}: position {}, {} (error {:.6} px > tol {:.6})",
                mismatch.runtime_class,
                mismatch.external_label,
                mismatch.releste_label,
                id,
                format_point(mismatch.external_position),
                format_point(mismatch.releste_position),
                mismatch.position_error,
                tol
            );
        } else {
            println!(
                "  {} {} vs {}{}: position {} (ok)",
                mismatch.runtime_class,
                mismatch.external_label,
                mismatch.releste_label,
                id,
                format_point(mismatch.external_position)
            );
        }
        if let Some(collider) = &mismatch.collider {
            println!(
                "    collider: external world {}, releste {} (error {:.6} px > tol {:.6})",
                format_rect(collider.external_world),
                format_rect(collider.releste),
                collider.max_error,
                tol
            );
        }
    }
    for item in &report.unmatched_external {
        let id = item
            .external_id
            .map(|id| format!(" id={id}"))
            .unwrap_or_default();
        println!(
            "  unmatched external: {} `{}` at {}{}",
            item.runtime_class,
            item.label,
            format_point(item.position),
            id
        );
    }
    for item in &report.unmatched_releste {
        println!(
            "  unmatched releste: {} `{}` at {}",
            item.runtime_class,
            item.label,
            format_point(item.position)
        );
    }
}

fn print_unmapped(label: &str, counts: &BTreeMap<String, usize>) {
    if counts.is_empty() {
        return;
    }
    let listed: Vec<String> = counts
        .iter()
        .map(|(name, count)| format!("{name}={count}"))
        .collect();
    println!("{label}: {}", listed.join(", "));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn clean_external() -> ExternalGeometry {
        ExternalGeometry {
            room: Some("lvl_0".to_string()),
            bounds: [0.0, 0.0, 16.0, 8.0],
            width: 2,
            height: 1,
            rows: vec![vec![true, false]],
            player_pos: None,
            entities: None,
        }
    }

    fn clean_room() -> Room {
        Room {
            name: "lvl_0".to_string(),
            bounds: Bounds {
                x: 0.0,
                y: 0.0,
                w: 16.0,
                h: 8.0,
            },
            tiles: TileGrid {
                width: 2,
                height: 1,
                rows: vec![vec![1, 0]],
            },
            entities: Vec::new(),
            triggers: Vec::new(),
        }
    }

    #[test]
    fn matching_room_normalizes_nonzero_tile_ids_to_solid() {
        let mut room = clean_room();
        room.tiles.rows[0][0] = 0x1f;
        let report = compare(&room, &clean_external(), 0.0, 10);
        assert!(report.matched);
        assert_eq!(report.tile_mismatches, 0);
    }

    #[test]
    fn detects_bounds_and_tile_differences() {
        let mut external = clean_external();
        external.bounds[0] = 1.0;
        external.rows[0][1] = true;
        let report = compare(&clean_room(), &external, 0.0, 10);
        assert!(!report.matched);
        assert!(!report.bounds.matched);
        assert_eq!(report.tile_mismatches, 1);
        let diff = &report.tile_diffs[0];
        assert_eq!((diff.x, diff.y), (1, 0));
        assert!(diff.external_solid);
        assert!(!diff.releste_solid);

        let tolerant = compare(&clean_room(), &external, 1.0, 10);
        assert!(tolerant.bounds.matched);
        assert!(!tolerant.matched);
    }

    #[test]
    fn dimensions_must_match_even_when_overlap_matches() {
        let mut external = clean_external();
        external.width = 1;
        external.rows = vec![vec![true]];
        let report = compare(&clean_room(), &external, 0.0, 10);
        assert!(!report.dimensions.matched);
        assert_eq!(report.tile_mismatches, 0);
        assert!(!report.matched);
    }

    #[test]
    fn parses_wrapped_observation_and_bare_geometry() {
        let wrapped = json!({
            "observation": {
                "room": "lvl_0",
                "room_geometry": {
                    "tile_size": 8,
                    "bounds": [0, 0, 16, 8],
                    "tile_origin": [0, 0],
                    "width": 2,
                    "height": 1,
                    "solids": ["10"]
                }
            }
        });
        let parsed = parse_external(&wrapped, "test").unwrap();
        assert_eq!(parsed.room.as_deref(), Some("lvl_0"));
        assert_eq!(parsed.rows, vec![vec![true, false]]);

        let bare = json!({
            "tile_size": 8,
            "bounds": [0, 0, 16, 8],
            "width": 2,
            "height": 1,
            "solids": ["10"]
        });
        assert_eq!(parse_external(&bare, "test").unwrap().room, None);
    }

    #[test]
    fn rejects_malformed_external_geometry() {
        let bad_tile_size = json!({
            "tile_size": 16,
            "bounds": [0, 0, 16, 8],
            "width": 2,
            "height": 1,
            "solids": ["10"]
        });
        assert!(parse_external(&bad_tile_size, "test").is_err());

        let bad_rows = json!({
            "tile_size": 8,
            "bounds": [0, 0, 16, 8],
            "width": 2,
            "height": 1,
            "solids": ["20"]
        });
        assert!(parse_external(&bad_rows, "test").is_err());

        let short_row = json!({
            "tile_size": 8,
            "bounds": [0, 0, 16, 8],
            "width": 2,
            "height": 1,
            "solids": ["1"]
        });
        assert!(parse_external(&short_row, "test").is_err());

        let null_geometry = json!({
            "room": "lvl_0",
            "room_geometry": null
        });
        assert!(parse_external(&null_geometry, "test").is_err());
    }

    #[test]
    fn selects_override_then_external_room_then_single_dump_room() {
        let dump = Dump {
            rooms: vec![
                Room {
                    name: "lvl_0".to_string(),
                    bounds: clean_room().bounds,
                    tiles: TileGrid {
                        width: 2,
                        height: 1,
                        rows: vec![vec![1, 0]],
                    },
                    entities: Vec::new(),
                    triggers: Vec::new(),
                },
                Room {
                    name: "lvl_1".to_string(),
                    bounds: clean_room().bounds,
                    tiles: TileGrid {
                        width: 2,
                        height: 1,
                        rows: vec![vec![1, 0]],
                    },
                    entities: Vec::new(),
                    triggers: Vec::new(),
                },
            ],
        };
        let external = clean_external();
        assert_eq!(select_room(&dump, &external, None).unwrap(), "lvl_0");
        assert_eq!(
            select_room(&dump, &external, Some("lvl_1")).unwrap(),
            "lvl_1"
        );
        let mut no_room = clean_external();
        no_room.room = None;
        assert!(select_room(&dump, &no_room, None).is_err());
        let single = Dump {
            rooms: vec![Room {
                name: "only".to_string(),
                bounds: clean_room().bounds,
                tiles: TileGrid {
                    width: 2,
                    height: 1,
                    rows: vec![vec![1, 0]],
                },
                entities: Vec::new(),
                triggers: Vec::new(),
            }],
        };
        assert_eq!(select_room(&single, &no_room, None).unwrap(), "only");
    }
}
