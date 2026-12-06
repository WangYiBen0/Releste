//! The ROADMAP Appendix A log format, shared by every Releste binary.
//!
//! This lives in the kernel so that `releste`, `releste-editor`,
//! `releste-net-server` and `releste-content-pipeline` cannot drift apart: a
//! user switching between tools must not see two different log dialects.
//!
//! The kernel may own this. It is presentation of the `tracing` stream, not
//! game logic, so it does not violate AGENTS.md 4.1 (the kernel must not depend
//! on business crates); it depends on `tracing`/`tracing-subscriber` only.
//!
//! Layout, colors and the `NO_COLOR` rules all follow ROADMAP Appendix A;
//! this module only draws one `tracing` event as that line.

use std::fmt;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tracing::{Event, Level, Subscriber};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::Layer;

/// TRACE -- purple.
const C_TRACE: &str = "\x1b[35m";
/// DEBUG -- blue.
const C_DEBUG: &str = "\x1b[34m";
/// INFO -- green.
const C_INFO: &str = "\x1b[32m";
/// WARN -- yellow.
const C_WARN: &str = "\x1b[33m";
/// ERROR -- red.
const C_ERROR: &str = "\x1b[31m";
/// FATAL -- bright red (used only by the panic hook and the top level of `main`).
const C_FATAL: &str = "\x1b[91m";
/// `module>` is dimmed (ANSI faint), matching what the editor and the other
/// binaries printed before the format was unified: `tracing_subscriber`'s own
/// default styles the target with `Style::dimmed()` (`\e[2m`), and users are
/// used to that softer grey. Bright white (`\e[97m`) was the game's choice and
/// made the scope louder than the message it introduces.
const C_MODULE: &str = "\x1b[2m";
/// Reset.
const RESET: &str = "\x1b[0m";
/// Timestamp column: dimmed so it does not compete with the level tag.
const C_DIM: &str = "\x1b[2m";

/// Whether ANSI is enabled.
///
/// Color is applied only when all three hold: no `--no-color`, no `NO_COLOR`, and stdout is a terminal.
pub fn ansi_enabled(force_off: bool) -> bool {
    if force_off {
        return false;
    }
    std::env::var_os("NO_COLOR").is_none() && std::io::stdout().is_terminal()
}

/// Level -> (tag, color).
///
/// Uses comparisons instead of a `match`: `tracing::Level` is not an enum defined by this crate,
/// avoiding exhaustiveness changes with upstream versions.
fn level_style(level: Level) -> (&'static str, &'static str) {
    if level == Level::TRACE {
        ("[TRACE]", C_TRACE)
    } else if level == Level::DEBUG {
        ("[DEBUG]", C_DEBUG)
    } else if level == Level::INFO {
        ("[INFO]", C_INFO)
    } else if level == Level::WARN {
        ("[WARN]", C_WARN)
    } else {
        ("[ERROR]", C_ERROR)
    }
}

/// Draw a message as Appendix A's multi-line output (with a trailing `\n`).
///
/// The alignment anchor is the tag's `]`: every tag is right-aligned into 7 columns, so `]` always lands at index 6;
/// the message starts at `10 + len(module)`.
pub fn line(tag: &str, colour: &str, module: &str, message: &str, ansi: bool) -> String {
    line_with_time(tag, colour, module, message, ansi, None)
}

