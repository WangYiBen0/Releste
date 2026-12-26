//! Audit entity and trigger coverage in Releste `releste.mapdump.v1` dumps.
//!
//! The audit answers a concrete question before parity work starts: which map
//! entity/trigger kinds actually occur in the converted maps, how often, and
//! what is the engine's honest support status for each kind? It reads only
//! converted JSON dumps and a standalone status manifest. It never links the
//! game crate, runs content conversion or reads original `.bin` files
//! (AGENTS.md 4.6).
//!
//! Status definitions are intentionally narrow:
//! - `supported`: the engine does what this map entity needs for its role.
//! - `partial`: some behavior exists and has documented gaps.
//! - `placeholder`: drawn as a static frame, active behavior missing.
//! - `unsupported`: no runtime behavior (usually warned once and skipped).
//! - `informational`: deliberately no-op/marker data, no gameplay expected.
//! - `unknown`: kind absent from the manifest; classify it before relying on it.
//!
//! The built-in manifest lives in `tools/entity-audit/manifest.json` and is
//! embedded at build time. `--manifest PATH` replaces it, and `--deny` turns
//! selected statuses (for example `placeholder,unknown`) into a failing exit.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context as _, Result, anyhow, ensure};
use clap::Parser;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const RELESTE_SCHEMA: &str = "releste.mapdump.v1";
const MANIFEST_VERSION: u32 = 1;
const BUILTIN_MANIFEST: &str = include_str!("../manifest.json");

#[derive(Debug, Parser)]
#[command(
    name = "releste-entity-audit",
    about = "Audit entity and trigger kinds/status coverage in releste.mapdump.v1 files"
)]
struct Args {
    /// Releste map dump JSON files (`releste ... --dump-map PATH`)
    #[arg(value_name = "DUMP", required = true)]
    dumps: Vec<PathBuf>,

    /// Status manifest JSON; defaults to the built-in raw vanilla map manifest
    #[arg(long, value_name = "PATH")]
    manifest: Option<PathBuf>,

    /// Print one JSON report on stdout instead of the human summary
    #[arg(long)]
    json: bool,

    /// Comma-separated statuses that make the audit exit 1 when present
    /// (supported, partial, placeholder, unsupported, informational, unknown)
    #[arg(long, value_name = "STATUS,...", default_value = "")]
    deny: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Supported,
    Partial,
    Placeholder,
    Unsupported,
    Informational,
    Unknown,
}

impl Status {
    const ALL: [Status; 6] = [
        Status::Supported,
        Status::Partial,
        Status::Placeholder,
        Status::Unsupported,
        Status::Informational,
        Status::Unknown,
    ];

    fn as_str(self) -> &'static str {
        match self {
            Self::Supported => "supported",
            Self::Partial => "partial",
            Self::Placeholder => "placeholder",
            Self::Unsupported => "unsupported",
            Self::Informational => "informational",
            Self::Unknown => "unknown",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.as_str() == text)
    }
}

#[derive(Debug, Clone, Default, Serialize)]
struct StatusCounts {
    supported: usize,
    partial: usize,
    placeholder: usize,
    unsupported: usize,
    informational: usize,
    unknown: usize,
}

impl StatusCounts {
    fn add(&mut self, status: Status, count: usize) {
        match status {
            Status::Supported => self.supported += count,
            Status::Partial => self.partial += count,
            Status::Placeholder => self.placeholder += count,
            Status::Unsupported => self.unsupported += count,
            Status::Informational => self.informational += count,
            Status::Unknown => self.unknown += count,
        }
    }

    fn get(&self, status: Status) -> usize {
        match status {
            Status::Supported => self.supported,
            Status::Partial => self.partial,
            Status::Placeholder => self.placeholder,
            Status::Unsupported => self.unsupported,
            Status::Informational => self.informational,
            Status::Unknown => self.unknown,
        }
    }
}

