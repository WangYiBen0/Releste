//! Interactive debug console: line editing, completion, history and a command
//! registry that both the in-game overlay and the headless shell share.
//!
//! This is a developer tool, not a gameplay scripting layer (AGENTS.md 4.2/4.5): a
//! command may inspect the session or toggle engine settings, but it must never reach
//! into the simulation directly.
//!
//! # Editing model
//!
//! The line is edited as a `String` with a **char** cursor, so multi-byte input cannot
//! split a grapheme by accident. Everything a fish-shell user expects from a one-line
//! prompt is here:
//!
//! - cursor movement (left/right, Alt+B / Alt+F by word, Home/End, Ctrl+A / Ctrl+E)
//! - deletion (Backspace, Delete, Ctrl+W word, Ctrl+U to line start, Ctrl+K to end)
//! - insertion at the cursor (ties, paste)
//! - history (Up/Down, Ctrl+P / Ctrl+N) with the unfinished draft preserved and
//!   prefix-filtered recall ("fish style": typing `ov` then Up walks only the
//!   commands that start with `ov`)
//! - reverse incremental search (Ctrl+R), fish's most-used history feature
//! - Tab completion over the command registry and, per command, its argument hints
//!
//! # Why it is not in `ui`
//!
//! The headless shell (`releste --headless --commands`) has no window and no sprite
//! batch, so the console must not depend on rendering. It lives here, and
//! [`crate::overlay`] only draws [`Console::render_lines`].

use std::collections::VecDeque;

/// History depth. Deep enough for a debugging session, bounded so it cannot grow without
/// limit in a long headless run.
const MAX_HISTORY: usize = 500;

/// Largest `step` argument accepted, in ticks.
///
/// Roughly three minutes of simulation at 60Hz: long enough to be useful for inspection,
/// short enough that a typo cannot freeze the process for hours.
const MAX_STEP_TICKS: u32 = 10_000;

/// One entry of the command registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command {
    /// The word the user types.
    pub name: &'static str,
    /// One-line description shown by `help` and by Tab completion.
    pub summary: &'static str,
    /// Argument hint, e.g. `[on|off|toggle]`. Empty when the command takes none.
    pub usage: &'static str,
}

/// The command registry. Deliberately a plain array: adding a command is one line, and
/// `help` cannot drift from the parser because both read this.
pub const COMMANDS: &[Command] = &[
    Command {
        name: "help",
        summary: "list commands, or explain one",
        usage: "[command]",
    },
    Command {
        name: "clear",
        summary: "clear the scrollback",
        usage: "",
    },
    Command {
        name: "close",
        summary: "close the console (game console only)",
        usage: "",
    },
    Command {
        name: "overlay",
        summary: "toggle the debug overlay (hitbox + readout)",
        usage: "[on|off|toggle]",
    },
    Command {
        name: "fps",
        summary: "toggle the frame-time readout",
        usage: "[on|off|toggle]",
    },
    Command {
        name: "pause",
        summary: "pause or resume the simulation",
        usage: "[on|off|toggle]",
    },
    Command {
        name: "step",
        summary: "advance N ticks while paused",
        usage: "[N]",
    },
    Command {
        name: "quit",
        summary: "shut the process down",
        usage: "",
    },
];

/// Look a command up by exact name.
pub fn command(name: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| c.name == name)
}

/// Registry entries whose name starts with `prefix` (Tab completion, `help` search).
pub fn completions(prefix: &str) -> Vec<&'static Command> {
    COMMANDS
        .iter()
        .filter(|c| c.name.starts_with(prefix))
        .collect()
}