/// Like [`line`], with an optional timestamp column in front.
///
/// The timestamp is dimmed so it recedes behind the level tag, and the
/// continuation indent grows by its width so multi-line messages still align.
pub fn line_with_time(
    tag: &str,
    colour: &str,
    module: &str,
    message: &str,
    ansi: bool,
    timestamp: Option<&str>,
) -> String {
    let padded = format!("{tag:>7}");
    let time_width = timestamp.map(|t| t.len() + 1).unwrap_or(0);
    let indent = time_width + 10 + module.len();

    let mut out = String::with_capacity(message.len() + 32 + time_width);
    if let Some(t) = timestamp {
        if ansi {
            out.push_str(C_DIM);
            out.push_str(t);
            out.push_str(RESET);
        } else {
            out.push_str(t);
        }
        out.push(' ');
    }
    if ansi {
        out.push_str(colour);
        out.push_str(&padded);
        out.push_str(RESET);
    } else {
        out.push_str(&padded);
    }
    out.push(' ');
    if ansi {
        out.push_str(C_MODULE);
        out.push_str(module);
        out.push('>');
        out.push_str(RESET);
    } else {
        out.push_str(module);
        out.push('>');
    }
    out.push(' ');

    let mut lines = message.split('\n');
    if let Some(first) = lines.next() {
        push_coloured(&mut out, first, colour, ansi);
    }
    for rest in lines {
        out.push('\n');
        for _ in 0..indent {
            out.push(' ');
        }
        push_coloured(&mut out, rest, colour, ansi);
    }
    out.push('\n');
    out
}

fn push_coloured(out: &mut String, text: &str, colour: &str, ansi: bool) {
    if text.is_empty() {
        return;
    }
    if ansi {
        out.push_str(colour);
        out.push_str(text);
        out.push_str(RESET);
    } else {
        out.push_str(text);
    }
}

/// Print one `[FATAL]` from `main` / the panic hook (tracing has no FATAL level).
pub fn print_fatal(module: &str, message: &str) {
    let s = line("[FATAL]", C_FATAL, module, message, ansi_enabled(false));
    eprint!("{s}");
}

/// Assemble an event's fields into `message` text.
///
/// `message` is output as-is and the other fields are appended as `key=value`, keeping the log greppable.
///
/// The `log` bridge (libraries such as wgpu that use `log` instead of `tracing`) carries
/// `log.target` / `log.module_path` / `log.file` / `log.line`:
/// the real target is used as `module>` and the remaining three are pure noise to humans, so they are dropped.
#[derive(Default)]
struct Message {
    text: String,
    /// The real target of a `log`-bridge event (the `log.target` field).
    log_target: Option<String>,
}

impl Message {
    fn push(&mut self, name: &str, value: &str) {
        if name == "log.target" {
            // Through `record_debug` a `&str` carries quotes; strip them.
            self.log_target = Some(value.trim_matches('"').to_string());
            return;
        }
        if name.starts_with("log.") {
            return; // `log.module_path` / `log.file` / `log.line`
        }
        if !self.text.is_empty() {
            self.text.push(' ');
        }
        if name == "message" {
            self.text.push_str(value);
        } else {
            self.text.push_str(name);
            self.text.push('=');
            self.text.push_str(value);
        }
    }
}

impl tracing::field::Visit for Message {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.push(field.name(), value);
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
        // The Debug impl of `message` forwards to Display, so `format_args!` carries no quotes.
        self.push(field.name(), &format!("{value:?}"));
    }
}

/// How much of a timestamp to print before the level tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Timestamp {
    /// No timestamp (the ROADMAP Appendix A default layout).
    #[default]
    Off,
    /// Wall-clock time, HH:MM:SS.mmm.
    Time,
    /// Date and time, YYYY-MM-DD HH:MM:SS.mmm.
    DateTime,
    /// Unix epoch seconds with milliseconds.
    Unix,
}

impl Timestamp {
    /// Parses the --log-time value.
    ///
    /// Accepted: off, time, date (aliases datetime/full), unix. An unrecognised
    /// value is reported by the caller rather than silently ignored.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "false" | "0" => Some(Timestamp::Off),
            "time" | "clock" | "short" => Some(Timestamp::Time),
            "date" | "datetime" | "full" | "long" => Some(Timestamp::DateTime),
            "unix" | "epoch" | "raw" => Some(Timestamp::Unix),
            _ => None,
        }
    }

    /// Renders the timestamp for one event.
    ///
    /// Uses std::time plus a hand-rolled civil-date conversion, so no calendar
    /// crate is needed (AGENTS.md 15.1 forbids chrono/time).
    pub fn render(self) -> Option<String> {
        if self == Timestamp::Off {
            return None;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        let secs = now.as_secs();
        let millis = now.subsec_millis();

        Some(match self {
            Timestamp::Off => return None,
            Timestamp::Unix => format!("{secs}.{millis:03}"),
            Timestamp::Time => {
                let (h, m, s) = hms(secs);
                format!("{h:02}:{m:02}:{s:02}.{millis:03}")
            }
            Timestamp::DateTime => {
                let (y, mo, d) = civil_from_days((secs / 86_400) as i64);
                let (h, m, s) = hms(secs);
                format!("{y:04}-{mo:02}-{d:02} {h:02}:{m:02}:{s:02}.{millis:03}")
            }
        })
    }
}

