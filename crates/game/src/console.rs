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
//! [`crate::overlay`] only draws [`Console::render_rows`].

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
    /// Whether the engine can actually run this command.
    ///
    /// `false` means the entry exists (the vanilla name and help text are kept, so
    /// `help` lists the whole original set) but the subsystem it needs is not in the
    /// engine -- save data, achievements, chapter switching, dialog export, the map
    /// editor. Running it says so instead of failing silently.
    pub supported: bool,
    pub usage: &'static str,
}

/// The command registry.
///
/// The vanilla names and help texts are copied from
/// `references/Celeste.exe.cs.d/Celeste/Commands.cs` (66 `[Command]` entries) and
/// `references/Celeste.exe.cs.d/Monocle/Commands.cs` (`help`, `window`). The engine keeps
/// its own commands alongside them with the same registry, so `help` lists one table.
///
/// A command the engine cannot honour is **registered anyway**, with the vanilla name and
/// help text, and says so when it runs. Dropping it would make the console look like the
/// original while quietly missing a third of it.
pub const COMMANDS: &[Command] = &[
    Command {
        name: "export_dialog",
        summary: "export dialog files to binary format",
        usage: "",
        supported: false,
    },
    Command {
        name: "give_golden",
        summary: "gives you a golden strawb",
        usage: "",
        supported: false,
    },
    Command {
        name: "unlock_doors",
        summary: "unlock all lockblocks",
        usage: "",
        supported: false,
    },
    Command {
        name: "ltng",
        summary: "disable lightning",
        usage: "",
        supported: false,
    },
    Command {
        name: "bounce",
        summary: "bounces the player!",
        usage: "",
        supported: true,
    },
    Command {
        name: "sound_instances",
        summary: "gets active sound count",
        usage: "",
        supported: true,
    },
    Command {
        name: "lighting",
        summary: "checks lightiing values",
        usage: "",
        supported: true,
    },
    Command {
        name: "detailed_levels",
        summary: "counts detailed levels",
        usage: "[area] [mode]",
        supported: false,
    },
    Command {
        name: "hearts",
        summary: "gives a certain number of hearts (default all)",
        usage: "[amount]",
        supported: false,
    },
    Command {
        name: "logsession",
        summary: "log session to output",
        usage: "",
        supported: false,
    },
    Command {
        name: "postcard",
        summary: "views a postcard",
        usage: "",
        supported: false,
    },
    Command {
        name: "postcard_cside",
        summary: "views a postcard",
        usage: "",
        supported: false,
    },
    Command {
        name: "postcard_variants",
        summary: "views a postcard",
        usage: "",
        supported: false,
    },
    Command {
        name: "check_all_languages",
        summary: "compares all langauges to english",
        usage: "",
        supported: true,
    },
    Command {
        name: "check_language",
        summary: "compares all langauges to english",
        usage: "[language]",
        supported: true,
    },
    Command {
        name: "characters",
        summary: "gets all the characters of each text file (writes to console)",
        usage: "",
        supported: true,
    },
    Command {
        name: "berries_order",
        summary: "checks strawbs order",
        usage: "",
        supported: false,
    },
    Command {
        name: "ow_reflection_fall",
        summary: "tests reflection overworld fall cutscene",
        usage: "",
        supported: false,
    },
    Command {
        name: "core",
        summary: "set the core mode of the level",
        usage: "[mode]",
        supported: false,
    },
    Command {
        name: "audio",
        summary: "checks audio state of session",
        usage: "",
        supported: true,
    },
    Command {
        name: "heartgem",
        summary: "give heart gem",
        usage: "",
        supported: false,
    },
    Command {
        name: "summitgem",
        summary: "gives summit gem",
        usage: "",
        supported: false,
    },
    Command {
        name: "screenpadding",
        summary: "sets level screenpadding",
        usage: "[padding]",
        supported: false,
    },
    Command {
        name: "textures",
        summary: "counts textures in memory",
        usage: "",
        supported: true,
    },
    Command {
        name: "givekey",
        summary: "creates a key on the player",
        usage: "",
        supported: false,
    },
    Command {
        name: "ref_fall",
        summary: "test the reflection fall sequence",
        usage: "",
        supported: false,
    },
    Command {
        name: "lines",
        summary: "Counts Dialog Lines",
        usage: "",
        supported: true,
    },
    Command {
        name: "leaf",
        summary: "play the leaf minigame",
        usage: "",
        supported: false,
    },
    Command {
        name: "wipes",
        summary: "plays screen wipes for kert",
        usage: "",
        supported: false,
    },
    Command {
        name: "pico",
        summary: "plays pico-8 game, optional room skip (x/y)",
        usage: "[x] [y]",
        supported: true,
    },
    Command {
        name: "mountain",
        summary: "opens the 3D mountain view",
        usage: "",
        supported: true,
    },
    Command {
        name: "colorgrading",
        summary: "sets color grading enabled (true/false)",
        usage: "[enabled]",
        supported: false,
    },
    Command {
        name: "portraits",
        summary: "portrait debugger",
        usage: "",
        supported: false,
    },
    Command {
        name: "dialog",
        summary: "dialog debugger",
        usage: "",
        supported: true,
    },
    Command {
        name: "titlescreen",
        summary: "go to the titlescreen",
        usage: "",
        supported: false,
    },
    Command {
        name: "time",
        summary: "set the time speed",
        usage: "[rate]",
        supported: true,
    },
    Command {
        name: "load",
        summary: "test a level",
        usage: "[id] [level]",
        supported: false,
    },
    Command {
        name: "hard",
        summary: "test a hard level",
        usage: "[id] [level]",
        supported: false,
    },
    Command {
        name: "music_progress",
        summary: "set music progress value",
        usage: "[value]",
        supported: false,
    },
    Command {
        name: "rmx2",
        summary: "test a RMX2 level",
        usage: "[id] [level]",
        supported: false,
    },
    Command {
        name: "complete",
        summary: "test the complete screen for an area",
        usage: "[area]",
        supported: false,
    },
    Command {
        name: "ow_complete",
        summary: "test the completion sequence on the overworld after a level",
        usage: "",
        supported: false,
    },
    Command {
        name: "mapedit",
        summary: "edit a map",
        usage: "",
        supported: false,
    },
    Command {
        name: "dflag",
        summary: "Set a savedata flag",
        usage: "[flag] [value]",
        supported: false,
    },
    Command {
        name: "meet",
        summary: "Sets flags as though you met Theo",
        usage: "",
        supported: false,
    },
    Command {
        name: "flag",
        summary: "set a session flag",
        usage: "[flag] [value]",
        supported: false,
    },
    Command {
        name: "level_flag",
        summary: "set a session load flag",
        usage: "[flag] [value]",
        supported: false,
    },
    Command {
        name: "e",
        summary: "edit a map",
        usage: "",
        supported: false,
    },
    Command {
        name: "overworld",
        summary: "go to the overworld",
        usage: "",
        supported: false,
    },
    Command {
        name: "music",
        summary: "play a music track",
        usage: "[track]",
        supported: true,
    },
    Command {
        name: "sd_clearflags",
        summary: "clears all flags from the save file",
        usage: "",
        supported: false,
    },
    Command {
        name: "music_vol",
        summary: "set the music volume",
        usage: "[volume]",
        supported: true,
    },
    Command {
        name: "sfx_vol",
        summary: "set the sfx volume",
        usage: "[volume]",
        supported: true,
    },
    Command {
        name: "p_dreamdash",
        summary: "enable dream dashing",
        usage: "",
        supported: false,
    },
    Command {
        name: "p_twodashes",
        summary: "enable two dashes",
        usage: "",
        supported: false,
    },
    Command {
        name: "berries",
        summary: "check how many strawberries are in the given chapter, or the entire game",
        usage: "[chapter]",
        supported: false,
    },
    Command {
        name: "say",
        summary: "initiate a dialog message",
        usage: "[name] [text]",
        supported: true,
    },
    Command {
        name: "level_count",
        summary: "print out total level count!",
        usage: "",
        supported: true,
    },
    Command {
        name: "input_gui",
        summary: "override input gui",
        usage: "",
        supported: false,
    },
    Command {
        name: "assist",
        summary: "toggle assist mode for current savefile",
        usage: "",
        supported: false,
    },
    Command {
        name: "variants",
        summary: "toggle varaint mode for current savefile",
        usage: "",
        supported: false,
    },
    Command {
        name: "cheat",
        summary: "toggle cheat mode for the current savefile",
        usage: "",
        supported: false,
    },
    Command {
        name: "capture",
        summary: "capture the last ~200 frames of player movement to a file",
        usage: "[file]",
        supported: true,
    },
    Command {
        name: "playback",
        summary: "play back the file name",
        usage: "[file]",
        supported: true,
    },
    Command {
        name: "fonts",
        summary: "check loaded fonts",
        usage: "",
        supported: true,
    },
    Command {
        name: "rename",
        summary: "renames a level",
        usage: "[old] [new]",
        supported: false,
    },
    Command {
        name: "blackhole_strength",
        summary: "value 0 - 3",
        usage: "[value]",
        supported: false,
    },
    Command {
        name: "help",
        summary: "Shows usage help for a given command",
        usage: "[command]",
        supported: true,
    },
    Command {
        name: "window",
        summary: "Switches to window mode",
        usage: "[scale]",
        supported: false,
    },
    Command {
        name: "clear",
        summary: "clear the scrollback",
        usage: "",
        supported: true,
    },
    Command {
        name: "close",
        summary: "close the console (game console only)",
        usage: "",
        supported: true,
    },
    Command {
        name: "overlay",
        summary: "toggle the debug overlay (hitbox + readout)",
        usage: "[on|off|toggle]",
        supported: true,
    },
    Command {
        name: "fps",
        summary: "toggle the frame-time readout",
        usage: "[on|off|toggle]",
        supported: true,
    },
    Command {
        name: "pause",
        summary: "pause or resume the simulation",
        usage: "[on|off|toggle]",
        supported: true,
    },
    Command {
        name: "step",
        summary: "advance N ticks while paused",
        usage: "[N]",
        supported: true,
    },
    Command {
        name: "quit",
        summary: "shut the process down",
        usage: "",
        supported: true,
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
#[derive(Debug, Clone, PartialEq, Default)]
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
    // ---- Vanilla commands the engine can actually run -----------------------------
    /// `time`: set the simulation speed (vanilla `Engine.TimeRate`,
    /// `references/Celeste.exe.cs.d/Celeste/Commands.cs:470-474`).
    pub time_rate: Option<f32>,
    /// `audio` / `sound_instances`: report the mixer state
    /// (`references/Celeste.exe.cs.d/Celeste/Commands.cs:324-343`, `:69-76`).
    pub query_audio: bool,
    /// `lighting`: report the lighting state (`references/Celeste.exe.cs.d/Celeste/Commands.cs:88-95`).
    pub query_lighting: bool,
    /// `textures`: report the texture count (`references/Celeste.exe.cs.d/Celeste/Commands.cs:375-380`).
    pub query_textures: bool,
    /// `level_count`: report the number of rooms (`references/Celeste.exe.cs.d/Celeste/Commands.cs:787-805`).
    pub query_level_count: bool,
    /// `lines`: report the dialog line count (`references/Celeste.exe.cs.d/Celeste/Commands.cs:411-426`).
    pub query_dialog_lines: bool,
    /// `characters`: report the distinct characters used in the dialog
    /// (`references/Celeste.exe.cs.d/Celeste/Commands.cs:257-261`).
    pub query_dialog_characters: bool,
    /// `fonts`: report the loaded fonts (`references/Celeste.exe.cs.d/Celeste/Commands.cs:861-865`).
    pub query_fonts: bool,
    /// `music_vol` / `sfx_vol`: set a bus volume
    /// (`references/Celeste.exe.cs.d/Celeste/Commands.cs:697-709`).
    pub bus_volume: Option<(releste_audio::Bus, f32)>,
    /// `music`: play a track (`references/Celeste.exe.cs.d/Celeste/Commands.cs:685-689`).
    pub play_music: Option<String>,
    /// `bounce`: bounce the player (`references/Celeste.exe.cs.d/Celeste/Commands.cs:62-67`).
    pub bounce: bool,
    /// `capture` / `playback`: the movement recorder
    /// (`references/Everest/Celeste.Mod.mm/Patches/Commands.cs:16-34`).
    pub capture: Option<(String, String)>,
    /// `say`: print a dialog line (`references/Celeste.exe.cs.d/Celeste/Commands.cs:781-785`).
    pub say: Option<String>,
    /// `check_all_languages` / `check_language`: compare the dialog files
    /// (`references/Celeste.exe.cs.d/Celeste/Commands.cs:205-255`).
    pub query_languages: bool,
    /// `dialog`: open the dialog debugger (`references/Celeste.exe.cs.d/Celeste/Commands.cs:458-462`).
    pub query_dialog: bool,
    /// `pico`: launch the PICO-8 minigame with an optional room skip
    /// (`references/Celeste.exe.cs.d/Celeste/Commands.cs:600-615`).
    pub pico: Option<Option<(i32, i32)>>,
    /// `mountain`: open the 3D mountain view.
    pub mountain: bool,
}

/// The outcome of one submitted line: what to print and what to do about it.
#[derive(Debug, Clone, PartialEq)]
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

/// Color role of one run of console text.
///
/// The in-game console is drawn as a styled TTY, not a flat text block: the prompt, the
/// command word, its arguments and the Tab-completion candidates each get their own
/// color so a command can be read at a glance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleStyle {
    /// The `> ` prompt, or the reverse-search prompt.
    Prompt,
    /// The command word.
    Command,
    /// The arguments after the command word.
    Argument,
    /// Scrollback output.
    Output,
    /// The Tab-completion candidate list.
    Completion,
}