/// What a submitted line asks the caller to do.
///
/// The console does not touch engine state itself: it parses, and the host applies the
/// [`Action`]s. That is what lets the same parser drive the in-game overlay and the
/// headless shell.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Action {
    /// Toggle/assign the debug overlay.
    pub overlay: Option<bool>,
    /// Toggle/assign the frame-time readout.
    pub fps: Option<bool>,
    /// Toggle/assign the paused state.
    pub pause: Option<bool>,
    /// Advance this many ticks without leaving the paused state.
    pub step: Option<u32>,
    /// Close the console.
    pub close: bool,
    /// Request process shutdown.
    pub quit: bool,
    /// Clear the scrollback.
    pub clear: bool,
}

/// The outcome of one submitted line: what to print and what to do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// The command word that ran (`"empty"` for a blank line, `"unknown"` for a miss).
    pub command: String,
    /// Text to append to the scrollback.
    pub output: String,
    /// Side effects the host must apply.
    pub action: Action,
    /// Whether the line parsed successfully.
    pub ok: bool,
}

/// Line-editing state plus scrollback.
///
/// Rendering-agnostic and winit-agnostic: [`Console::render_lines`] returns the visible
/// rows, and the overlay turns those into sprites.
#[derive(Debug, Clone, Default)]
pub struct Console {
    open: bool,
    input: String,
    /// Insertion point, in **chars**.
    cursor: usize,
    echo: VecDeque<String>,
    submitted: Vec<String>,
    history_pos: Option<usize>,
    draft: String,
    /// Prefix used by fish-style filtered recall, captured when history navigation starts.
    recall_prefix: Option<String>,
    /// Reverse incremental search (`Ctrl+R`): the query being typed, if searching.
    search: Option<String>,
    /// Rows the scrollback keeps before dropping the oldest.
    scrollback: usize,
}

impl Console {
    /// A console with the default scrollback depth.
    pub fn new() -> Self {
        Console {
            scrollback: 200,
            ..Default::default()
        }
    }

    /// Open or close, clearing the unfinished line on close.
    pub fn toggle(&mut self) {
        self.open = !self.open;
        self.history_pos = None;
        self.search = None;
        if !self.open {
            self.input.clear();
            self.cursor = 0;
        }
    }

    /// Force the open state (`--console`).
    pub fn set_open(&mut self, open: bool) {
        if self.open != open {
            self.toggle();
        }
    }

    /// Whether the console owns the keyboard.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Whether `Ctrl+R` is active.
    pub fn is_searching(&self) -> bool {
        self.search.is_some()
    }

    /// The current line, for tests and for the headless shell's prompt echo.
    pub fn input(&self) -> &str {
        &self.input
    }