/// Seconds-of-day -> (hour, minute, second), UTC.
fn hms(secs: u64) -> (u64, u64, u64) {
    let rem = secs % 86_400;
    (rem / 3_600, (rem % 3_600) / 60, rem % 60)
}

/// Days since the Unix epoch -> (year, month, day), UTC.
///
/// Howard Hinnant's civil-from-days algorithm: exact for the range we care
/// about and free of any calendar crate.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// The Appendix A formatter.
pub struct AppendixA {
    ansi: bool,
    timestamp: Timestamp,
}

impl AppendixA {
    /// With ansi false the same layout is output without escape sequences.
    pub fn new(ansi: bool) -> Self {
        AppendixA {
            ansi,
            timestamp: Timestamp::Off,
        }
    }

    /// Adds a timestamp column before the level tag.
    pub fn with_timestamp(mut self, timestamp: Timestamp) -> Self {
        self.timestamp = timestamp;
        self
    }
}

impl<S, N> FormatEvent<S, N> for AppendixA
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> tracing_subscriber::fmt::FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        _ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let meta = event.metadata();
        let (tag, colour) = level_style(*meta.level());

        let mut msg = Message::default();
        event.record(&mut msg);

        // The metadata target of a `log`-bridge event is fixed to `log` and the real location is in
        // `log.target`; only by swapping it back can `wgpu_hal::vulkan::instance>` be seen.
        let target = if meta.target() == "log" {
            msg.log_target.as_deref().unwrap_or(meta.target())
        } else {
            meta.target()
        };

        let timestamp = self.timestamp.render();
        writer.write_str(&line_with_time(
            tag,
            colour,
            target,
            &msg.text,
            self.ansi,
            timestamp.as_deref(),
        ))
    }
}

/// Default `EnvFilter` directive for a Releste binary.
///
/// INFO for this project, WARN for everything else, so the Vulkan loader does
/// not bury the log (ROADMAP Appendix A). `EnvFilter` matches targets with
/// `starts_with`, so a bare prefix is enough and no `*` is needed.
pub const DEFAULT_FILTER: &str = "warn,releste=info,releste_=info,plugins=info";

/// Installs the shared subscriber, honouring `RUST_LOG`.
///
/// Returns the filter directive actually applied. A malformed `RUST_LOG` falls
/// back to [`DEFAULT_FILTER`] and reports the problem rather than going quiet.
pub fn init(no_color: bool) -> String {
    init_with(no_color, std::env::var("RUST_LOG").ok().as_deref())
}

/// Installs the shared subscriber with a timestamp column.
///
/// `--log-time` selects the format; an unrecognised value is reported and the
/// default (`Off`) is used, so a typo cannot silently change the layout.
pub fn init_with_timestamp(no_color: bool, timestamp: Timestamp) -> String {
    init_full(
        no_color,
        std::env::var("RUST_LOG").ok().as_deref(),
        timestamp,
    )
}

/// Installs the shared subscriber with an explicit filter directive.
pub fn init_with(no_color: bool, directive: Option<&str>) -> String {
    init_full(no_color, directive, Timestamp::Off)
}

/// Default `EnvFilter` directive for the log FILE.
///
/// Vanilla keeps a per-tag minimum level table and returns `LogLevel.Info` for every tag that was never
/// given an explicit minimum (`references/Celeste.dll.cs.d/Celeste/Mod/Logger.cs:223-241`), so `log.txt`
/// carries the engine's own Info lines even when the console is quieter. Foreign crates such as the
/// Vulkan loader have no vanilla counterpart; they stay at WARN, the same split as [`DEFAULT_FILTER`].
pub const FILE_FILTER: &str = DEFAULT_FILTER;

