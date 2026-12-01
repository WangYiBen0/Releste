//! Mixing layer: bus volumes, priority preemption, playback-state voice accounting.
//!
//! This layer is **pure logic** and does not depend on FMOD, so it can be tested in any environment.
//! Real playback is the responsibility of the [`AudioBackend`] implementation.
//!
//! # Parity notes
//! - Every play request creates its **own** event instance; there is no
//!   same-frame deduplication (references/Celeste.exe.cs.d/Celeste/Audio.cs:242-251).
//! - The per-instance volume is the request's own volume; the category and master
//!   volume live on the FMOD bus / VCA side
//!   (references/Celeste.exe.cs.d/Celeste/Audio.cs:70-92,
//!   references/Celeste.exe.cs.d/Celeste/Audio.cs:525-538).
//! - Voices are dropped when the backend reports the instance is no longer
//!   playing (PLAYING / STARTING are the active states,
//!   references/Celeste.exe.cs.d/Celeste/Audio.cs:476-486).

use std::collections::{HashMap, HashSet};

use crate::command::{AudioRequest, Bus, SoundHandle, SoundPriority};
use crate::AudioError;

/// .NET OrdinalIgnoreCase uses invariant simple uppercase mappings, not full
/// case folding. Iterate over scalar values so supplementary-plane simple case
/// pairs work too, without allocating or changing the number of characters.
fn ordinal_ignore_case_eq(left: &str, right: &str) -> bool {
    left.chars()
        .map(ordinal_simple_uppercase)
        .eq(right.chars().map(ordinal_simple_uppercase))
}

/// Rust exposes full uppercase mappings. Keep one-scalar mappings, use the
/// Unicode simple mappings for the 27 Greek characters whose full form expands,
/// and leave other expansions unchanged. In particular, sharp s never equals
/// "SS" and ligatures never expand into multiple comparisons.
// UnicodeData.txt field 12 and unconditional SpecialCasing.txt mappings.
fn ordinal_simple_uppercase(c: char) -> char {
    match c {
        '\u{1f80}' => '\u{1f88}',
        '\u{1f81}' => '\u{1f89}',
        '\u{1f82}' => '\u{1f8a}',
        '\u{1f83}' => '\u{1f8b}',
        '\u{1f84}' => '\u{1f8c}',
        '\u{1f85}' => '\u{1f8d}',
        '\u{1f86}' => '\u{1f8e}',
        '\u{1f87}' => '\u{1f8f}',
        '\u{1f90}' => '\u{1f98}',
        '\u{1f91}' => '\u{1f99}',
        '\u{1f92}' => '\u{1f9a}',
        '\u{1f93}' => '\u{1f9b}',
        '\u{1f94}' => '\u{1f9c}',
        '\u{1f95}' => '\u{1f9d}',
        '\u{1f96}' => '\u{1f9e}',
        '\u{1f97}' => '\u{1f9f}',
        '\u{1fa0}' => '\u{1fa8}',
        '\u{1fa1}' => '\u{1fa9}',
        '\u{1fa2}' => '\u{1faa}',
        '\u{1fa3}' => '\u{1fab}',
        '\u{1fa4}' => '\u{1fac}',
        '\u{1fa5}' => '\u{1fad}',
        '\u{1fa6}' => '\u{1fae}',
        '\u{1fa7}' => '\u{1faf}',
        '\u{1fb3}' => '\u{1fbc}',
        '\u{1fc3}' => '\u{1fcc}',
        '\u{1ff3}' => '\u{1ffc}',
        _ => {
            let mut uppercase = c.to_uppercase();
            let first = uppercase.next().unwrap_or(c);
            if uppercase.next().is_none() {
                first
            } else {
                c
            }
        }
    }
}

/// Default cap on simultaneously playing sound effects (beyond it, preemption by priority kicks in).
pub const DEFAULT_SFX_VOICES: usize = 32;

/// Audio backend.
///
/// Isolates FMOD behind a trait so the mixing logic can be tested independently.
pub trait AudioBackend: Send {
    /// Plays an event and returns a handle.
    fn play(&mut self, event: &str, volume: f32, pitch: f32) -> Result<u64, AudioError>;

    /// Stops one handle.
    fn stop(&mut self, handle: u64);

    /// Stops all sounds.
    fn stop_all(&mut self);

    /// Sets a bus volume.
    fn set_bus_volume(&mut self, bus: Bus, volume: f32);

    /// Advances backend scheduling and reclaims completed voices.
    fn update(&mut self) -> Result<(), AudioError> {
        Ok(())
    }

