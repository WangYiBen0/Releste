//! Audio requests.

use serde::{Deserialize, Serialize};

/// Audio bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bus {
    /// Master volume.
    Master,
    /// Music.
    Music,
    /// Sound effects.
    Sfx,
    /// UI.
    Ui,
}

impl Bus {
    /// All buses.
    pub const ALL: [Bus; 4] = [Bus::Master, Bus::Music, Bus::Sfx, Bus::Ui];

    /// Array index.
    pub const fn index(self) -> usize {
        match self {
            Bus::Master => 0,
            Bus::Music => 1,
            Bus::Sfx => 2,
            Bus::Ui => 3,
        }
    }

    /// Returns the one settings bus that owns this bus's volume.
    ///
    /// Ui is a compatibility alias for Sfx, not an independent settings source.
    // Vanilla has MusicVolume and SFXVolume, but no separate UI volume setting.
    // references/Celeste.exe.cs.d/Celeste/Settings.cs:43 `public int MusicVolume = 10;`
    // references/Celeste.exe.cs.d/Celeste/Settings.cs:45 `public int SFXVolume = 10;`
    pub const fn volume_bus(self) -> Bus {
        match self {
            Bus::Ui => Bus::Sfx,
            _ => self,
        }
    }

    /// The FMOD targets this bus' volume is applied to.
    ///
    /// Vanilla applies the user volume through **VCAs**, not through the pause
    /// buses (references/Celeste.exe.cs.d/Celeste/Audio.cs:70-92):
    /// - `MusicVolume` -> `vca:/music`
    /// - `SfxVolume` -> `vca:/gameplay_sfx` **and** `vca:/ui_sfx`
    ///   (both are written, references/Celeste.exe.cs.d/Celeste/Audio.cs:86-92)
    ///
    /// The pause buses `bus:/music`, `bus:/gameplay_sfx`, `bus:/music/stings`
    /// and `bus:/ui_sfx` (references/Celeste.exe.cs.d/Celeste/Audio.cs:95-129)
    /// are a **separate** concept and are never used for volume.
    ///
    /// `Bus::Master` is engine-specific: vanilla has no master volume knob, the
    /// user volume is per category (music, sfx/ui) at the settings level
    /// (references/Celeste.exe.cs.d/Celeste/Settings.cs:396-410). It is kept as
    /// the FMOD master bus `bus:/` and is never multiplied into the per-instance
    /// volume.
    pub fn volume_targets(self) -> &'static [VolumeTarget] {
        match self {
            Bus::Master => &[VolumeTarget::Bus("bus:/")],
            Bus::Music => &[VolumeTarget::Vca("vca:/music")],
            Bus::Sfx | Bus::Ui => &[
                VolumeTarget::Vca("vca:/gameplay_sfx"),
                VolumeTarget::Vca("vca:/ui_sfx"),
            ],
        }
    }
}

/// A volume target inside FMOD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeTarget {
    /// An FMOD bus, addressed as `bus:/...`.
    Bus(&'static str),
    /// An FMOD VCA, addressed as `vca:/...`.
    Vca(&'static str),
}

impl VolumeTarget {
    /// The FMOD path of the target.
    pub fn path(self) -> &'static str {
        match self {
            VolumeTarget::Bus(path) | VolumeTarget::Vca(path) => path,
        }
    }
}

/// Sound effect priority.
///
/// A high priority can preempt a lower one when channels run short (the Celeste
/// style of "important sound effects must not be drowned out").
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundPriority {
    /// Can be preempted by anything.
    Low = 0,
    /// Default.
    Normal = 1,
    /// Important (such as death or dash).
    High = 2,
    /// Cannot be preempted.
    Critical = 3,
}

/// Playback handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SoundHandle(pub u64);

/// Audio request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AudioRequest {
    /// Plays a one-shot sound effect.
    PlaySfx {
        /// FMOD event path (such as `event:/sfx/jump`).
        event: String,
        /// Linear volume `0.0..=1.0`.
        volume: f32,
        /// Priority.
        priority: SoundPriority,
        /// Pitch (1.0 = original speed).
        pitch: f32,
    },
    /// Plays music (replacing the current track).
    PlayMusic {
        event: String,
        volume: f32,
        /// Whether the previous track may use FMOD's ALLOWFADEOUT stop mode.
        allow_fade: bool,
    },
    /// Stops the music.
    StopMusic {
        /// Whether to use FMOD's ALLOWFADEOUT instead of IMMEDIATE.
        allow_fade: bool,
    },
    /// Plays ambience.
    PlayAmbience { event: String, volume: f32 },
    /// Stops the ambience.
    StopAmbience {
        /// Whether to use FMOD's ALLOWFADEOUT instead of IMMEDIATE.
        allow_fade: bool,
    },
    /// Sets a bus volume.
    SetBusVolume { bus: Bus, volume: f32 },
    /// Stops all sounds.
    StopAll,
}