/// Name of the live session log (vanilla: `log.txt`).
pub const LOG_FILENAME: &str = "log.txt";

/// Name of the directory previous sessions are moved into (vanilla: `LogHistory`).
pub const LOG_HISTORY_DIR: &str = "LogHistory";

/// Environment override for the log file name, the counterpart of vanilla's `EVEREST_LOG_FILENAME`
/// (`references/Celeste.dll.cs.d/Celeste/Celeste.cs:312`).
pub const LOG_FILENAME_ENV: &str = "RELESTE_LOG_FILENAME";

/// The vanilla session log: `log.txt` beside the executable, rotated into `LogHistory/` on startup.
///
/// Vanilla opens `log.txt` in the working directory and, unless the name was overridden, first moves a
/// previous NON-EMPTY file to `LogHistory/log_<yyyyMMdd_HHmmss>[_n].txt` (an empty one is deleted)
/// (`references/Celeste.dll.cs.d/Celeste/Celeste.cs:312-330`,
/// `references/Celeste.dll.cs.d/Celeste/Mod/Helpers/LogRotationHelper.cs:29-41`).
///
/// Rotation is skipped for an overridden name, exactly like vanilla, because moving a file the user named
/// would surprise them.
#[derive(Debug, Clone)]
pub struct LogFile {
    path: PathBuf,
    history: PathBuf,
    directive: String,
    rotate: bool,
}

impl LogFile {
    /// The default file under `dir`: `<dir>/log.txt`, history in `<dir>/LogHistory`.
    pub fn beside(dir: impl AsRef<Path>) -> Self {
        let dir = dir.as_ref();
        LogFile {
            path: dir.join(LOG_FILENAME),
            history: dir.join(LOG_HISTORY_DIR),
            directive: FILE_FILTER.to_string(),
            rotate: true,
        }
    }

    /// Resolve the file the way vanilla does: `RELESTE_LOG_FILENAME` if set (relative names land beside
    /// the executable, and a missing `.txt` is appended), otherwise `log.txt` beside `dir`.
    pub fn resolve(dir: impl AsRef<Path>) -> Self {
        let dir = dir.as_ref();
        let Some(name) = std::env::var_os(LOG_FILENAME_ENV) else {
            return Self::beside(dir);
        };
        let raw = PathBuf::from(name);
        let raw = if raw.is_absolute() {
            raw
        } else {
            dir.join(raw)
        };
        // Vanilla appends the extension and refuses an invalid name; here a missing extension is added and
        // an unusable path is reported by `open`, so the failure still names the file.
        let path = if raw.extension().is_none() {
            let mut with_ext = raw.clone().into_os_string();
            with_ext.push(".txt");
            PathBuf::from(with_ext)
        } else {
            raw
        };
        LogFile {
            history: dir.join(LOG_HISTORY_DIR),
            path,
            directive: FILE_FILTER.to_string(),
            rotate: false,
        }
    }

    /// Overrides the level written to the file (defaults to [`FILE_FILTER`]).
    pub fn with_directive(mut self, directive: impl Into<String>) -> Self {
        self.directive = directive.into();
        self
    }

    /// Where this log is written.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Where previous sessions are archived.
    pub fn history(&self) -> &Path {
        &self.history
    }