    /// The insertion point, in chars.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Scrollback + the line being edited, newest last.
    pub fn render_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self.echo.iter().cloned().collect();
        let mut prompt = match self.search_query() {
            Some(query) => format!("(reverse-search: {query}) "),
            None => String::from("> "),
        };
        prompt.push_str(&self.input);
        lines.push(prompt);
        lines
    }

    /// Append a printable run at the cursor.
    ///
    /// Control characters are dropped; the pico-8 glyph sheet has no mapping for them.
    pub fn insert(&mut self, text: &str) {
        self.search = None;
        let mut chars: Vec<char> = self.input.chars().collect();
        let mut cursor = self.cursor.min(chars.len());
        for ch in text.chars() {
            if ch.is_control() {
                continue;
            }
            chars.insert(cursor, ch);
            cursor += 1;
        }
        self.input = chars.into_iter().collect();
        self.cursor = cursor;
        self.history_pos = None;
    }

    /// Remove the char before the cursor.
    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let mut chars: Vec<char> = self.input.chars().collect();
        let at = self.cursor - 1;
        if at < chars.len() {
            chars.remove(at);
            self.cursor = at;
            self.input = chars.into_iter().collect();
        }
    }

    /// Remove the char under the cursor.
    pub fn delete(&mut self) {
        let mut chars: Vec<char> = self.input.chars().collect();
        if self.cursor < chars.len() {
            chars.remove(self.cursor);
            self.input = chars.into_iter().collect();
        }
    }

    /// Delete from the cursor back to the start of the current word (`Ctrl+W`).
    pub fn delete_word_back(&mut self) {
        let mut chars: Vec<char> = self.input.chars().collect();
        let mut start = self.cursor;
        while start > 0 && chars[start - 1].is_whitespace() {
            start -= 1;
        }
        while start > 0 && !chars[start - 1].is_whitespace() {
            start -= 1;
        }
        chars.drain(start..self.cursor);
        self.cursor = start;
        self.input = chars.into_iter().collect();
    }

    /// Delete from the cursor to the end (`Ctrl+K`).
    pub fn kill_to_end(&mut self) {
        let mut chars: Vec<char> = self.input.chars().collect();
        chars.truncate(self.cursor);
        self.input = chars.into_iter().collect();
    }

    /// Delete from the start to the cursor (`Ctrl+U`).
    pub fn kill_to_start(&mut self) {
        let chars: Vec<char> = self.input.chars().collect();
        let rest: String = chars[self.cursor.min(chars.len())..].iter().collect();
        self.input = rest;
        self.cursor = 0;
    }

    /// Move the cursor one char left.
    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    /// Move the cursor one char right.
    pub fn right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.input.chars().count());
    }

    /// Move the cursor to the start of the line (`Home` / `Ctrl+A`).
    pub fn home(&mut self) {
        self.cursor = 0;
    }

    /// Move the cursor to the end of the line (`End` / `Ctrl+E`).
    pub fn end(&mut self) {
        self.cursor = self.input.chars().count();
    }

    /// Move left by one word (`Alt+B`): to the start of the word before the cursor.
    pub fn word_left(&mut self) {
        let chars: Vec<char> = self.input.chars().collect();
        let mut at = self.cursor;
        while at > 0 && chars[at - 1].is_whitespace() {
            at -= 1;
        }
        while at > 0 && !chars[at - 1].is_whitespace() {
            at -= 1;
        }
        self.cursor = at;
    }

    /// Move right by one word (`Alt+F`).
    pub fn word_right(&mut self) {
        let chars: Vec<char> = self.input.chars().collect();
        let mut at = self.cursor;
        while at < chars.len() && !chars[at].is_whitespace() {
            at += 1;
        }
        while at < chars.len() && chars[at].is_whitespace() {
            at += 1;
        }
        self.cursor = at;
    }

    /// Recall an older matching command (Up / `Ctrl+P`).
    ///
    /// Fish-style: the first press captures the current line as a **prefix**, and only
    /// commands starting with it are offered. Pressing Up on an empty line walks the
    /// whole history.
    pub fn previous(&mut self) {
        let prefix = match self.recall_prefix.clone() {
            Some(prefix) => prefix,
            None => {
                // Only a **non-empty** line acts as a filter. Up on a blank line walks
                // the whole history, which is what a shell does.
                let prefix = self.input.clone();
                self.draft = std::mem::take(&mut self.input);
                self.cursor = 0;
                self.recall_prefix = Some(prefix.clone());
                prefix
            }
        };
        let matches: Vec<usize> = self
            .submitted
            .iter()
            .enumerate()
            .filter(|(_, line)| line.starts_with(&prefix))
            .map(|(i, _)| i)
            .collect();
        if matches.is_empty() {
            // Nothing starts with the filter: the line stays empty. Down from here
            // restores the draft (see `next`), so the key is never a dead end.
            self.history_pos = None;
            return;
        }
        let next = match self.history_pos {
            None => matches.len() - 1,
            Some(pos) => pos.saturating_sub(1),
        };
        self.history_pos = Some(next);
        self.input = self.submitted[matches[next]].clone();
        self.cursor = self.input.chars().count();
    }

    /// Walk forward through history (Down / `Ctrl+N`); restores the draft past the end.
    pub fn next(&mut self) {
        let Some(prefix) = self.recall_prefix.clone() else {
            return;
        };
        let matches: Vec<usize> = self
            .submitted
            .iter()
            .enumerate()
            .filter(|(_, line)| line.starts_with(&prefix))
            .map(|(i, _)| i)
            .collect();
        // Down with no current position -- either Up found nothing, or the walk already
        // ran past the oldest match -- restores the unfinished line.
        if matches.is_empty() || self.history_pos.is_none() {
            self.recall_prefix = None;
            self.input = std::mem::take(&mut self.draft);
            self.cursor = self.input.chars().count();
            self.history_pos = None;
            return;
        }
        let pos = self.history_pos.expect("checked above");
        if pos + 1 >= matches.len() {
            self.history_pos = None;
            self.recall_prefix = None;
            self.input = std::mem::take(&mut self.draft);
            self.cursor = self.input.chars().count();
        } else {
            self.history_pos = Some(pos + 1);
            self.input = self.submitted[matches[pos + 1]].clone();
            self.cursor = self.input.chars().count();
        }
    }

    /// Enter search mode without a query (`Ctrl+R`).
    pub fn start_search(&mut self) {
        self.draft = self.input.clone();
        self.search = Some(String::new());
    }

    /// The active reverse-search query, if searching.
    pub fn search_query(&self) -> Option<&str> {
        self.search.as_deref()
    }

    /// The search query being typed, for editing it character by character.
    pub fn search_mut(&mut self) -> Option<&mut String> {
        self.search.as_mut()
    }

    /// Re-run the current query after the caller edited it (Backspace in search).
    pub fn refresh_search(&mut self) {
        self.apply_search();
    }

    /// Start (`Ctrl+R`) or extend reverse incremental search.
    ///
    /// While searching, typed characters go to the query instead of the line, and the
    /// newest history entry containing the query is shown in the buffer.
    pub fn search_push(&mut self, ch: char) {
        let query = self.search.get_or_insert_with(String::new);
        query.push(ch);
        self.apply_search();
    }

    /// Apply the current query: put the newest matching command in the buffer.
    fn apply_search(&mut self) {
        let Some(query) = self.search.clone() else {
            return;
        };
        if query.is_empty() {
            return;
        }
        if let Some(found) = self
            .submitted
            .iter()
            .rev()
            .find(|line| line.contains(&query))
        {
            self.input = found.clone();
            self.cursor = self.input.chars().count();
        }
    }

    /// Leave search mode, keeping the line it found (`Enter` / `Esc`).
    pub fn search_accept(&mut self) {
        if let Some(mut query) = self.search.take() {
            query.clear();
        }
    }

    /// Abandon search (Esc) and restore the line as it was.
    pub fn search_cancel(&mut self) {
        if self.search.take().is_some() {
            self.input = std::mem::take(&mut self.draft);
            self.cursor = self.input.chars().count();
        }
    }

    /// Tab completion.
    ///
    /// Completes the command word against the registry, or, when the command word is
    /// already complete and followed by a space, returns the argument hint. Returns the
    /// text to append (never rewrites what the user typed).
    pub fn complete(&mut self) -> Option<String> {
        let (word, at_start) = self.current_word();
        if at_start {
            let options = completions(&word);
            let addition = match options.len() {
                0 => return None,
                1 => {
                    let name = options[0].name;
                    name[word.len()..].to_string()
                }
                _ => common_prefix(&options.iter().map(|c| c.name).collect::<Vec<_>>())?
                    .strip_prefix(&word.to_string())
                    .map(|s| s.to_string())?,
            };
            if addition.is_empty() {
                return None;
            }
            self.insert(&addition);
            return Some(addition);
        }
        // Completing an argument: echo the usage hint once, so Tab is not a no-op.
        let name = self.input.split_whitespace().next().unwrap_or_default();
        let hint = command(name).map(|c| c.usage).unwrap_or_default();
        if hint.is_empty() || self.input.trim_end().ends_with(hint) {
            return None;
        }
        let addition = format!(" {hint}");
        self.insert(&addition);
        Some(addition)
    }

    /// The word the cursor is in, and whether it is the command word.
    fn current_word(&self) -> (String, bool) {
        let before: String = self.input.chars().take(self.cursor).collect();
        let at_start = !before.contains(' ');
        let word = before
            .split_whitespace()
            .last()
            .unwrap_or_default()
            .to_string();
        (word, at_start)
    }

    /// Push a line into the scrollback (bounded).
    pub fn echo_line(&mut self, text: impl Into<String>) {
        let depth = self.scrollback.max(1);
        if self.echo.len() >= depth {
            self.echo.pop_front();
        }
        self.echo.push_back(text.into());
    }

    /// Clear the scrollback, keeping the line being edited.
    pub fn clear(&mut self) {
        self.echo.clear();
    }

    /// Parse and run the current line.
    ///
    /// The console itself performs no engine work: it returns the [`Action`]s the host
    /// must apply. That is what lets the same parser run behind a socket with no window.
    pub fn submit(&mut self) -> Outcome {
        let line = self.input.trim().to_string();
        self.input.clear();
        self.cursor = 0;
        self.history_pos = None;
        self.recall_prefix = None;
        self.search = None;

        if line.is_empty() {
            return Outcome {
                command: "empty".into(),
                output: String::new(),
                action: Action::default(),
                ok: true,
            };
        }

        self.submitted.push(line.clone());
        if self.submitted.len() > MAX_HISTORY {
            self.submitted.remove(0);
        }
        self.echo_line(format!("> {line}"));

        let mut words = line.split_whitespace();
        let name = words.next().unwrap_or_default().to_string();
        let args: Vec<&str> = words.collect();
        let Some(spec) = command(&name) else {
            let output = format!("unknown command: {name} (try `help`)");
            self.echo_line(output.clone());
            return Outcome {
                command: "unknown".into(),
                output,
                action: Action::default(),
                ok: false,
            };
        };

        let mut outcome = Outcome {
            command: spec.name.to_string(),
            output: String::new(),
            action: Action::default(),
            ok: true,
        };
        match spec.name {
            "help" => {
                outcome.output = match args.first() {
                    Some(topic) => match command(topic) {
                        Some(c) => format!("{}{} - {}", c.name, space(c.usage), c.summary),
                        None => format!("no such command: {topic}"),
                    },
                    None => COMMANDS
                        .iter()
                        .map(|c| format!("{}{} - {}", c.name, space(c.usage), c.summary))
                        .collect::<Vec<_>>()
                        .join("\n"),
                };
                if !args.is_empty() && command(args[0]).is_none() {
                    outcome.ok = false;
                }
            }
            "clear" => {
                self.clear();
                outcome.action.clear = true;
            }
            "close" => {
                outcome.action.close = true;
                self.open = false;
            }
            "quit" => {
                outcome.action.quit = true;
            }
            "overlay" => {
                outcome.action.overlay = parse_toggle(args.first().copied());
                outcome.ok = outcome.action.overlay.is_some();
                outcome.output =
                    describe_toggle("debug overlay", outcome.action.overlay, spec.usage);
            }
            "fps" => {
                outcome.action.fps = parse_toggle(args.first().copied());
                outcome.ok = outcome.action.fps.is_some();
                outcome.output = describe_toggle("fps readout", outcome.action.fps, spec.usage);
            }
            "pause" => {
                outcome.action.pause = parse_toggle(args.first().copied());
                outcome.ok = outcome.action.pause.is_some();
                outcome.output = describe_toggle("simulation", outcome.action.pause, spec.usage);
            }
            "step" => match args.first() {
                None => {
                    outcome.action.step = Some(1);
                    outcome.output = "stepping 1 tick".into();
                }
                Some(arg) => match arg.parse::<u32>() {
                    // A cap matters: the host runs the ticks in a tight loop, so an
                    // unbounded value would freeze the process for hours with no way to
                    // interrupt it (the command channel is drained outside that loop).
                    Ok(n) if n > 0 && n <= MAX_STEP_TICKS => {
                        outcome.action.step = Some(n);
                        outcome.output = format!("stepping {n} tick(s)");
                    }
                    Ok(n) if n > MAX_STEP_TICKS => {
                        outcome.ok = false;
                        outcome.output =
                            format!("step is capped at {MAX_STEP_TICKS} ticks (asked for {n})");
                    }
                    _ => {
                        outcome.ok = false;
                        outcome.output = format!("usage: step {}", spec.usage);
                    }
                },
            },
            other => {
                // Unreachable while `spec` came from the registry, but the registry is
                // data: say so instead of silently doing nothing.
                outcome.ok = false;
                outcome.output = format!("command `{other}` is registered but not implemented");
            }
        }
        if !outcome.output.is_empty() {
            self.echo_line(outcome.output.clone());
        }
        outcome
    }
}

