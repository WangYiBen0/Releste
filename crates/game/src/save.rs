//! Save data: the engine's equivalent of vanilla SaveData.
//!
//! Vanilla's SaveData is an XML document under the OS save directory
//! (references/Celeste.exe.cs.d/Celeste/SaveData.cs,
//! references/Celeste.exe.cs.d/Celeste/UserIO.cs:15-60). The engine writes the same idea
//! in the workspace's runtime serialization format (bincode, AGENTS.md 2): one small file
//! under saves/, read once at start and written on an explicit save. There is no
//! original-format parsing here -- the file is engine-native only (AGENTS.md 4.6).
//!
//! The fields mirror the vanilla slots the engine can actually maintain today: the file
//! name, the cumulative death counter, the last map played, and the two assist flags the
//! menus can flip (Invincible, InvisibleMotion).

use std::path::Path;

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::paths::Paths;

/// The engine's persistent save data.
///
/// Field meanings map onto vanilla SaveData
/// (references/Celeste.exe.cs.d/Celeste/SaveData.cs): name is SaveData.Name, deaths is
/// TotalDeaths, last_map stands in for LastArea (the engine has no area ids, so it records
/// the map that was loaded), and invincible / smooth_motion are the
/// Assists.Invincible / Assists.InvisibleMotion flags.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SaveData {
    /// The save's display name (vanilla SaveData.Name, default "Madeline").
    pub name: String,
    /// Cumulative deaths across sessions (vanilla SaveData.TotalDeaths).
    pub deaths: u64,
    /// The last map loaded (vanilla SaveData.LastArea, recorded as the map name).
    pub last_map: String,
    /// The Invincible assist (vanilla SaveData.Instance.Assists.Invincible).
    pub invincible: bool,
    /// The smooth-motion assist (vanilla SaveData.Instance.Assists.InvisibleMotion).
    pub smooth_motion: bool,
}

impl Default for SaveData {
    fn default() -> Self {
        Self {
            name: "Madeline".to_string(),
            deaths: 0,
            last_map: String::new(),
            invincible: false,
            smooth_motion: false,
        }
    }
}

/// The save file in memory, plus the path it lives at.
#[derive(Debug, Clone)]
pub struct SaveManager {
    /// The loaded (or default) save data.
    data: SaveData,
    /// Where the file is written; captured at load so a save never depends on the CWD.
    path: std::path::PathBuf,
}

impl SaveManager {
    /// Read the save file, or start from defaults when it is missing or corrupt.
    ///
    /// A corrupt file is not fatal: vanilla treats an unreadable slot as an empty one
    /// (references/Celeste.exe.cs.d/Celeste/OuiFileSelect.cs:120-140), so the engine logs a
    /// warning and carries on with a fresh save rather than refusing to start.
    pub fn load(paths: &Paths) -> Self {
        let path = paths.save_file();
        let data = match std::fs::read(&path) {
            Ok(bytes) => match bincode::deserialize::<SaveData>(&bytes) {
                Ok(data) => data,
                Err(e) => {
                    warn!("save file is corrupt; starting a fresh save");
                    warn!(error = %e, path = %path.display(), "save deserialization failed");
                    SaveData::default()
                }
            },
            Err(_) => SaveData::default(),
        };
        SaveManager { data, path }
    }

    /// The loaded save data.
    pub fn data(&self) -> &SaveData {
        &self.data
    }

    /// Mutable access to the save data (for the host to apply menu changes).
    pub fn data_mut(&mut self) -> &mut SaveData {
        &mut self.data
    }

    /// The path the save is written to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Add deaths to the cumulative counter (vanilla SaveData.AddDeath).
    pub fn add_deaths(&mut self, count: u64) {
        self.data.deaths = self.data.deaths.saturating_add(count);
    }

    /// Record the map that was loaded (vanilla SaveData.StartSession stores the area key).
    pub fn set_last_map(&mut self, map: impl Into<String>) {
        self.data.last_map = map.into();
    }

    /// Write the save file, creating the save directory if needed.
    ///
    /// The bytes are serialized with bincode; a failure is logged and returned, never
    /// swallowed (AGENTS.md 15.9).
    pub fn save(&self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).with_context(|| {
                format!("failed to create the save directory {}", parent.display())
            })?;
        }
        let bytes = bincode::serialize(&self.data).context("failed to serialize the save")?;
        std::fs::write(&self.path, bytes)
            .with_context(|| format!("failed to write the save {}", self.path.display()))?;
        info!(path = %self.path.display(), "save written");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save_dir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("releste-save-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn paths_for(dir: &std::path::Path) -> Paths {
        Paths::resolve(Some(dir))
    }

    #[test]
    fn a_missing_save_file_starts_from_defaults() {
        let dir = save_dir("missing");
        let manager = SaveManager::load(&paths_for(&dir));
        assert_eq!(manager.data(), &SaveData::default());
    }

    #[test]
    fn a_saved_file_round_trips() {
        let dir = save_dir("roundtrip");
        let mut manager = SaveManager::load(&paths_for(&dir));
        manager.data_mut().name = "tester".to_string();
        manager.data_mut().deaths = 7;
        manager.data_mut().invincible = true;
        manager.save().expect("save writes");

        let reopened = SaveManager::load(&paths_for(&dir));
        assert_eq!(reopened.data().name, "tester");
        assert_eq!(reopened.data().deaths, 7);
        assert!(reopened.data().invincible);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_corrupt_save_file_falls_back_to_defaults() {
        let dir = save_dir("corrupt");
        std::fs::create_dir_all(dir.join(crate::paths::SAVE_DIR_NAME)).unwrap();
        std::fs::write(
            dir.join(crate::paths::SAVE_DIR_NAME)
                .join(crate::paths::SAVE_FILE_NAME),
            b"not a save",
        )
        .unwrap();
        let manager = SaveManager::load(&paths_for(&dir));
        assert_eq!(manager.data(), &SaveData::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn death_counters_accumulate() {
        let mut manager = SaveManager {
            data: SaveData::default(),
            path: std::path::PathBuf::from("unused"),
        };
        manager.add_deaths(3);
        manager.add_deaths(4);
        assert_eq!(manager.data().deaths, 7);
    }
}