impl AudioRequest {
    /// Convenience constructor: a default-priority sound effect.
    pub fn play_sfx(event: impl Into<String>, volume: f32, priority: SoundPriority) -> Self {
        AudioRequest::PlaySfx {
            event: event.into(),
            volume,
            priority,
            pitch: 1.0,
        }
    }

    /// Convenience constructor: music with vanilla's default fade-out enabled.
    pub fn play_music(event: impl Into<String>, volume: f32) -> Self {
        AudioRequest::PlayMusic {
            event: event.into(),
            volume,
            // references/Celeste.exe.cs.d/Celeste/Audio.cs:595-605
            // SetMusic defaults allowFadeOut to true and passes it to Stop.
            allow_fade: true,
        }
    }

    /// Priority (defaults to `Normal` for non-sound-effect requests).
    pub fn priority(&self) -> SoundPriority {
        match self {
            AudioRequest::PlaySfx { priority, .. } => *priority,
            _ => SoundPriority::Normal,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bus_indices_are_unique() {
        let mut seen = [false; 4];
        for bus in Bus::ALL {
            assert!(!seen[bus.index()], "duplicate index for {bus:?}");
            seen[bus.index()] = true;
        }
    }

    #[test]
    fn priority_ordering() {
        assert!(SoundPriority::Critical > SoundPriority::High);
        assert!(SoundPriority::High > SoundPriority::Normal);
        assert!(SoundPriority::Normal > SoundPriority::Low);
    }

    /// Vanilla applies the user volume through VCAs
    /// (references/Celeste.exe.cs.d/Celeste/Audio.cs:70-92).
    #[test]
    fn music_volume_targets_the_music_vca() {
        assert_eq!(
            Bus::Music.volume_targets(),
            [VolumeTarget::Vca("vca:/music")]
        );
    }

    /// Vanilla writes **both** the gameplay and the UI VCA when the sfx volume
    /// changes (references/Celeste.exe.cs.d/Celeste/Audio.cs:86-92).
    #[test]
    fn sfx_volume_targets_both_gameplay_and_ui_vca() {
        assert_eq!(
            Bus::Sfx.volume_targets(),
            [
                VolumeTarget::Vca("vca:/gameplay_sfx"),
                VolumeTarget::Vca("vca:/ui_sfx"),
            ]
        );
    }

    /// Ui is an alias of the single SFX setting, not a second override source.
    // references/Celeste.exe.cs.d/Celeste/Settings.cs:43,45 `public int MusicVolume = 10;` / `public int SFXVolume = 10;`
    // references/Celeste.exe.cs.d/Celeste/Audio.cs:90-91 `VCAVolume("vca:/gameplay_sfx", value); VCAVolume("vca:/ui_sfx", value);`
    #[test]
    fn ui_aliases_the_sfx_setting_and_both_vca_targets() {
        assert_eq!(Bus::Ui.volume_bus(), Bus::Sfx);
        assert_eq!(Bus::Ui.volume_targets(), Bus::Sfx.volume_targets());
    }

    /// The pause buses are a separate concept and are never volume targets
    /// (references/Celeste.exe.cs.d/Celeste/Audio.cs:95-129).
    #[test]
    fn volume_targets_never_use_the_pause_buses() {
        for bus in Bus::ALL {
            for target in bus.volume_targets() {
                let path = target.path();
                assert!(
                    !matches!(
                        path,
                        "bus:/music" | "bus:/gameplay_sfx" | "bus:/music/stings" | "bus:/ui_sfx"
                    ),
                    "{bus:?} must not be routed through the pause bus {path}"
                );
            }
        }
    }

    /// The master bus is the only non-VCA target; vanilla has no master volume
    /// knob (references/Celeste.exe.cs.d/Celeste/Settings.cs:396-410).
    #[test]
    fn master_targets_the_master_bus() {
        assert_eq!(Bus::Master.volume_targets(), [VolumeTarget::Bus("bus:/")]);
    }

    /// SetMusic's default replacement stops with ALLOWFADEOUT
    /// (references/Celeste.exe.cs.d/Celeste/Audio.cs:595-605).
    #[test]
    fn play_music_defaults_to_allow_fade_out() {
        assert!(matches!(
            AudioRequest::play_music("event:/music/theme", 0.8),
            AudioRequest::PlayMusic {
                allow_fade: true,
                ..
            }
        ));
    }
}