fn space(usage: &str) -> String {
    if usage.is_empty() {
        String::new()
    } else {
        format!(" {usage}")
    }
}

fn describe_toggle(what: &str, value: Option<bool>, usage: &str) -> String {
    match value {
        Some(on) => format!("{what} {}", if on { "on" } else { "off" }),
        None => format!("usage: {usage}"),
    }
}

/// Parse an on/off argument. `None` (no argument) means **toggle**, which the host
/// resolves against the current value.
fn parse_toggle(arg: Option<&str>) -> Option<bool> {
    match arg {
        None | Some("toggle") => Some(true),
        Some("on" | "true" | "1" | "yes") => Some(true),
        Some("off" | "false" | "0" | "no") => Some(false),
        Some(_) => None,
    }
}

/// Longest common prefix of `options`; `None` when there is nothing shared.
fn common_prefix(options: &[&str]) -> Option<String> {
    let first = options.first()?;
    let mut end = first.len();
    for other in &options[1..] {
        end = end.min(
            first
                .chars()
                .zip(other.chars())
                .take_while(|(a, b)| a == b)
                .count(),
        );
    }
    if end == 0 {
        None
    } else {
        Some(first.chars().take(end).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> Console {
        let mut c = Console::new();
        c.insert(text);
        c
    }

    #[test]
    fn editing_happens_at_the_cursor() {
        let mut c = typed("helo");
        c.left();
        c.insert("l");
        assert_eq!(c.input(), "hello");
        assert_eq!(c.cursor(), 4);

        c.home();
        c.insert("> ");
        assert_eq!(c.input(), "> hello");
        c.end();
        c.backspace();
        assert_eq!(c.input(), "> hell");
    }

    #[test]
    fn delete_key_removes_under_the_cursor() {
        let mut c = typed("hello");
        c.home();
        c.delete();
        assert_eq!(c.input(), "ello");
        c.end();
        c.delete();
        assert_eq!(c.input(), "ello", "delete at the end is a no-op");
    }

    #[test]
    fn word_navigation_and_word_deletion() {
        let mut c = typed("overlay toggle on");
        c.word_left();
        assert_eq!(c.cursor(), 15, "Alt+B lands on the start of the last word");
        c.end();
        c.delete_word_back();
        assert_eq!(c.input(), "overlay toggle ");
        c.word_left();
        assert_eq!(c.cursor(), 8);
    }

    #[test]
    fn kill_to_start_and_end() {
        let mut c = typed("overlay on");
        c.cursor = 7;
        c.kill_to_end();
        assert_eq!(c.input(), "overlay");
        c.cursor = 3;
        c.kill_to_start();
        assert_eq!(c.input(), "rlay");
        assert_eq!(c.cursor(), 0);
    }

    #[test]
    fn history_recall_preserves_the_draft() {
        let mut c = Console::new();
        c.insert("help");
        c.submit();
        c.insert("overlay on");
        c.submit();
        c.insert("draft");
        c.previous();
        assert_eq!(c.input(), "", "an empty draft filters nothing");
        c.next();
        assert_eq!(
            c.input(),
            "draft",
            "walking past the end restores the draft"
        );
    }

    #[test]
    fn history_recall_is_filtered_by_the_prefix() {
        let mut c = Console::new();
        for line in ["help", "overlay on", "clear", "overlay off"] {
            c.insert(line);
            c.submit();
        }
        c.insert("ov");
        c.previous();
        assert_eq!(
            c.input(),
            "overlay off",
            "only prefixed entries are offered"
        );
        c.previous();
        assert_eq!(c.input(), "overlay on");
        c.previous();
        assert_eq!(c.input(), "overlay on", "the oldest match is the limit");
    }

    #[test]
    fn reverse_search_finds_the_newest_match() {
        let mut c = Console::new();
        for line in ["help", "overlay on", "clear"] {
            c.insert(line);
            c.submit();
        }
        c.search = Some(String::new());
        for ch in "ovl".chars() {
            c.search_push(ch);
        }
        assert_eq!(c.input(), "overlay on");
        assert!(c.is_searching());
        c.search_accept();
        assert!(!c.is_searching());
        assert_eq!(c.input(), "overlay on", "accepting keeps the found line");
    }

    #[test]
    fn tab_completes_a_unique_command() {
        let mut c = typed("over");
        assert_eq!(c.complete().as_deref(), Some("lay"));
        assert_eq!(c.input(), "overlay");
    }

    #[test]
    fn tab_completes_the_shared_prefix() {
        let mut c = typed("c");
        // `clear` and `close` share only `cl`.
        assert_eq!(c.complete().as_deref(), Some("l"));
        assert_eq!(c.input(), "cl");
    }

    #[test]
    fn tab_on_an_argument_echoes_the_usage_hint() {
        let mut c = typed("overlay ");
        assert_eq!(c.complete().as_deref(), Some(" [on|off|toggle]"));
        assert_eq!(c.input(), "overlay  [on|off|toggle]");
        assert_eq!(c.complete(), None, "the hint is not appended twice");
    }

    #[test]
    fn commands_are_parsed_into_actions_without_touching_engine_state() {
        let mut c = typed("overlay off");
        let outcome = c.submit();
        assert!(outcome.ok);
        assert_eq!(outcome.action.overlay, Some(false));
        assert_eq!(outcome.command, "overlay");

        let mut c = typed("pause");
        assert_eq!(c.submit().action.pause, Some(true));
        let mut c = typed("pause off");
        assert_eq!(c.submit().action.pause, Some(false));

        let mut c = typed("step 3");
        assert_eq!(c.submit().action.step, Some(3));
        let mut c = typed("step nope");
        assert!(!c.submit().ok);

        let mut c = typed("quit");
        assert!(c.submit().action.quit);
        let mut c = typed("close");
        assert!(c.submit().action.close);
        assert!(!c.is_open());
    }

    #[test]
    fn unknown_commands_fail_loudly() {
        let mut c = typed("nope");
        let outcome = c.submit();
        assert!(!outcome.ok);
        assert_eq!(outcome.command, "unknown");
        assert!(outcome.output.contains("unknown command"));
    }

    #[test]
    fn help_lists_every_registry_entry() {
        let mut c = typed("help");
        let outcome = c.submit();
        assert!(outcome.ok);
        for spec in COMMANDS {
            assert!(
                outcome.output.contains(spec.name),
                "help must mention {}",
                spec.name
            );
        }
        let mut c = typed("help overlay");
        let outcome = c.submit();
        assert!(outcome.ok);
        assert!(outcome.output.contains("[on|off|toggle]"));
    }

    #[test]
    fn scrollback_is_bounded() {
        let mut c = Console::new();
        c.scrollback = 3;
        for i in 0..10 {
            c.echo_line(format!("line {i}"));
        }
        assert_eq!(c.echo.len(), 3);
        assert_eq!(c.echo.back().unwrap(), "line 9");
    }
}