    /// Whether the handle is still playing.
    ///
    /// Vanilla asks FMOD for the playback state and treats `PLAYING` and
    /// `STARTING` as active
    /// (references/Celeste.exe.cs.d/Celeste/Audio.cs:476-486). A backend that
    /// cannot answer keeps the default and reports the handle as still playing.
    fn is_playing(&mut self, _handle: u64) -> bool {
        true
    }

    /// Stops one handle, optionally allowing the sound to fade out.
    ///
    /// Vanilla selects `STOP_MODE.ALLOWFADEOUT` versus `STOP_MODE.IMMEDIATE`
    /// (references/Celeste.exe.cs.d/Celeste/Audio.cs:397-401). The default
    /// implementation forwards to [`AudioBackend::stop`].
    fn stop_with(&mut self, handle: u64, _fade: bool) {
        self.stop(handle);
    }

    /// Backend name.
    fn name(&self) -> &'static str;
}

/// Observable state of the silent backend.
#[derive(Debug, Default)]
pub struct NullState {
    /// Play requests received (for diagnostics / test assertions).
    pub played: Vec<String>,
    /// Volume of every play request, in request order.
    pub played_volumes: Vec<f32>,
    /// Number of times `stop_all` was received.
    pub stops: usize,
    /// Individual stops, with the fade decision that was requested.
    pub stopped: Vec<StoppedSound>,
    /// Record of bus volume settings.
    pub volumes: HashMap<Bus, f32>,
    /// Number of update calls received.
    pub updates: usize,
    /// Handles that are still playing.
    playing: HashSet<u64>,
    /// Next handle.
    next: u64,
}

/// A recorded stop, including the fade decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoppedSound {
    /// The stopped handle.
    pub handle: u64,
    /// Whether a fade-out was requested (`true`) or an immediate stop (`false`).
    pub fade: bool,
}

/// Silent backend: records calls but makes no sound.
///
/// For headless tests and environments without FMOD. State is shared through
/// [`NullBackend::state`] to make assertions easy.
///
/// # Liveness rule
/// This deterministic test backend keeps a handle playing until explicit stop.
/// The native Studio backend additionally reclaims naturally STOPPED instances;
/// this simplified liveness rule is intentional, not an FMOD parity claim.
#[derive(Debug, Clone, Default)]
pub struct NullBackend {
    state: std::sync::Arc<std::sync::Mutex<NullState>>,
}

impl NullBackend {
    /// Creates a new one.
    pub fn new() -> Self {
        Self::default()
    }

    /// Shared state handle (tests can keep observing after the `Mixer` takes ownership of the backend).
    pub fn state(&self) -> std::sync::Arc<std::sync::Mutex<NullState>> {
        std::sync::Arc::clone(&self.state)
    }
}

impl AudioBackend for NullBackend {
    fn play(&mut self, event: &str, volume: f32, _pitch: f32) -> Result<u64, AudioError> {
        let mut s = self.state.lock().expect("null backend state poisoned");
        s.next += 1;
        let handle = s.next;
        s.played.push(event.to_string());
        s.played_volumes.push(volume);
        s.playing.insert(handle);
        Ok(handle)
    }

    fn stop(&mut self, handle: u64) {
        // A plain stop is a fade-out stop, like vanilla's default
        // `allowFadeOut = true` (references/Celeste.exe.cs.d/Celeste/Audio.cs:397-401).
        self.stop_with(handle, true);
    }

    fn stop_all(&mut self) {
        let mut s = self.state.lock().expect("null backend state poisoned");
        s.stops += 1;
        s.played.clear();
        s.played_volumes.clear();
        s.playing.clear();
    }

    fn set_bus_volume(&mut self, bus: Bus, volume: f32) {
        let mut s = self.state.lock().expect("null backend state poisoned");
        s.volumes.insert(bus, volume);
    }

    fn update(&mut self) -> Result<(), AudioError> {
        let mut s = self.state.lock().expect("null backend state poisoned");
        s.updates += 1;
        Ok(())
    }

    fn is_playing(&mut self, handle: u64) -> bool {
        let s = self.state.lock().expect("null backend state poisoned");
        s.playing.contains(&handle)
    }

    fn stop_with(&mut self, handle: u64, fade: bool) {
        let mut s = self.state.lock().expect("null backend state poisoned");
        s.playing.remove(&handle);
        s.stopped.push(StoppedSound { handle, fade });
    }