/// One contiguous run of text drawn with a single style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleSpan {
    /// The text of the run.
    pub text: String,
    /// The style to draw it with.
    pub style: ConsoleStyle,
}

/// One console row: the styled runs it is made of, and whether it is the live input line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleRow {
    /// The styled runs, in order.
    pub spans: Vec<ConsoleSpan>,
    /// True for the line being edited, which the renderer pins to the bottom input bar.
    pub live: bool,
}

/// Line-editing state plus scrollback.
///
/// Rendering-agnostic and winit-agnostic: [`Console::render_rows`] returns the styled
/// visible rows, and the overlay turns those into sprites.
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

    /// The console's visible rows: the scrollback, then the live input line.
    ///
    /// Scrollback entries that echo a submitted command are split into prompt, command and
    /// argument spans; output lines stay plain. The overlay draws each span in its own color.
    pub fn render_rows(&self) -> Vec<ConsoleRow> {
        let mut rows: Vec<ConsoleRow> = self
            .echo
            .iter()
            .map(|line| ConsoleRow {
                spans: style_line(line),
                live: false,
            })
            .collect();
        rows.push(ConsoleRow {
            spans: style_input(self),
            live: true,
        });
        rows
    }

    /// The command-word candidates for the line being edited.
    ///
    /// The overlay lists them next to the input bar when Tab cannot disambiguate on its
    /// own. Only the command position is completed: the candidates are the registry
    /// entries whose name starts with the current command word, and the list is empty when
    /// the cursor is past the first word (or the word is empty).
    pub fn completion_candidates(&self) -> Vec<String> {
        let (word, at_start) = self.current_word();
        if !at_start || word.is_empty() {
            return Vec::new();
        }
        completions(&word)
            .into_iter()
            .map(|command| command.name.to_string())
            .collect()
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
            // `help` follows vanilla: `:: <name> <usage>` then the help line, and the
            // list of every command when no name is given
            // (`references/Celeste.exe.cs.d/Monocle/Commands.cs:912-944`).
            "help" => {
                outcome.output = match args.first() {
                    Some(topic) => match command(topic) {
                        Some(c) => format!(":: {}{}\n{}", c.name, space(c.usage), c.summary),
                        None => format!(
                            "Commands list: {}\n{}",
                            sorted_names(),
                            "Type 'help command' for more info on that command!"
                        ),
                    },
                    None => format!(
                        "Commands list: {}\n{}",
                        sorted_names(),
                        "Type 'help command' for more info on that command!"
                    ),
                };
                if let Some(topic) = args.first()
                    && command(topic).is_none()
                {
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
            // ---- Vanilla commands the engine can run ------------------------------------
            // `pico`: launch the PICO-8 minigame, optionally skipping to a room
            // (`references/Celeste.exe.cs.d/Celeste/Commands.cs:600-615`).
            "pico" => {
                let level = match (args.first(), args.get(1)) {
                    (Some(x), Some(y)) => match (x.parse::<i32>(), y.parse::<i32>()) {
                        (Ok(x), Ok(y)) => Some((x, y)),
                        _ => {
                            outcome.ok = false;
                            outcome.output = format!("usage: pico {}", spec.usage);
                            None
                        }
                    },
                    _ => None,
                };
                if outcome.ok {
                    outcome.action.pico = Some(level);
                    outcome.output = "launching pico-8".into();
                }
            }
            // `mountain`: open the 3D mountain view (Releste command).
            "mountain" => {
                outcome.action.mountain = true;
                outcome.output = "launching mountain".into();
            }
            // `Engine.TimeRate` (`references/Celeste.exe.cs.d/Celeste/Commands.cs:470-474`).
            "time" => match args.first() {
                None => {
                    outcome.action.time_rate = Some(1.0);
                    outcome.output = "time rate 1".into();
                }
                Some(arg) => match arg.parse::<f32>() {
                    Ok(v) if (0.0..=10.0).contains(&v) => {
                        outcome.action.time_rate = Some(v);
                        outcome.output = format!("time rate {v}");
                    }
                    _ => {
                        outcome.ok = false;
                        outcome.output = format!("usage: time {}", spec.usage);
                    }
                },
            },
            // `CmdAudio` (`references/Celeste.exe.cs.d/Celeste/Commands.cs:324-343`).
            "audio" => {
                outcome.action.query_audio = true;
                outcome.output = "audio state requested".into();
            }
            // `CmdSounds` (`references/Celeste.exe.cs.d/Celeste/Commands.cs:69-76`).
            "sound_instances" => {
                outcome.action.query_audio = true;
                outcome.output = "sound count requested".into();
            }
            // `CmdLighting` (`references/Celeste.exe.cs.d/Celeste/Commands.cs:88-95`).
            "lighting" => {
                outcome.action.query_lighting = true;
                outcome.output = "lighting state requested".into();
            }
            // `CmdTextures` (`references/Celeste.exe.cs.d/Celeste/Commands.cs:375-380`).
            "textures" => {
                outcome.action.query_textures = true;
                outcome.output = "texture count requested".into();
            }
            // `CmdLevelCount` (`references/Celeste.exe.cs.d/Celeste/Commands.cs:787-805`).
            "level_count" => {
                outcome.action.query_level_count = true;
                outcome.output = "level count requested".into();
            }
            // `CmdLines` (`references/Celeste.exe.cs.d/Celeste/Commands.cs:411-426`).
            "lines" => {
                outcome.action.query_dialog_lines = true;
                outcome.output = "dialog line count requested".into();
            }
            // `CmdCharacters` (`references/Celeste.exe.cs.d/Celeste/Commands.cs:257-261`).
            "characters" => {
                outcome.action.query_dialog_characters = true;
                outcome.output = "dialog characters requested".into();
            }
            // `CmdFonts` (`references/Celeste.exe.cs.d/Celeste/Commands.cs:861-865`).
            "fonts" => {
                outcome.action.query_fonts = true;
                outcome.output = "font list requested".into();
            }
            // `CmdMusicVol` / `CmdSFXVol` (`references/Celeste.exe.cs.d/Celeste/Commands.cs:697-709`).
            "music_vol" | "sfx_vol" => match args.first().and_then(|a| a.parse::<f32>().ok()) {
                Some(v) if (0.0..=1.0).contains(&v) => {
                    outcome.action.bus_volume = Some((
                        if spec.name == "music_vol" {
                            releste_audio::Bus::Music
                        } else {
                            releste_audio::Bus::Sfx
                        },
                        v,
                    ));
                    outcome.output = format!("{} volume {v}", spec.name);
                }
                _ => {
                    outcome.ok = false;
                    outcome.output = format!("usage: {} {}", spec.name, spec.usage);
                }
            },
            // `CmdMusic` (`references/Celeste.exe.cs.d/Celeste/Commands.cs:685-689`).
            "music" => match args.first() {
                Some(track) => {
                    outcome.action.play_music = Some(track.to_string());
                    outcome.output = format!("playing {track}");
                }
                None => {
                    outcome.ok = false;
                    outcome.output = format!("usage: music {}", spec.usage);
                }
            },
            // `CmdBounce` (`references/Celeste.exe.cs.d/Celeste/Commands.cs:62-67`).
            "bounce" => {
                outcome.action.bounce = true;
                outcome.output = "bouncing the player".into();
            }
            // `CmdCapture` / `CmdPlayback` (Everest,
            // `references/Everest/Celeste.Mod.mm/Patches/Commands.cs:16-34`).
            "capture" | "playback" => {
                let Some(file) = args.first() else {
                    outcome.ok = false;
                    outcome.output = format!("usage: {} {}", spec.name, spec.usage);
                    return outcome;
                };
                outcome.action.capture = Some((spec.name.to_string(), file.to_string()));
                outcome.output = format!("{} {file}", spec.name);
            }
            // `CmdSay` (`references/Celeste.exe.cs.d/Celeste/Commands.cs:781-785`).
            "say" => {
                let text = args.join(" ");
                if text.is_empty() {
                    outcome.ok = false;
                    outcome.output = format!("usage: say {}", spec.usage);
                } else {
                    outcome.output = format!("saying {text}");
                    outcome.action.say = Some(text);
                }
            }
            // `CmdCheckAllLanguages` / `CmdCheckLanguage`
            // (`references/Celeste.exe.cs.d/Celeste/Commands.cs:205-255`).
            "check_all_languages" | "check_language" => {
                outcome.action.query_languages = true;
                outcome.output = "language comparison requested".into();
            }
            // `CmdDialog` (`references/Celeste.exe.cs.d/Celeste/Commands.cs:458-462`).
            "dialog" => {
                outcome.action.query_dialog = true;
                outcome.output = "dialog debugger requested".into();
            }
            other => {
                // A vanilla command the engine cannot run. The entry stays in the table
                // with the original name and help text, so `help` lists the whole
                // original set, and running it says what is missing instead of failing
                // silently.
                outcome.ok = false;
                outcome.output =
                    format!("`{other}` is not supported: {}", unsupported_reason(other));
            }
        }
        if !outcome.output.is_empty() {
            self.echo_line(outcome.output.clone());
        }
        outcome
    }
}