    /// Vanilla rotation: archive a non-empty previous log, drop an empty one.
    ///
    /// Returns the archive path when a file was moved. A missing file is not an error (first run).
    pub fn rotate(&self) -> std::io::Result<Option<PathBuf>> {
        if !self.rotate {
            return Ok(None);
        }
        match std::fs::metadata(&self.path) {
            Ok(meta) if meta.len() > 0 => {
                std::fs::create_dir_all(&self.history)?;
                let when = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                let dest = rotated_name(&self.history, when);
                std::fs::rename(&self.path, &dest)?;
                Ok(Some(dest))
            }
            // Vanilla deletes an empty log instead of archiving it.
            Ok(_) => {
                std::fs::remove_file(&self.path)?;
                Ok(None)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// `log_<yyyyMMdd_HHmmss>[_n].txt` for a file last written at `when`.
///
/// Vanilla retries the same second with a `_1`, `_2`, ... suffix
/// (`references/Celeste.dll.cs.d/Celeste/Mod/Helpers/LogRotationHelper.cs:29-41`).
fn rotated_name(history: &Path, when: std::time::SystemTime) -> PathBuf {
    let secs = when
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (year, month, day) = civil_from_days((secs / 86_400) as i64);
    let (hour, minute, second) = hms(secs);
    let stem = format!("log_{year:04}{month:02}{day:02}_{hour:02}{minute:02}{second:02}");

    let mut candidate = history.join(format!("{stem}.txt"));
    let mut index = 1u32;
    while candidate.exists() {
        candidate = history.join(format!("{stem}_{index}.txt"));
        index += 1;
    }
    candidate
}

/// Builds an `EnvFilter`, reporting a malformed directive instead of going quiet.
fn env_filter(directive: &str) -> tracing_subscriber::EnvFilter {
    tracing_subscriber::EnvFilter::try_new(directive).unwrap_or_else(|e| {
        eprintln!("warning: bad log filter ({e}); falling back to the default");
        tracing_subscriber::EnvFilter::new(DEFAULT_FILTER)
    })
}

/// Opens the log file for appending, archiving the previous session first.
///
/// A file that cannot be opened is reported on stderr and the run continues with console logging only:
/// losing the log is not a reason to refuse to start.
fn open_log_file(file: &LogFile) -> Option<std::fs::File> {
    if let Some(parent) = file.path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            eprintln!(
                "warning: cannot create the log directory {}: {e}",
                parent.display()
            );
            return None;
        }
    }
    if let Err(e) = file.rotate() {
        eprintln!(
            "warning: cannot rotate the log file {}: {e}",
            file.path.display()
        );
    }
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file.path)
    {
        Ok(f) => Some(f),
        Err(e) => {
            eprintln!(
                "warning: cannot open the log file {}: {e}",
                file.path.display()
            );
            None
        }
    }
}

/// Installs the shared subscriber with an explicit filter and timestamp format.
pub fn init_full(no_color: bool, directive: Option<&str>, timestamp: Timestamp) -> String {
    init_full_with_file(no_color, directive, timestamp, None)
}

/// Installs the shared subscriber plus the vanilla session log.
///
/// The two sinks have independent filters: the console gets `directive` (in a release build the game
/// passes the WARN tier) while the file gets [`FileFilter`] (vanilla's Info default). The timestamp column
/// is shared so a line can be matched across the two.
pub fn init_full_with_file(
    no_color: bool,
    directive: Option<&str>,
    timestamp: Timestamp,
    file: Option<&LogFile>,
) -> String {
    let requested = directive.unwrap_or(DEFAULT_FILTER).to_string();
    let ansi = ansi_enabled(no_color);

    let console = tracing_subscriber::fmt::layer()
        .event_format(AppendixA::new(ansi).with_timestamp(timestamp))
        .with_filter(env_filter(&requested));
    let registry = tracing_subscriber::registry().with(console);

    match file {
        Some(file) => {
            // `requested` keeps the caller's spelling; the file layer has its own level table.
            let Some(handle) = open_log_file(file) else {
                registry.init();
                return requested;
            };
            let file_layer = tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(Mutex::new(handle))
                .event_format(AppendixA::new(false).with_timestamp(timestamp))
                .with_filter(env_filter(&file.directive));
            registry.with(file_layer).init();
        }
        None => registry.init(),
    }

    requested
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_shifts_the_tag_and_continuation_together() {
        let s = line_with_time("[WARN]", "", "system", "a\nb", false, Some("12:00:00.000"));
        // "12:00:00.000 " is 13 columns, so the tag now starts at 13 and
        // the message at 13 + 10 + len(module).
        assert!(s.starts_with("12:00:00.000  [WARN] system> a\n"), "{s:?}");
        let second = s.lines().nth(1).unwrap();
        let expected_indent = 13 + 10 + "system".len();
        assert_eq!(
            second.len() - "b".len(),
            expected_indent,
            "continuation must follow the shifted message column"
        );
    }

    #[test]
    fn no_timestamp_keeps_the_appendix_a_layout() {
        let plain = line("[INFO]", "", "m", "x", false);
        let explicit = line_with_time("[INFO]", "", "m", "x", false, None);
        assert_eq!(plain, explicit);
        assert_eq!(plain, " [INFO] m> x\n");
    }

    #[test]
    fn timestamp_parsing_accepts_the_documented_aliases() {
        assert_eq!(Timestamp::parse("off"), Some(Timestamp::Off));
        assert_eq!(Timestamp::parse("TIME"), Some(Timestamp::Time));
        assert_eq!(Timestamp::parse("date"), Some(Timestamp::DateTime));
        assert_eq!(Timestamp::parse("datetime"), Some(Timestamp::DateTime));
        assert_eq!(Timestamp::parse("unix"), Some(Timestamp::Unix));
        assert_eq!(Timestamp::parse("nonsense"), None);
    }

    #[test]
    fn timestamp_off_renders_nothing() {
        assert_eq!(Timestamp::Off.render(), None);
    }

    #[test]
    fn rendered_timestamps_have_the_expected_shape() {
        let t = Timestamp::Time.render().expect("time is enabled");
        // HH:MM:SS.mmm
        assert_eq!(t.len(), 12, "{t}");
        assert_eq!(t.as_bytes()[2], b':');
        assert_eq!(t.as_bytes()[5], b':');
        assert_eq!(t.as_bytes()[8], b'.');

        let d = Timestamp::DateTime.render().expect("date is enabled");
        // YYYY-MM-DD HH:MM:SS.mmm
        assert_eq!(d.len(), 23, "{d}");
        assert_eq!(d.as_bytes()[4], b'-');
        assert_eq!(d.as_bytes()[10], b' ');

        let u = Timestamp::Unix.render().expect("unix is enabled");
        assert!(u.contains('.'), "{u}");
    }

    #[test]
    fn civil_date_conversion_matches_known_dates() {
        // 1970-01-01 is day 0.
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        // 2000-03-01 is day 11017 (a leap-year boundary).
        assert_eq!(civil_from_days(11_017), (2000, 3, 1));
        // 2026-09-08 is day 20704; 2026-11-07 is day 20764.
        assert_eq!(civil_from_days(20_704), (2026, 9, 8));
        assert_eq!(civil_from_days(20_764), (2026, 11, 7));
    }

    #[test]
    fn rotated_name_uses_the_vanilla_pattern_and_escapes_collisions() {
        let dir = temp_dir("rotated-name");
        std::fs::create_dir_all(&dir).expect("create the temp dir");
        // 2026-12-06 17:00:00 UTC.
        let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_796_576_400);

        let first = rotated_name(&dir, when);
        assert_eq!(
            first.file_name().and_then(|n| n.to_str()),
            Some("log_20261206_170000.txt"),
            "vanilla names archives log_<yyyyMMdd_HHmmss>.txt"
        );

        // A second archive in the same second must not overwrite the first.
        std::fs::write(&first, b"x").expect("write the archive");
        let second = rotated_name(&dir, when);
        assert_eq!(
            second.file_name().and_then(|n| n.to_str()),
            Some("log_20261206_170000_1.txt")
        );

        std::fs::remove_dir_all(&dir).expect("clean up the temp dir");
    }