    fn name(&self) -> &'static str {
        "null"
    }
}

/// A sound effect that is currently playing.
#[derive(Debug, Clone, Copy)]
struct Voice {
    handle: u64,
    priority: SoundPriority,
    /// Frame number when it was submitted (low priorities can be preempted).
    started_frame: u64,
}

/// Mixing statistics.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MixerStats {
    /// Number of times playback actually happened.
    pub played: usize,
    /// Number of times a voice was preempted by priority.
    pub preempted: usize,
    /// Number of times a request was dropped because channels ran out.
    pub dropped: usize,
    /// Number of currently active sound effects.
    pub active: usize,
}

/// Mixer.
pub struct Mixer {
    backend: Box<dyn AudioBackend>,
    /// Per-bus volumes (already applied on the FMOD bus / VCA side).
    volumes: [f32; 4],
    /// Current frame number.
    frame: u64,
    /// Active sound effects.
    voices: Vec<Voice>,
    /// Sound effect channel cap.
    max_voices: usize,
    /// Current music handle.
    music: Option<u64>,
    /// Current music event path, used for vanilla's same-path no-op.
    music_event: Option<String>,
    /// Current ambience handle.
    ambience: Option<u64>,
    /// Current ambience event path, used for vanilla's same-path no-op.
    ambience_event: Option<String>,
    stats: MixerStats,
}

impl Mixer {
    /// Creates with the given backend.
    pub fn new(backend: Box<dyn AudioBackend>) -> Self {
        let mut mixer = Mixer {
            backend,
            volumes: [1.0; 4],
            frame: 0,
            voices: Vec::new(),
            max_voices: DEFAULT_SFX_VOICES,
            music: None,
            music_event: None,
            ambience: None,
            ambience_event: None,
            stats: MixerStats::default(),
        };
        // Ui aliases Sfx, so initialize each independent settings source once.
        for bus in [Bus::Master, Bus::Music, Bus::Sfx] {
            mixer.backend.set_bus_volume(bus, 1.0);
        }
        mixer
    }

    /// Sets the sound effect channel cap.
    pub fn with_max_voices(mut self, max: usize) -> Self {
        self.max_voices = max.max(1);
        self
    }

    /// The backend (mutable).
    pub fn backend_mut(&mut self) -> &mut dyn AudioBackend {
        self.backend.as_mut()
    }

