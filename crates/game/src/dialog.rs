//! Runtime dialog catalog: language headers and cleaned entries.
//!
//! Vanilla reads `Content/Dialog/<language>.txt` into a `Language` with a
//! `[meta]` header and key/value entries (`references/Celeste.exe.cs.d/Celeste/Dialog.cs:103-115`,
//! `references/Celeste.exe.cs.d/Celeste/Language.cs:43,225-247`). The converter writes the
//! same data as engine-native TOML under `resources/<namespace>/dialog/*.toml`
//! (AGENTS.md 4.6). Only the text-cleaning rules needed by menus are implemented here.

use std::collections::HashMap;
use std::path::Path;

use serde::Deserialize;

/// One converted language file: `[meta]` plus `[entries]`.
#[derive(Debug, Clone, Deserialize)]
struct LanguageFile {
    #[serde(default)]
    meta: Meta,
    #[serde(default)]
    entries: HashMap<String, String>,
}

/// Language metadata used for selecting the active face
/// (`references/Celeste.exe.cs.d/Celeste/Language.cs:170-177`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Meta {
    /// `language_id` (e.g. `schinese`).
    #[serde(default)]
    pub language_id: String,
    /// `font_face` (e.g. `Noto Sans CJK SC Medium`).
    #[serde(default)]
    pub font_face: String,
    /// `font_size` (e.g. `64.0`).
    #[serde(default)]
    pub font_size: f32,
}

/// Loaded language catalogs, keyed by language id.
#[derive(Debug, Clone, Default)]
pub struct Dialog {
    languages: HashMap<String, (Meta, HashMap<String, String>)>,
    active: String,
}

impl Dialog {
    /// Load every `*.toml` catalog in `dialog_dir` and select `language_id` (falling back
    /// to `english`, then to the first file).
    pub fn load(dialog_dir: &Path, language_id: &str) -> Self {
        let mut languages = HashMap::new();
        let entries: Vec<_> = std::fs::read_dir(dialog_dir)
            .into_iter()
            .flatten()
            .flatten()
            .collect();
        let mut paths: Vec<_> = entries.into_iter().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                tracing::warn!(path = %path.display(), "unreadable dialog file");
                continue;
            };
            let Ok(file) = toml::from_str::<LanguageFile>(&text) else {
                tracing::warn!(path = %path.display(), "invalid dialog TOML");
                continue;
            };
            let id = if file.meta.language_id.is_empty() {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("english")
                    .to_ascii_lowercase()
            } else {
                file.meta.language_id.clone()
            };
            languages.insert(id, (file.meta, file.entries));
        }
        let active = if languages.contains_key(language_id) {
            language_id.to_owned()
        } else if languages.contains_key("english") {
            "english".to_owned()
        } else {
            languages.keys().next().cloned().unwrap_or_default()
        };
        Self { languages, active }
    }

    /// The font face declared by the active language header
    /// (`references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:8-14`).
    pub fn font_face(&self) -> Option<&str> {
        let (meta, _) = self.languages.get(&self.active)?;
        Some(meta.font_face.as_str()).filter(|s| !s.is_empty())
    }

    /// The font size declared by the active language header
    /// (`references/Celeste.exe.cs.d/Celeste/Language.cs:170-177`).
    pub fn font_size(&self) -> f32 {
        self.languages
            .get(&self.active)
            .map(|(meta, _)| meta.font_size)
            .filter(|s| *s > 0.0)
            .unwrap_or(super::ui::vanilla_font::FONT_SIZE)
    }

    /// `Dialog.Clean`: return the cleaned entry for `key`, or `XXX` when missing
    /// (`references/Celeste.exe.cs.d/Celeste/Dialog.cs:103-115`),
    /// falling back to English before `XXX` when the active language lacks a key.
    pub fn clean(&self, key: &str) -> String {
        if let Some(text) = self.active_entry(key) {
            return clean_text(text);
        }
        if let Some((_, entries)) = self.languages.get("english")
            && let Some(text) = entries.get(key)
        {
            return clean_text(text);
        }
        "XXX".to_owned()
    }

    /// `Dialog.Has`: whether the active language (or English) defines `key`.
    #[allow(dead_code)]
    pub fn has(&self, key: &str) -> bool {
        self.active_entry(key).is_some()
            || self
                .languages
                .get("english")
                .is_some_and(|(_, entries)| entries.contains_key(key))
    }

    fn active_entry(&self, key: &str) -> Option<&str> {
        self.languages
            .get(&self.active)
            .and_then(|(_, entries)| entries.get(key))
            .map(String::as_str)
    }
}

/// `Language.Cleaned`: replace `{n}` / `{break}` with newlines and strip `{...}` commands
/// (`references/Celeste.exe.cs.d/Celeste/Language.cs:243-247`).
fn clean_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '{' {
            out.push(ch);
            continue;
        }
        let mut tag = String::new();
        let mut closed = false;
        for inner in chars.by_ref() {
            if inner == '}' {
                closed = true;
                break;
            }
            tag.push(inner);
        }
        if !closed {
            out.push('{');
            out.push_str(&tag);
            continue;
        }
        if tag == "n" || tag == "break" {
            out.push('\n');
        } else if tag.starts_with('+') {
            // `Language.cs:225-235`: `{+KEY}` expands to a dialog key.
            out.push_str("[XXX]");
        }
        // Other `{command}` tags are stripped from cleaned text.
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_breaks_and_strips_commands() {
        assert_eq!(
            clean_text("a{n}b{break}c{portrait GRANNY right normal}d"),
            "a\nb\ncd"
        );
    }

    #[test]
    fn cleans_commands_and_expands_plus_key() {
        assert_eq!(
            clean_text("center of the {+MOUNTAIN}"),
            "center of the [XXX]"
        );
    }

    #[test]
    fn missing_key_returns_xxx() {
        let dialog = Dialog::default();
        assert_eq!(dialog.clean("MENU_BEGIN"), "XXX");
    }

    #[test]
    fn loads_shipped_dialog_catalogs() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/Gameplay/dialog");
        // The Nix sandbox does not expose resources/ to the unit-test derivation
        // (see `nix/rust.nix`), so shipped catalogs are only required when present.
        if !dir.is_dir() {
            return;
        }
        let catalog = std::fs::read_to_string(dir.join("Simplified Chinese.toml"))
            .expect("shipped Chinese dialog catalog");
        let parsed: LanguageFile = toml::from_str(&catalog).expect("valid dialog TOML");
        assert_eq!(parsed.meta.language_id, "schinese");
        assert_eq!(parsed.meta.font_face, "Noto Sans CJK SC Medium");
        assert_eq!(parsed.meta.font_size, 64.0);
        assert_eq!(
            clean_text(parsed.entries.get("MENU_BEGIN").unwrap()),
            "\u{6500}\u{767b}"
        );
        assert_eq!(
            clean_text(parsed.entries.get("MENU_DEBUG").unwrap()),
            "~\u{8c03}\u{8bd5}~"
        );
        assert_eq!(
            clean_text(parsed.entries.get("UI_CONFIRM").unwrap()),
            "\u{786e}\u{8ba4}"
        );
    }
}