    #[test]
    fn rotation_archives_a_non_empty_log_and_drops_an_empty_one() {
        let dir = temp_dir("rotation");
        std::fs::create_dir_all(&dir).expect("create the temp dir");
        let log = LogFile::beside(&dir);

        // First run: nothing to rotate.
        assert_eq!(log.rotate().expect("no previous file"), None);

        std::fs::write(log.path(), b"old session").expect("write a previous log");
        let archived = log.rotate().expect("archive the previous log");
        assert!(archived.is_some(), "a non-empty log is archived");
        assert!(!log.path().exists(), "the live log starts empty");
        assert_eq!(
            std::fs::read_to_string(archived.as_ref().unwrap()).expect("read the archive"),
            "old session"
        );

        // Vanilla deletes an empty log rather than archiving it.
        std::fs::write(log.path(), b"").expect("write an empty log");
        assert_eq!(log.rotate().expect("drop the empty log"), None);
        assert!(!log.path().exists());

        std::fs::remove_dir_all(&dir).expect("clean up the temp dir");
    }

    #[test]
    fn an_overridden_file_name_is_never_rotated() {
        let dir = temp_dir("no-rotate");
        std::fs::create_dir_all(&dir).expect("create the temp dir");
        let log = LogFile::beside(&dir).with_directive(FILE_FILTER);
        let mut custom = log.clone();
        // Same struct, but the rotation switch off is what `resolve` does for an override.
        custom.rotate = false;
        std::fs::write(custom.path(), b"keep me").expect("write the file");
        assert_eq!(custom.rotate().expect("skipped"), None);
        assert!(custom.path().exists(), "an overridden name is left alone");
        std::fs::remove_dir_all(&dir).expect("clean up the temp dir");
    }