#[derive(Debug, Deserialize)]
struct Manifest {
    version: u32,
    #[serde(default)]
    entities: BTreeMap<String, ManifestEntry>,
    #[serde(default)]
    triggers: BTreeMap<String, ManifestEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestEntry {
    status: Status,
    #[serde(default)]
    note: Option<String>,
}

impl Manifest {
    fn parse(text: &str, at: &str) -> Result<Self> {
        let manifest: Manifest =
            serde_json::from_str(text).with_context(|| format!("{at}: invalid manifest JSON"))?;
        ensure!(
            manifest.version == MANIFEST_VERSION,
            "{at}: unsupported manifest version {} (expected {MANIFEST_VERSION})",
            manifest.version
        );
        Ok(manifest)
    }
}

#[derive(Debug, Deserialize)]
struct RawDump {
    schema: String,
    #[serde(default)]
    rooms: Vec<RawRoom>,
}

#[derive(Debug, Deserialize)]
struct RawRoom {
    #[serde(default)]
    name: String,
    #[serde(default)]
    entities: Vec<RawEntity>,
    #[serde(default)]
    triggers: Vec<RawTrigger>,
}

#[derive(Debug, Deserialize)]
struct RawEntity {
    kind: String,
    #[serde(default)]
    properties: BTreeMap<String, Value>,
}

#[derive(Debug, Deserialize)]
struct RawTrigger {
    kind: String,
}

#[derive(Debug, Default)]
struct KindAccumulator {
    count: usize,
    properties: BTreeMap<String, usize>,
}

#[derive(Debug, Serialize)]
struct KindReport {
    kind: String,
    status: Status,
    count: usize,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    properties: BTreeMap<String, usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

#[derive(Debug, Serialize)]
struct Report {
    manifest_version: u32,
    dump_count: usize,
    room_count: usize,
    entity_total: usize,
    trigger_total: usize,
    entity_status_counts: StatusCounts,
    trigger_status_counts: StatusCounts,
    entities: Vec<KindReport>,
    triggers: Vec<KindReport>,
    denied_statuses: Vec<&'static str>,
    denied_found: bool,
}

fn main() -> ExitCode {
    let args = Args::parse();
    match run(&args) {
        Ok((report, denied)) => {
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
            if denied {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::from(2)
        }
    }
}

fn run(args: &Args) -> Result<(Report, bool)> {
    ensure!(!args.dumps.is_empty(), "at least one map dump is required");
    let deny = parse_deny(&args.deny)?;
    let manifest = match &args.manifest {
        Some(path) => {
            let text = fs::read_to_string(path)
                .with_context(|| format!("failed to read manifest {}", path.display()))?;
            Manifest::parse(&text, &path.display().to_string())?
        }
        None => Manifest::parse(BUILTIN_MANIFEST, "built-in entity-audit manifest")?,
    };

    let mut room_count = 0usize;
    let mut entity_accumulator: BTreeMap<String, KindAccumulator> = BTreeMap::new();
    let mut trigger_accumulator: BTreeMap<String, KindAccumulator> = BTreeMap::new();
    let mut entity_total = 0usize;
    let mut trigger_total = 0usize;

    for path in &args.dumps {
        let text = fs::read_to_string(path)
            .with_context(|| format!("failed to read Releste map dump {}", path.display()))?;
        let dump: RawDump = serde_json::from_str(&text)
            .with_context(|| format!("{}: invalid Releste map dump JSON", path.display()))?;
        ensure!(
            dump.schema == RELESTE_SCHEMA,
            "{}: expected schema `{RELESTE_SCHEMA}`, got {:?}",
            path.display(),
            dump.schema
        );
        for room in dump.rooms {
            room_count += 1;
            let room_at = format!("{}: room {:?}", path.display(), room.name);
            for entity in room.entities {
                ensure!(
                    !entity.kind.is_empty(),
                    "{room_at}: entity has an empty kind"
                );
                entity_total += 1;
                let entry = entity_accumulator.entry(entity.kind).or_default();
                entry.count += 1;
                for property in entity.properties.keys() {
                    *entry.properties.entry(property.clone()).or_insert(0) += 1;
                }
            }
            for trigger in room.triggers {
                ensure!(
                    !trigger.kind.is_empty(),
                    "{room_at}: trigger has an empty kind"
                );
                trigger_total += 1;
                let entry = trigger_accumulator.entry(trigger.kind).or_default();
                entry.count += 1;
            }
        }
    }

    let entities = build_kind_reports(entity_accumulator, &manifest.entities);
    let triggers = build_kind_reports(trigger_accumulator, &manifest.triggers);
    let entity_status_counts = count_statuses(&entities);
    let trigger_status_counts = count_statuses(&triggers);
    let denied_statuses: Vec<&'static str> = deny.iter().map(|status| status.as_str()).collect();
    let denied_found = deny.iter().any(|status| {
        entity_status_counts.get(*status) > 0 || trigger_status_counts.get(*status) > 0
    });

    Ok((
        Report {
            manifest_version: manifest.version,
            dump_count: args.dumps.len(),
            room_count,
            entity_total,
            trigger_total,
            entity_status_counts,
            trigger_status_counts,
            entities,
            triggers,
            denied_statuses,
            denied_found,
        },
        denied_found,
    ))
}

fn parse_deny(value: &str) -> Result<BTreeSet<Status>> {
    let mut statuses = BTreeSet::new();
    for part in value.split(',').map(str::trim) {
        if part.is_empty() {
            continue;
        }
        let status = Status::parse(part).ok_or_else(|| {
            let expected: Vec<&str> = Status::ALL.into_iter().map(Status::as_str).collect();
            anyhow!(
                "--deny has unknown status {part:?}; expected one of: {}",
                expected.join(", ")
            )
        })?;
        statuses.insert(status);
    }
    Ok(statuses)
}

fn build_kind_reports(
    accumulator: BTreeMap<String, KindAccumulator>,
    manifest: &BTreeMap<String, ManifestEntry>,
) -> Vec<KindReport> {
    let mut reports: Vec<KindReport> = accumulator
        .into_iter()
        .map(|(kind, stats)| {
            let entry = manifest.get(&kind);
            KindReport {
                status: entry.map_or(Status::Unknown, |entry| entry.status),
                note: entry.and_then(|entry| entry.note.clone()),
                kind,
                count: stats.count,
                properties: stats.properties,
            }
        })
        .collect();
    // Most frequent first, then kind name for deterministic output.
    reports.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.kind.cmp(&b.kind)));
    reports
}

fn count_statuses(reports: &[KindReport]) -> StatusCounts {
    let mut counts = StatusCounts::default();
    for report in reports {
        counts.add(report.status, report.count);
    }
    counts
}

fn print_human(report: &Report) {
    println!(
        "entity audit: {} dump(s), {} room(s), {} entity occurrence(s), {} trigger occurrence(s)",
        report.dump_count, report.room_count, report.entity_total, report.trigger_total
    );
    println!(
        "entity statuses: {}",
        format_status_counts(&report.entity_status_counts)
    );
    println!(
        "trigger statuses: {}",
        format_status_counts(&report.trigger_status_counts)
    );
    print_kinds("entities", &report.entities);
    print_kinds("triggers", &report.triggers);
    if report.denied_statuses.is_empty() {
        println!("result: ok (no --deny statuses requested)");
    } else if report.denied_found {
        let present: Vec<&str> = report
            .denied_statuses
            .iter()
            .copied()
            .filter(|status| {
                let status = Status::parse(status).expect("validated status");
                report.entity_status_counts.get(status) > 0
                    || report.trigger_status_counts.get(status) > 0
            })
            .collect();
        println!(
            "result: DENIED (present denied statuses: {})",
            present.join(", ")
        );
    } else {
        println!(
            "result: ok (denied statuses absent: {})",
            report.denied_statuses.join(", ")
        );
    }
}

fn format_status_counts(counts: &StatusCounts) -> String {
    let mut parts = Vec::new();
    for status in Status::ALL {
        if counts.get(status) > 0 || status != Status::Unknown {
            parts.push(format!("{}={}", status.as_str(), counts.get(status)));
        }
    }
    parts.join(" ")
}

fn print_kinds(heading: &str, reports: &[KindReport]) {
    if reports.is_empty() {
        println!("{heading}: none");
        return;
    }
    println!("{heading}:");
    for report in reports {
        let note = report
            .note
            .as_deref()
            .filter(|_| !matches!(report.status, Status::Unsupported | Status::Unknown))
            .unwrap_or("");
        if note.is_empty() {
            println!(
                "  {:>6}  {:<13} {}",
                report.count,
                report.status.as_str(),
                report.kind
            );
        } else {
            println!(
                "  {:>6}  {:<13} {} - {}",
                report.count,
                report.status.as_str(),
                report.kind,
                note
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_manifest_parses_and_names_known_statuses() {
        let manifest = Manifest::parse(BUILTIN_MANIFEST, "built-in").expect("valid manifest");
        assert_eq!(manifest.version, MANIFEST_VERSION);
        assert_eq!(
            manifest.entities.get("player").map(|entry| entry.status),
            Some(Status::Partial)
        );
        assert_eq!(
            manifest
                .entities
                .get("flutterbird")
                .map(|entry| entry.status),
            Some(Status::Placeholder)
        );
        assert_eq!(
            manifest
                .triggers
                .get("eventTrigger")
                .map(|entry| entry.status),
            Some(Status::Partial)
        );
        assert_eq!(
            manifest
                .triggers
                .get("changeRespawnTrigger")
                .map(|entry| entry.status),
            Some(Status::Supported)
        );
    }

    #[test]
    fn deny_parser_accepts_status_lists_and_rejects_typos() {
        let deny = parse_deny("placeholder, unknown").unwrap();
        assert!(deny.contains(&Status::Placeholder));
        assert!(deny.contains(&Status::Unknown));
        assert!(parse_deny("placeholders").is_err());
        assert!(parse_deny("").unwrap().is_empty());
    }

    #[test]
    fn unknown_manifest_status_is_rejected_by_serde() {
        let bad = r#"{"version":1,"entities":{"x":{"status":"maybe"}}}"#;
        assert!(Manifest::parse(bad, "test").is_err());
    }

    #[test]
    fn counts_are_added_per_status() {
        let mut counts = StatusCounts::default();
        counts.add(Status::Supported, 2);
        counts.add(Status::Unknown, 3);
        assert_eq!(counts.supported, 2);
        assert_eq!(counts.unknown, 3);
        assert_eq!(counts.get(Status::Supported), 2);
        assert_eq!(counts.get(Status::Partial), 0);
    }
}