    /// Backend name.
    pub fn backend_name(&self) -> &'static str {
        self.backend.name()
    }

    /// Statistics.
    pub fn stats(&self) -> &MixerStats {
        &self.stats
    }

    /// Current volume of a bus.
    pub fn bus_volume(&self, bus: Bus) -> f32 {
        self.volumes[bus.volume_bus().index()]
    }

    /// Submits one request.
    pub fn submit(&mut self, req: AudioRequest) -> Result<SoundHandle, AudioError> {
        match req {
            AudioRequest::PlaySfx {
                event,
                volume,
                priority,
                pitch,
            } => self.play_sfx(&event, volume, priority, pitch),

            AudioRequest::PlayMusic {
                event,
                volume,
                allow_fade,
            } => {
                // An equivalent current path is a no-op, including its handle,
                // instance volume, playback position, and fade state.
                // references/Celeste.exe.cs.d/Celeste/Audio.cs:603 `else if (!CurrentMusic.Equals(path, StringComparison.OrdinalIgnoreCase))`
                if let (Some(handle), Some(current)) = (self.music, self.music_event.as_deref()) {
                    if ordinal_ignore_case_eq(current, &event) {
                        return Ok(SoundHandle(handle));
                    }
                }

                // A different path stops the previous track first and forwards
                // vanilla's binary fade decision through the backend boundary.
                // references/Celeste.exe.cs.d/Celeste/Audio.cs:605-609 `Stop(currentMusicEvent, allowFadeOut);`
                self.music_event = None;
                if let Some(old) = self.music.take() {
                    self.backend.stop_with(old, allow_fade);
                }
                let handle = self.backend.play(&event, volume.clamp(0.0, 1.0), 1.0)?;
                self.music = Some(handle);
                self.music_event = Some(event);
                self.stats.played += 1;
                Ok(SoundHandle(handle))
            }

            AudioRequest::StopMusic { allow_fade } => {
                self.music_event = None;
                if let Some(h) = self.music.take() {
                    // references/Celeste.exe.cs.d/Celeste/Audio.cs:401 `instance.stop((!allowFadeOut) ? STOP_MODE.IMMEDIATE : STOP_MODE.ALLOWFADEOUT);`
                    self.backend.stop_with(h, allow_fade);
                }
                Ok(SoundHandle(0))
            }

            AudioRequest::PlayAmbience { event, volume } => {
                // references/Celeste.exe.cs.d/Celeste/Audio.cs:625 `else if (!GetEventName(currentAmbientEvent).Equals(path, StringComparison.OrdinalIgnoreCase))`
                if let (Some(handle), Some(current)) =
                    (self.ambience, self.ambience_event.as_deref())
                {
                    if ordinal_ignore_case_eq(current, &event) {
                        return Ok(SoundHandle(handle));
                    }
                }

                // Vanilla's replacement uses Stop's default allowFadeOut=true.
                // references/Celeste.exe.cs.d/Celeste/Audio.cs:627-631 `Stop(currentAmbientEvent);`
                self.ambience_event = None;
                if let Some(old) = self.ambience.take() {
                    self.backend.stop(old);
                }
                let handle = self.backend.play(&event, volume.clamp(0.0, 1.0), 1.0)?;
                self.ambience = Some(handle);
                self.ambience_event = Some(event);
                self.stats.played += 1;
                Ok(SoundHandle(handle))
            }

            AudioRequest::StopAmbience { allow_fade } => {
                self.ambience_event = None;
                if let Some(h) = self.ambience.take() {
                    // references/Celeste.exe.cs.d/Celeste/Audio.cs:401 `instance.stop((!allowFadeOut) ? STOP_MODE.IMMEDIATE : STOP_MODE.ALLOWFADEOUT);`
                    self.backend.stop_with(h, allow_fade);
                }
                Ok(SoundHandle(0))
            }

            AudioRequest::SetBusVolume { bus, volume } => {
                let v = volume.clamp(0.0, 1.0);
                let settings_bus = bus.volume_bus();
                self.volumes[settings_bus.index()] = v;
                self.backend.set_bus_volume(settings_bus, v);
                Ok(SoundHandle(0))
            }

            AudioRequest::StopAll => {
                self.backend.stop_all();
                self.voices.clear();
                self.music = None;
                self.music_event = None;
                self.ambience = None;
                self.ambience_event = None;
                Ok(SoundHandle(0))
            }
        }
    }

    /// Plays a sound effect.
    ///
    /// Every request creates its own instance: vanilla's `Audio.Play` creates
    /// and starts an independent instance per call
    /// (references/Celeste.exe.cs.d/Celeste/Audio.cs:242-251), so there is no
    /// same-frame deduplication here.
    fn play_sfx(
        &mut self,
        event: &str,
        volume: f32,
        priority: SoundPriority,
        pitch: f32,
    ) -> Result<SoundHandle, AudioError> {
        // Not enough channels -> try to preempt the lowest priority.
        if self.voices.len() >= self.max_voices {
            let weakest = self
                .voices
                .iter()
                .enumerate()
                .min_by_key(|(_, v)| (v.priority, v.started_frame))
                .map(|(i, v)| (i, v.priority, v.handle));

            match weakest {
                Some((idx, weakest_priority, handle)) if priority > weakest_priority => {
                    self.backend.stop(handle);
                    self.voices.swap_remove(idx);
                    self.stats.preempted += 1;
                }
                _ => {
                    self.stats.dropped += 1;
                    return Ok(SoundHandle(0));
                }
            }
        }

        // The instance volume is the request's own volume. The category and
        // master volume are applied on the FMOD bus / VCA side
        // (references/Celeste.exe.cs.d/Celeste/Audio.cs:70-92,
        // references/Celeste.exe.cs.d/Celeste/Audio.cs:525-538), so they must
        // not be multiplied in here as well.
        let handle = self.backend.play(event, volume.clamp(0.0, 1.0), pitch)?;
        self.voices.push(Voice {
            handle,
            priority,
            started_frame: self.frame,
        });
        self.stats.played += 1;
        Ok(SoundHandle(handle))
    }

    /// Advances one frame: reclaims the voices the backend reports as finished.
    pub fn tick(&mut self) {
        if let Err(error) = self.backend.update() {
            tracing::warn!(%error, "audio backend update failed");
        }
        self.frame += 1;

        // Vanilla asks FMOD for the playback state and treats PLAYING / STARTING
        // as active (references/Celeste.exe.cs.d/Celeste/Audio.cs:476-486).
        // A voice therefore lives exactly as long as the backend says it does.
        let handles: Vec<u64> = self.voices.iter().map(|voice| voice.handle).collect();
        let mut finished = HashSet::new();
        for handle in handles {
            if !self.backend.is_playing(handle) {
                finished.insert(handle);
            }
        }
        if !finished.is_empty() {
            self.voices
                .retain(|voice| !finished.contains(&voice.handle));
        }

        // The music and the ambience are single long-lived instances; forget
        // them once the backend says they are no longer playing.
        if let Some(handle) = self.music {
            if !self.backend.is_playing(handle) {
                self.music = None;
                self.music_event = None;
            }
        }
        if let Some(handle) = self.ambience {
            if !self.backend.is_playing(handle) {
                self.ambience = None;
                self.ambience_event = None;
            }
        }

        self.stats.active = self.voices.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Test fixture: a Mixer plus observable backend state.
    struct Fixture {
        mixer: Mixer,
        state: Arc<Mutex<NullState>>,
    }

    impl Fixture {
        fn new(max_voices: usize) -> Self {
            let backend = NullBackend::new();
            let state = backend.state();
            Fixture {
                mixer: Mixer::new(Box::new(backend)).with_max_voices(max_voices),
                state,
            }
        }

        fn played(&self) -> Vec<String> {
            self.state.lock().unwrap().played.clone()
        }

        fn played_volumes(&self) -> Vec<f32> {
            self.state.lock().unwrap().played_volumes.clone()
        }

        fn stops(&self) -> usize {
            self.state.lock().unwrap().stops
        }

        fn stopped(&self) -> Vec<StoppedSound> {
            self.state.lock().unwrap().stopped.clone()
        }

        fn volumes(&self) -> HashMap<Bus, f32> {
            self.state.lock().unwrap().volumes.clone()
        }
    }

    fn fixture() -> Fixture {
        Fixture::new(DEFAULT_SFX_VOICES)
    }

    #[test]
    fn ordinal_comparison_uses_non_ascii_simple_uppercase() {
        for (left, right) in [
            ("event:/music/caf\u{e9}", "EVENT:/MUSIC/CAF\u{c9}"),
            ("\u{1f80}", "\u{1f88}"),
            ("\u{3c2}", "\u{3a3}"),
            ("\u{10428}", "\u{10400}"),
        ] {
            assert!(
                ordinal_ignore_case_eq(left, right),
                "{left:?} must ordinal-case-equal {right:?}"
            );
        }
    }

    #[test]
    fn ordinal_comparison_does_not_full_case_fold() {
        for (left, right) in [
            ("\u{df}", "SS"),
            ("\u{df}", "\u{1e9e}"),
            ("\u{390}", "\u{399}\u{308}\u{301}"),
            ("\u{fb00}", "FF"),
            ("\u{212a}", "K"),
        ] {
            assert!(
                !ordinal_ignore_case_eq(left, right),
                "{left:?} must not full-case-fold to {right:?}"
            );
        }
    }

    #[test]
    fn plays_sfx() {
        let mut f = fixture();
        f.mixer
            .submit(AudioRequest::play_sfx(
                "event:/sfx/jump",
                1.0,
                SoundPriority::Normal,
            ))
            .unwrap();
        assert_eq!(f.mixer.stats().played, 1);
        assert_eq!(f.played(), vec!["event:/sfx/jump"]);
    }

    /// Vanilla creates and starts an independent instance per `Audio.Play`
    /// call (references/Celeste.exe.cs.d/Celeste/Audio.cs:242-251), so two
    /// requests for the same event in one frame must both play.
    #[test]
    fn same_event_twice_in_one_frame_creates_two_instances() {
        let mut f = fixture();
        let req = AudioRequest::play_sfx("event:/sfx/step", 1.0, SoundPriority::Low);
        f.mixer.submit(req.clone()).unwrap();
        f.mixer.submit(req.clone()).unwrap();
        f.mixer.submit(req).unwrap();
        assert_eq!(f.mixer.stats().played, 3);
        assert_eq!(f.played().len(), 3);
        assert_eq!(
            f.played(),
            vec![
                "event:/sfx/step".to_string(),
                "event:/sfx/step".to_string(),
                "event:/sfx/step".to_string()
            ]
        );
    }

    #[test]
    fn different_events_are_not_deduped() {
        let mut f = fixture();
        f.mixer
            .submit(AudioRequest::play_sfx("a", 1.0, SoundPriority::Normal))
            .unwrap();
        f.mixer
            .submit(AudioRequest::play_sfx("b", 1.0, SoundPriority::Normal))
            .unwrap();
        assert_eq!(f.mixer.stats().played, 2);
    }

    #[test]
    fn priority_preempts_weakest_voice() {
        let mut f = Fixture::new(2);
        f.mixer
            .submit(AudioRequest::play_sfx("low1", 1.0, SoundPriority::Low))
            .unwrap();
        f.mixer
            .submit(AudioRequest::play_sfx("low2", 1.0, SoundPriority::Low))
            .unwrap();
        // Channels are full, so the high priority should preempt
        f.mixer
            .submit(AudioRequest::play_sfx("crit", 1.0, SoundPriority::Critical))
            .unwrap();
        assert_eq!(f.mixer.stats().preempted, 1);
        assert!(f.played().contains(&"crit".to_string()));
    }

    #[test]
    fn low_priority_is_dropped_when_full() {
        let mut f = Fixture::new(1);
        f.mixer
            .submit(AudioRequest::play_sfx(
                "critical",
                1.0,
                SoundPriority::Critical,
            ))
            .unwrap();
        f.mixer
            .submit(AudioRequest::play_sfx("weak", 1.0, SoundPriority::Low))
            .unwrap();
        assert_eq!(f.mixer.stats().dropped, 1);
        assert!(!f.played().contains(&"weak".to_string()));
    }

    #[test]
    fn bus_volume_scales_output() {
        let mut f = fixture();
        f.mixer
            .submit(AudioRequest::SetBusVolume {
                bus: Bus::Master,
                volume: 0.5,
            })
            .unwrap();
        assert_eq!(f.mixer.bus_volume(Bus::Master), 0.5);
        assert_eq!(f.volumes().get(&Bus::Master), Some(&0.5));
    }

    /// The category and master volume live on the FMOD bus / VCA side
    /// (references/Celeste.exe.cs.d/Celeste/Audio.cs:70-92,
    /// references/Celeste.exe.cs.d/Celeste/Audio.cs:525-538), so the instance
    /// volume must be the request's own volume.
    #[test]
    fn instance_volume_is_not_multiplied_by_master_or_category() {
        let mut f = fixture();
        f.mixer
            .submit(AudioRequest::SetBusVolume {
                bus: Bus::Master,
                volume: 0.5,
            })
            .unwrap();
        f.mixer
            .submit(AudioRequest::SetBusVolume {
                bus: Bus::Sfx,
                volume: 0.25,
            })
            .unwrap();
        f.mixer
            .submit(AudioRequest::play_sfx("a", 0.8, SoundPriority::Normal))
            .unwrap();
        f.mixer.submit(AudioRequest::play_music("m", 0.6)).unwrap();
        assert_eq!(f.played_volumes(), vec![0.8, 0.6]);
    }

    /// Vanilla applies the user volume per category through the VCAs
    /// (references/Celeste.exe.cs.d/Celeste/Audio.cs:70-92); the mixer only
    /// forwards the value to the backend.
    #[test]
    fn bus_volume_is_forwarded_to_the_backend() {
        let mut f = fixture();
        f.mixer
            .submit(AudioRequest::SetBusVolume {
                bus: Bus::Sfx,
                volume: 0.4,
            })
            .unwrap();
        assert_eq!(f.volumes().get(&Bus::Sfx), Some(&0.4));
    }

    /// Ui writes the one SFX setting and never reaches the backend as an
    /// independent bus that could overwrite the same VCAs later.
    // references/Celeste.exe.cs.d/Celeste/Settings.cs:45 `public int SFXVolume = 10;`
    // references/Celeste.exe.cs.d/Celeste/Audio.cs:90-91 `VCAVolume("vca:/gameplay_sfx", value); VCAVolume("vca:/ui_sfx", value);`
    #[test]
    fn ui_and_sfx_share_one_volume_and_one_backend_route() {
        let mut f = fixture();
        assert!(!f.volumes().contains_key(&Bus::Ui));
        for (bus, volume) in [(Bus::Sfx, 0.4), (Bus::Ui, 0.25)] {
            f.mixer
                .submit(AudioRequest::SetBusVolume { bus, volume })
                .unwrap();
        }
        assert_eq!(f.mixer.bus_volume(Bus::Sfx), 0.25);
        assert_eq!(f.mixer.bus_volume(Bus::Ui), 0.25);
        assert_eq!(f.volumes().get(&Bus::Sfx), Some(&0.25));
        assert!(!f.volumes().contains_key(&Bus::Ui));
    }

    /// SetMusic returns without touching the current instance when paths are
    /// ordinally case-equivalent (references/Celeste.exe.cs.d/Celeste/Audio.cs:603).
    #[test]
    fn same_music_path_is_a_true_no_op() {
        let mut f = fixture();
        let first = f
            .mixer
            .submit(AudioRequest::play_music("event:/music/theme", 0.4))
            .unwrap();
        let second = f
            .mixer
            .submit(AudioRequest::PlayMusic {
                event: "EVENT:/MUSIC/THEME".into(),
                volume: 0.9,
                allow_fade: false,
            })
            .unwrap();
        assert_eq!(second, first);
        assert_eq!(f.mixer.stats().played, 1);
        assert_eq!(f.played(), vec!["event:/music/theme"]);
        assert_eq!(f.played_volumes(), vec![0.4]);
        assert!(f.stopped().is_empty());
    }

    /// SetAmbience has the same case-insensitive no-op guard
    /// (references/Celeste.exe.cs.d/Celeste/Audio.cs:625).
    #[test]
    fn same_ambience_path_is_a_true_no_op() {
        let mut f = fixture();
        let first = f
            .mixer
            .submit(AudioRequest::PlayAmbience {
                event: "event:/ambience/wind".into(),
                volume: 0.4,
            })
            .unwrap();
        let second = f
            .mixer
            .submit(AudioRequest::PlayAmbience {
                event: "EVENT:/AMBIENCE/WIND".into(),
                volume: 0.9,
            })
            .unwrap();
        assert_eq!(second, first);
        assert_eq!(f.mixer.stats().played, 1);
        assert_eq!(f.played(), vec!["event:/ambience/wind"]);
        assert_eq!(f.played_volumes(), vec![0.4]);
        assert!(f.stopped().is_empty());
    }

    /// Non-ASCII paths use the same OrdinalIgnoreCase no-op guards as vanilla
    /// (references/Celeste.exe.cs.d/Celeste/Audio.cs:603,625).
    #[test]
    fn same_non_ascii_music_and_ambience_paths_are_true_no_ops() {
        let mut f = fixture();
        let music = f
            .mixer
            .submit(AudioRequest::play_music("event:/music/caf\u{e9}", 0.4))
            .unwrap();
        let same_music = f
            .mixer
            .submit(AudioRequest::PlayMusic {
                event: "EVENT:/MUSIC/CAF\u{c9}".into(),
                volume: 0.9,
                allow_fade: false,
            })
            .unwrap();
        let ambience = f
            .mixer
            .submit(AudioRequest::PlayAmbience {
                event: "event:/ambience/\u{1f80}".into(),
                volume: 0.5,
            })
            .unwrap();
        let same_ambience = f
            .mixer
            .submit(AudioRequest::PlayAmbience {
                event: "EVENT:/AMBIENCE/\u{1f88}".into(),
                volume: 0.9,
            })
            .unwrap();

        assert_eq!(same_music, music);
        assert_eq!(same_ambience, ambience);
        assert_eq!(f.mixer.stats().played, 2);
        assert_eq!(
            f.played(),
            vec!["event:/music/caf\u{e9}", "event:/ambience/\u{1f80}"]
        );
        assert_eq!(f.played_volumes(), vec![0.4, 0.5]);
        assert!(f.stopped().is_empty());
    }

    #[test]
    fn music_replaces_previous() {
        let mut f = fixture();
        f.mixer
            .submit(AudioRequest::play_music("track_a", 1.0))
            .unwrap();
        f.mixer
            .submit(AudioRequest::play_music("track_b", 1.0))
            .unwrap();
        assert_eq!(f.mixer.stats().played, 2);
        assert_eq!(f.played(), vec!["track_a", "track_b"]);
    }

    #[test]
    fn stop_all_clears_everything() {
        let mut f = fixture();
        f.mixer
            .submit(AudioRequest::play_sfx("a", 1.0, SoundPriority::Normal))
            .unwrap();
        f.mixer.submit(AudioRequest::play_music("m", 1.0)).unwrap();
        f.mixer.submit(AudioRequest::StopAll).unwrap();
        assert_eq!(f.stops(), 1);
        assert!(f.played().is_empty());
    }

    #[test]
    fn volume_is_clamped() {
        let mut f = fixture();
        f.mixer
            .submit(AudioRequest::SetBusVolume {
                bus: Bus::Sfx,
                volume: 5.0,
            })
            .unwrap();
        assert_eq!(f.mixer.bus_volume(Bus::Sfx), 1.0);
        f.mixer
            .submit(AudioRequest::SetBusVolume {
                bus: Bus::Sfx,
                volume: -3.0,
            })
            .unwrap();
        assert_eq!(f.mixer.bus_volume(Bus::Sfx), 0.0);
    }

    /// A voice stays active exactly as long as the backend says it plays
    /// (references/Celeste.exe.cs.d/Celeste/Audio.cs:476-486).
    #[test]
    fn voice_stays_active_while_the_backend_plays_it() {
        let mut f = fixture();
        f.mixer
            .submit(AudioRequest::play_sfx("a", 1.0, SoundPriority::Normal))
            .unwrap();
        for _ in 0..20 {
            f.mixer.tick();
            assert_eq!(f.mixer.stats().active, 1);
        }
    }

    /// Once the backend reports the instance as stopped, the mixer drops the
    /// voice (references/Celeste.exe.cs.d/Celeste/Audio.cs:476-486).
    #[test]
    fn voice_is_dropped_when_the_backend_stops_it() {
        let mut f = fixture();
        f.mixer
            .submit(AudioRequest::play_sfx("a", 1.0, SoundPriority::Normal))
            .unwrap();
        f.mixer.tick();
        assert_eq!(f.mixer.stats().active, 1);
        // The null backend drops a handle once it is stopped.
        f.mixer.backend_mut().stop(1);
        f.mixer.tick();
        assert_eq!(f.mixer.stats().active, 0);
    }

    /// The boolean selects FMOD's binary stop mode; it is not a duration
    /// (references/Celeste.exe.cs.d/Celeste/Audio.cs:397-401).
    #[test]
    fn stop_music_without_fade_stops_immediately() {
        let mut f = fixture();
        f.mixer
            .submit(AudioRequest::play_music("track", 1.0))
            .unwrap();
        f.mixer
            .submit(AudioRequest::StopMusic { allow_fade: false })
            .unwrap();
        let stopped = f.stopped();
        assert_eq!(stopped.len(), 1);
        assert!(!stopped[0].fade, "false must select IMMEDIATE");
    }

    #[test]
    fn stop_music_with_fade_fades_out() {
        let mut f = fixture();
        f.mixer
            .submit(AudioRequest::play_music("track", 1.0))
            .unwrap();
        f.mixer
            .submit(AudioRequest::StopMusic { allow_fade: true })
            .unwrap();
        let stopped = f.stopped();
        assert_eq!(stopped.len(), 1);
        assert!(stopped[0].fade, "true must select ALLOWFADEOUT");
    }

    #[test]
    fn stop_ambience_honours_the_fade_decision() {
        let mut f = fixture();
        f.mixer
            .submit(AudioRequest::PlayAmbience {
                event: "amb".into(),
                volume: 1.0,
            })
            .unwrap();
        f.mixer
            .submit(AudioRequest::StopAmbience { allow_fade: false })
            .unwrap();
        f.mixer
            .submit(AudioRequest::PlayAmbience {
                event: "amb".into(),
                volume: 1.0,
            })
            .unwrap();
        f.mixer
            .submit(AudioRequest::StopAmbience { allow_fade: true })
            .unwrap();
        let stopped = f.stopped();
        assert_eq!(stopped.len(), 2);
        assert!(!stopped[0].fade);
        assert!(stopped[1].fade);
    }

    /// Replacing the music propagates the fade decision
    /// (references/Celeste.exe.cs.d/Celeste/Audio.cs:595-605).
    #[test]
    fn replacing_music_propagates_the_fade_decision() {
        let mut f = fixture();
        f.mixer
            .submit(AudioRequest::play_music("track_a", 1.0))
            .unwrap();
        f.mixer
            .submit(AudioRequest::PlayMusic {
                event: "track_b".into(),
                volume: 1.0,
                allow_fade: false,
            })
            .unwrap();
        let stopped = f.stopped();
        assert_eq!(stopped.len(), 1);
        assert!(
            !stopped[0].fade,
            "false must stop the old track with IMMEDIATE"
        );

        let mut f = fixture();
        f.mixer
            .submit(AudioRequest::play_music("track_a", 1.0))
            .unwrap();
        f.mixer
            .submit(AudioRequest::PlayMusic {
                event: "track_b".into(),
                volume: 1.0,
                allow_fade: true,
            })
            .unwrap();
        let stopped = f.stopped();
        assert_eq!(stopped.len(), 1);
        assert!(
            stopped[0].fade,
            "true must stop the old track with ALLOWFADEOUT"
        );
    }
}