/// Split one scrollback line into styled spans.
///
/// Echoed command lines keep their prompt and split the remainder into the command
/// word and its arguments; output lines are plain.
fn style_line(line: &str) -> Vec<ConsoleSpan> {
    match line.strip_prefix("> ") {
        Some(rest) => style_command(rest),
        None => vec![ConsoleSpan {
            text: line.to_string(),
            style: ConsoleStyle::Output,
        }],
    }
}

/// Split a prompt-prefixed command line into prompt, command and argument spans.
///
/// The split is on the first whitespace only, so an argument that itself contains spaces
/// stays one styled run.
fn style_command(rest: &str) -> Vec<ConsoleSpan> {
    let mut spans = vec![ConsoleSpan {
        text: "> ".to_string(),
        style: ConsoleStyle::Prompt,
    }];
    match rest.find(char::is_whitespace) {
        Some(index) => {
            spans.push(ConsoleSpan {
                text: rest[..index].to_string(),
                style: ConsoleStyle::Command,
            });
            spans.push(ConsoleSpan {
                text: rest[index..].to_string(),
                style: ConsoleStyle::Argument,
            });
        }
        None => spans.push(ConsoleSpan {
            text: rest.to_string(),
            style: ConsoleStyle::Command,
        }),
    }
    spans
}