    #[test]
    fn file_filter_keeps_the_engine_at_info() {
        // Vanilla's Logger defaults every unknown tag to Info, so the file must carry INFO lines even
        // when the release console is limited to WARN.
        assert!(FILE_FILTER.contains("releste=info"), "{FILE_FILTER}");
        assert!(FILE_FILTER.starts_with("warn"), "{FILE_FILTER}");
    }

    /// A unique temporary directory (no `tempfile` crate: AGENTS.md 15.1).
    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let unique = format!(
            "releste-log-{tag}-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        );
        std::env::temp_dir().join(unique)
    }

    #[test]
    fn hms_splits_the_day_correctly() {
        assert_eq!(hms(0), (0, 0, 0));
        assert_eq!(hms(3_661), (1, 1, 1));
        assert_eq!(hms(86_399), (23, 59, 59));
        // A full day wraps to midnight.
        assert_eq!(hms(86_400), (0, 0, 0));
    }

    #[test]
    fn scope_indicator_is_dimmed_not_bright_white() {
        // The scope must recede behind the message, matching the pre-unification
        // editor output (tracing_subscriber's Style::dimmed()).
        assert_eq!(C_MODULE, "\x1b[2m");
    }

    #[test]
    fn bracket_lands_on_column_six() {
        for tag in [
            "[TRACE]", "[DEBUG]", "[INFO]", "[WARN]", "[ERROR]", "[FATAL]",
        ] {
            let s = line(tag, "", "m", "x", false);
            let idx = s.find(']').expect("tag has a closing bracket");
            assert_eq!(idx, 6, "tag {tag} put `]` at {idx}");
        }
    }

    #[test]
    fn message_starts_at_ten_plus_module_len() {
        // `[WARN]` is 6 columns, so right-aligning it into the 7-column field -> pad 1 space in front (Appendix A).
        let s = line("[WARN]", "", "system", "message", false);
        assert_eq!(s, " [WARN] system> message\n");
        assert_eq!(s.find("message").unwrap(), 10 + "system".len());
    }

    #[test]
    fn continuation_indents_to_message_column() {
        let s = line("[WARN]", "", "system", "first line\nsecond line", false);
        let expected = " [WARN] system> first line\n                second line\n";
        assert_eq!(s, expected);
        assert_eq!(s.lines().nth(1).unwrap().len(), 16 + "second line".len());
    }

    #[test]
    fn padding_survives_without_ansi() {
        let s = line("[INFO]", "", "m", "x", false);
        assert_eq!(s, " [INFO] m> x\n");
    }

    #[test]
    fn ansi_wraps_tag_module_and_message() {
        let s = line("[WARN]", C_WARN, "system", "boom", true);
        assert!(s.contains(&format!("{C_WARN} [WARN]{RESET}")), "{s:?}");
        assert!(s.contains(&format!("{C_MODULE}system>{RESET}")), "{s:?}");
        assert!(s.contains(&format!("{C_WARN}boom{RESET}")), "{s:?}");
    }
}