/// Style the live input line, using the reverse-search prompt when searching.
fn style_input(console: &Console) -> Vec<ConsoleSpan> {
    let prompt = match console.search_query() {
        Some(query) => format!("(reverse-search: {query}) "),
        None => String::from("> "),
    };
    let mut spans = vec![ConsoleSpan {
        text: prompt,
        style: ConsoleStyle::Prompt,
    }];
    let input = console.input();
    match input.find(char::is_whitespace) {
        Some(index) => {
            spans.push(ConsoleSpan {
                text: input[..index].to_string(),
                style: ConsoleStyle::Command,
            });
            spans.push(ConsoleSpan {
                text: input[index..].to_string(),
                style: ConsoleStyle::Argument,
            });
        }
        None => spans.push(ConsoleSpan {
            text: input.to_string(),
            style: ConsoleStyle::Command,
        }),
    }
    spans
}

/// The command names, sorted, as vanilla's `help` lists them.
///
/// Vanilla builds `sorted` from the registry dictionary and prints it joined with
/// `", "` (`references/Celeste.exe.cs.d/Monocle/Commands.cs:625,939-940`).
fn sorted_names() -> String {
    let mut names: Vec<&str> = COMMANDS.iter().map(|c| c.name).collect();
    names.sort_unstable();
    names.join(", ")
}

/// Why a command cannot run here.
///
/// The reason is per command, because "not supported" on its own is not actionable: the
/// point is to say which subsystem is missing.
fn unsupported_reason(name: &str) -> &'static str {
    match name {
        "export_dialog"
        | "characters"
        | "check_language"
        | "check_all_languages"
        | "lines"
        | "dialog"
        | "fonts" => "the dialog / localisation pipeline is not wired to the console",
        "give_golden" | "givekey" | "hearts" | "heartgem" | "summitgem" | "berries"
        | "berries_order" | "unlock_doors" | "dflag" | "sd_clearflags" | "meet" | "flag"
        | "level_flag" | "assist" | "variants" | "cheat" | "p_dreamdash" | "p_twodashes" => {
            "save data and session flags are not modelled"
        }
        "load" | "hard" | "rmx2" | "complete" | "ow_complete" | "overworld" | "titlescreen"
        | "rename" => "chapter and scene switching is not implemented",
        "mapedit" | "e" => "the in-game map editor is not implemented",
        "postcard" | "postcard_cside" | "postcard_variants" | "portraits" => {
            "the postcard / portrait renderers are not implemented"
        }
        "colorgrading" => "there is no colour grading in this engine",
        "screenpadding" => "the screen padding setting does not exist here",
        "core" => "the core mode (hot / cold) is not implemented",
        "ltng" => "lightning is not implemented",
        "music_progress" => "music progress is not tracked",
        "input_gui" => "the input display is not implemented",
        "blackhole_strength" => "black holes are not implemented",
        "wipes" => "screen wipes are not implemented",
        "leaf" => "the leaf minigame is not implemented",
        "ow_reflection_fall" | "ref_fall" => "the reflection fall cutscene is not implemented",
        "detailed_levels" => "detailed level metadata is not converted",
        "logsession" => "session logging is not implemented",
        "window" => "the window mode is not implemented",
        _ => "this engine has no such subsystem",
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
        // `textures` is the only command starting with `textu`.
        let mut c = typed("textu");
        assert_eq!(c.complete().as_deref(), Some("res"));
        assert_eq!(c.input(), "textures");
    }

    #[test]
    fn tab_completes_the_shared_prefix() {
        // Many commands start with `c` (`clear`, `close`, `core`, `capture`, ...), so
        // the common prefix of the whole set is shorter than `c` itself and the
        // completion adds nothing. That is the correct shell behaviour: the user has to
        // type more, and the candidate list is what a shell would show.
        let mut c = typed("c");
        assert_eq!(c.complete(), None, "no common prefix to add");
        assert_eq!(c.input(), "c", "the line must be left alone");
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
    /// The registry must cover the whole vanilla command set.
    ///
    /// Vanilla has 66 `[Command]` entries in
    /// `references/Celeste.exe.cs.d/Celeste/Commands.cs` plus `help` and `window` in
    /// `references/Celeste.exe.cs.d/Monocle/Commands.cs`. Every one of them must be
    /// registered here: a command the engine cannot run still belongs in the table, so
    /// `help` shows the original set and the command says it is unsupported.
    #[test]
    fn every_vanilla_command_is_registered() {
        const VANILLA: &[&str] = &[
            "export_dialog",
            "give_golden",
            "unlock_doors",
            "ltng",
            "bounce",
            "sound_instances",
            "lighting",
            "detailed_levels",
            "hearts",
            "logsession",
            "postcard",
            "postcard_cside",
            "postcard_variants",
            "check_all_languages",
            "check_language",
            "characters",
            "berries_order",
            "ow_reflection_fall",
            "core",
            "audio",
            "heartgem",
            "summitgem",
            "screenpadding",
            "textures",
            "givekey",
            "ref_fall",
            "lines",
            "leaf",
            "wipes",
            "pico",
            "colorgrading",
            "portraits",
            "dialog",
            "titlescreen",
            "time",
            "load",
            "hard",
            "music_progress",
            "rmx2",
            "complete",
            "ow_complete",
            "mapedit",
            "dflag",
            "meet",
            "flag",
            "level_flag",
            "e",
            "overworld",
            "music",
            "sd_clearflags",
            "music_vol",
            "sfx_vol",
            "p_dreamdash",
            "p_twodashes",
            "berries",
            "say",
            "level_count",
            "input_gui",
            "assist",
            "variants",
            "cheat",
            "capture",
            "playback",
            "fonts",
            "rename",
            "blackhole_strength",
            "help",
            "window",
        ];
        for name in VANILLA {
            assert!(
                command(name).is_some(),
                "the vanilla command `{name}` is missing from the registry"
            );
        }
        // No duplicates: two entries with one name would make `help` lie.
        let mut seen: Vec<&str> = COMMANDS.iter().map(|c| c.name).collect();
        seen.sort_unstable();
        let count = seen.len();
        seen.dedup();
        assert_eq!(seen.len(), count, "duplicate command names in the registry");
    }

    /// `help` must list exactly the registry -- the same invariant vanilla has, where the
    /// list comes from the same dictionary the parser uses
    /// (`references/Celeste.exe.cs.d/Monocle/Commands.cs:603-625`).
    #[test]
    fn help_lists_every_registered_command() {
        let mut c = Console::new();
        c.insert("help");
        let outcome = c.submit();
        assert!(outcome.ok);
        for spec in COMMANDS {
            assert!(
                outcome.output.contains(spec.name),
                "help must mention {}",
                spec.name
            );
        }
    }

    /// `help <name>` uses vanilla's layout: `:: <name> <usage>` then the help line
    /// (`references/Celeste.exe.cs.d/Monocle/Commands.cs:917-934`).
    #[test]
    fn help_for_one_command_uses_the_vanilla_layout() {
        let mut c = Console::new();
        c.insert("help lighting");
        let outcome = c.submit();
        assert!(outcome.ok);
        assert!(
            outcome.output.starts_with(":: lighting"),
            "got {:?}",
            outcome.output
        );
        assert!(
            outcome.output.contains("checks lightiing values"),
            "the vanilla help text must be shown verbatim: {:?}",
            outcome.output
        );
    }

    /// A command the engine cannot run says so, and says why.
    #[test]
    fn an_unsupported_command_reports_why() {
        let mut c = Console::new();
        c.insert("give_golden");
        let outcome = c.submit();
        assert!(!outcome.ok, "an unsupported command must not claim success");
        assert!(
            outcome.output.contains("not supported"),
            "got {:?}",
            outcome.output
        );
        assert!(
            outcome.output.contains("save data"),
            "the reason must name the missing subsystem: {:?}",
            outcome.output
        );
    }

    /// The commands the engine can run must be marked as supported.
    #[test]
    fn the_runnable_commands_are_marked_supported() {
        for spec in COMMANDS {
            if matches!(
                spec.name,
                "time"
                    | "audio"
                    | "sound_instances"
                    | "lighting"
                    | "textures"
                    | "level_count"
                    | "lines"
                    | "characters"
                    | "fonts"
                    | "music_vol"
                    | "sfx_vol"
                    | "music"
                    | "bounce"
                    | "capture"
                    | "playback"
                    | "say"
                    | "check_all_languages"
                    | "check_language"
                    | "dialog"
                    | "pico"
                    | "mountain"
            ) {
                assert!(spec.supported, "{} must be marked supported", spec.name);
            }
        }
    }

    /// `time` sets the speed, and rejects a nonsense value.
    #[test]
    fn time_sets_the_rate_and_rejects_a_bad_one() {
        let mut c = Console::new();
        c.insert("time 0.5");
        let outcome = c.submit();
        assert!(outcome.ok);
        assert_eq!(outcome.action.time_rate, Some(0.5));

        let mut c = Console::new();
        c.insert("time abc");
        let outcome = c.submit();
        assert!(!outcome.ok);
        assert_eq!(outcome.action.time_rate, None);
    }

    /// `music_vol` and `sfx_vol` take a 0..1 volume and target the right bus.
    #[test]
    fn volume_commands_target_the_right_bus() {
        let mut c = Console::new();
        c.insert("music_vol 0.25");
        let outcome = c.submit();
        assert!(outcome.ok);
        assert_eq!(
            outcome.action.bus_volume,
            Some((releste_audio::Bus::Music, 0.25))
        );

        let mut c = Console::new();
        c.insert("sfx_vol 0.5");
        let outcome = c.submit();
        assert_eq!(
            outcome.action.bus_volume,
            Some((releste_audio::Bus::Sfx, 0.5))
        );
    }

    /// A query command asks the host for the numbers.
    #[test]
    fn query_commands_set_their_query_flag() {
        for (line, flag) in [
            ("textures", "query_textures"),
            ("lighting", "query_lighting"),
            ("audio", "query_audio"),
            ("level_count", "query_level_count"),
        ] {
            let mut c = Console::new();
            c.insert(line);
            let outcome = c.submit();
            assert!(outcome.ok, "{line} must succeed");
            let action = &outcome.action;
            let flag = match flag {
                "query_textures" => action.query_textures,
                "query_lighting" => action.query_lighting,
                "query_audio" => action.query_audio,
                _ => action.query_level_count,
            };
            assert!(flag, "{line} must ask for its report");
        }
    }

    /// The styled render model splits an echoed command line into prompt, command and
    /// argument spans, and keeps output lines plain.
    #[test]
    fn render_rows_styles_echoed_commands_and_output() {
        let mut c = Console::new();
        c.insert("overlay on");
        c.submit();
        c.echo_line("room lvl_t");
        let rows = c.render_rows();

        let echo = &rows[0];
        assert!(!echo.live);
        assert_eq!(
            echo.spans.iter().map(|s| s.style).collect::<Vec<_>>(),
            vec![
                ConsoleStyle::Prompt,
                ConsoleStyle::Command,
                ConsoleStyle::Argument
            ]
        );
        assert_eq!(echo.spans[0].text, "> ");
        assert_eq!(echo.spans[1].text, "overlay");
        assert_eq!(echo.spans[2].text, " on");

        assert_eq!(rows[1].spans.len(), 1);
        assert_eq!(rows[1].spans[0].style, ConsoleStyle::Output);

        let live = rows.last().expect("the live row");
        assert!(live.live);
        assert_eq!(live.spans[0].text, "> ");
        assert_eq!(live.spans[1].style, ConsoleStyle::Command);
    }

    /// The live line styles the command word and its arguments the same way an echoed
    /// command is styled.
    #[test]
    fn render_rows_styles_the_live_input() {
        let mut c = Console::new();
        c.insert("help lighting");
        let rows = c.render_rows();
        let live = rows.last().expect("the live row");
        assert_eq!(
            live.spans.iter().map(|s| s.style).collect::<Vec<_>>(),
            vec![
                ConsoleStyle::Prompt,
                ConsoleStyle::Command,
                ConsoleStyle::Argument
            ]
        );
        assert_eq!(live.spans[1].text, "help");
        assert_eq!(live.spans[2].text, " lighting");
    }

    /// Completion candidates are offered for the command word only, and only while the
    /// cursor sits on that word.
    #[test]
    fn completion_candidates_cover_the_command_word_only() {
        let mut c = Console::new();
        c.insert("textu");
        assert_eq!(c.completion_candidates(), vec!["textures".to_string()]);

        c.insert(" ");
        assert!(c.completion_candidates().is_empty());

        let mut c = Console::new();
        c.insert("c");
        let candidates = c.completion_candidates();
        assert!(candidates.contains(&"clear".to_string()));
        assert!(candidates.contains(&"close".to_string()));
        assert!(candidates.len() > 2);
    }

    /// The reverse-search prompt replaces the plain prompt on the live row.
    #[test]
    fn render_rows_uses_the_search_prompt_when_searching() {
        let mut c = Console::new();
        c.start_search();
        let rows = c.render_rows();
        let live = rows.last().expect("the live row");
        assert!(live.spans[0].text.starts_with("(reverse-search:"));
        assert_eq!(live.spans[0].style, ConsoleStyle::Prompt);
    }
}
