//! The real FMOD Studio bindings (the `fmod` feature).
//!
//! # Why a hand-written dlopen binding
//! AGENTS.md 4.7 requires that FMOD binaries are **not vendored** and that the user
//! supplies the shared library. So this uses `libloading` to resolve symbols at runtime
//! and has no link-time dependency.
//!
//! # Headerversion
//! `FMOD_Studio_System_Create` validates the `FMOD_STUDIO_VERSION` passed in and
//! returns an error on a mismatch. Different FMOD releases use different numbers, so
//! this **tries several known versions in order** and records the one actually
//! accepted, rather than hard-coding a single value.
//!
//! Measured: the vanilla Celeste `lib64/libfmodstudio.so.10` accepts `0x00011014`.

use std::collections::HashMap;
use std::ffi::{CString, c_char, c_int, c_uint, c_void};
use std::path::{Path, PathBuf};

use libloading::Library;

use crate::command::VolumeTarget;
use crate::{AudioBackend, AudioError, Bus};

/// Known FMOD Studio headerversion candidates, tried newest to oldest.
pub const KNOWN_HEADER_VERSIONS: &[u32] = &[
    0x0002_0300, // 2.03
    0x0002_0200, // 2.02
    0x0002_0100, // 2.01
    0x0002_0000, // 2.00
    0x0001_1014, // 1.10.14 (measured with the vanilla Celeste library)
    0x0001_1000,
];

/// Common values of FMOD_RESULT.
pub const FMOD_OK: c_int = 0;

/// `FMOD_STUDIO_PLAYBACK_STATE` values, in enum order:
/// `PLAYING = 0, SUSTAINING = 1, STOPPED = 2, STARTING = 3, STOPPING = 4`
/// (references/Celeste.exe.cs.d/FMOD/Studio/PLAYBACK_STATE.cs:3-9).
const PLAYBACK_STATE_PLAYING: c_int = 0;
pub(crate) const PLAYBACK_STATE_STOPPED: c_int = 2;
const PLAYBACK_STATE_STARTING: c_int = 3;

/// Whether a raw `FMOD_STUDIO_PLAYBACK_STATE` counts as active.
///
/// Vanilla `Audio.IsPlaying` returns true only for `PLAYING` and `STARTING`
/// (references/Celeste.exe.cs.d/Celeste/Audio.cs:476-486
/// `state == PLAYBACK_STATE.PLAYING || state == PLAYBACK_STATE.STARTING`).
/// A6: the first decode treated `1` as STARTING, but `1` is `SUSTAINING`
/// (a tail held by a sustained event), and the real `STARTING` is `3` -- so a
/// just-started event was forgotten as inactive and a sustaining one counted as active.
pub(crate) fn playback_state_active(state: c_int) -> bool {
    state == PLAYBACK_STATE_PLAYING || state == PLAYBACK_STATE_STARTING
}

/// Applies every target even when an earlier native operation fails.
///
/// Vanilla issues separate gameplay and UI VCA writes from the one SFX setting.
// references/Celeste.exe.cs.d/Celeste/Audio.cs:90-91 `VCAVolume("vca:/gameplay_sfx", value); VCAVolume("vca:/ui_sfx", value);`
fn apply_volume_targets(
    bus: Bus,
    volume: f32,
    mut apply: impl FnMut(VolumeTarget, f32) -> Result<(), AudioError>,
) -> Result<(), AudioError> {
    let mut failures = Vec::new();
    for &target in bus.volume_targets() {
        if let Err(error) = apply(target, volume) {
            tracing::warn!(
                ?bus,
                target = target.path(),
                %error,
                "failed to set FMOD volume target"
            );
            failures.push(format!("{}: {error}", target.path()));
        }
    }

    if failures.is_empty() {
        Ok(())
    } else {
        Err(AudioError::Init(failures.join("; ")))
    }
}

// -- FMOD C API signatures ------------------------------------------
//
// All `extern "C"`; handles are always raw pointers and FMOD manages their lifetime.
type StudioSystemCreateFn = unsafe extern "C" fn(*mut *mut c_void, c_uint) -> c_int;
type StudioSystemInitializeFn =
    unsafe extern "C" fn(*mut c_void, c_int, c_uint, c_uint, *mut c_void) -> c_int;
type StudioSystemReleaseFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type StudioSystemUpdateFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type StudioSystemLoadBankFileFn =
    unsafe extern "C" fn(*mut c_void, *const c_char, c_uint, *mut *mut c_void) -> c_int;
type StudioSystemGetEventFn =
    unsafe extern "C" fn(*mut c_void, *const c_char, *mut *mut c_void) -> c_int;
type BankGetEventCountFn = unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int;
type BankGetEventListFn =
    unsafe extern "C" fn(*mut c_void, *mut *mut c_void, c_int, *mut c_int) -> c_int;
type EventDescriptionGetPathFn =
    unsafe extern "C" fn(*mut c_void, *mut c_char, c_int, *mut c_int) -> c_int;
type EventDescriptionCreateInstanceFn =
    unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> c_int;
type EventInstanceStartFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type EventInstanceStopFn = unsafe extern "C" fn(*mut c_void, c_uint) -> c_int;
type EventInstanceReleaseFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type EventInstanceSetVolumeFn = unsafe extern "C" fn(*mut c_void, f32) -> c_int;
type EventInstanceSetPitchFn = unsafe extern "C" fn(*mut c_void, f32) -> c_int;
type EventInstanceGetPlaybackStateFn = unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int;
type StudioSystemGetBusFn =
    unsafe extern "C" fn(*mut c_void, *const c_char, *mut *mut c_void) -> c_int;
type BusSetVolumeFn = unsafe extern "C" fn(*mut c_void, f32) -> c_int;
type StudioSystemGetVcaFn =
    unsafe extern "C" fn(*mut c_void, *const c_char, *mut *mut c_void) -> c_int;
type VcaSetVolumeFn = unsafe extern "C" fn(*mut c_void, f32) -> c_int;

/// Resolved symbol table.
struct StudioApi {
    create: StudioSystemCreateFn,
    initialize: StudioSystemInitializeFn,
    release: StudioSystemReleaseFn,
    update: StudioSystemUpdateFn,
    load_bank_file: StudioSystemLoadBankFileFn,
    get_event: StudioSystemGetEventFn,
    bank_event_count: BankGetEventCountFn,
    bank_event_list: BankGetEventListFn,
    event_path: EventDescriptionGetPathFn,
    event_create_instance: EventDescriptionCreateInstanceFn,
    event_start: EventInstanceStartFn,
    event_stop: EventInstanceStopFn,
    event_release: EventInstanceReleaseFn,
    event_set_volume: EventInstanceSetVolumeFn,
    event_set_pitch: EventInstanceSetPitchFn,
    event_playback_state: EventInstanceGetPlaybackStateFn,
    get_bus: StudioSystemGetBusFn,
    bus_set_volume: BusSetVolumeFn,
    get_vca: StudioSystemGetVcaFn,
    vca_set_volume: VcaSetVolumeFn,
}

impl StudioApi {
    /// Resolves all symbols from the dynamic library.
    ///
    /// # Safety
    /// The caller must ensure `lib` is a genuine FMOD Studio library and outlives this
    /// struct. The returned function pointers are called with FMOD's header-file signatures.
    unsafe fn resolve(lib: &Library) -> Result<Self, AudioError> {
        // SAFETY: the caller guarantees `lib` is a genuine FMOD Studio library,
        // so resolving each documented symbol is sound.
        unsafe {
            /// Take a symbol and copy out the function pointer (sidestepping the lifetime bound).
            macro_rules! sym {
                ($ty:ty, $name:literal) => {{
                    let s: libloading::Symbol<$ty> =
                        lib.get(concat!($name, "\0").as_bytes()).map_err(|e| {
                            AudioError::FmodUnusable(format!("missing symbol {}: {e}", $name))
                        })?;
                    *s
                }};
            }

            Ok(StudioApi {
                create: sym!(StudioSystemCreateFn, "FMOD_Studio_System_Create"),
                initialize: sym!(StudioSystemInitializeFn, "FMOD_Studio_System_Initialize"),
                release: sym!(StudioSystemReleaseFn, "FMOD_Studio_System_Release"),
                update: sym!(StudioSystemUpdateFn, "FMOD_Studio_System_Update"),
                load_bank_file: sym!(
                    StudioSystemLoadBankFileFn,
                    "FMOD_Studio_System_LoadBankFile"
                ),
                get_event: sym!(StudioSystemGetEventFn, "FMOD_Studio_System_GetEvent"),
                bank_event_count: sym!(BankGetEventCountFn, "FMOD_Studio_Bank_GetEventCount"),
                bank_event_list: sym!(BankGetEventListFn, "FMOD_Studio_Bank_GetEventList"),
                event_path: sym!(
                    EventDescriptionGetPathFn,
                    "FMOD_Studio_EventDescription_GetPath"
                ),
                event_create_instance: sym!(
                    EventDescriptionCreateInstanceFn,
                    "FMOD_Studio_EventDescription_CreateInstance"
                ),
                event_start: sym!(EventInstanceStartFn, "FMOD_Studio_EventInstance_Start"),
                event_stop: sym!(EventInstanceStopFn, "FMOD_Studio_EventInstance_Stop"),
                event_release: sym!(EventInstanceReleaseFn, "FMOD_Studio_EventInstance_Release"),
                event_set_volume: sym!(
                    EventInstanceSetVolumeFn,
                    "FMOD_Studio_EventInstance_SetVolume"
                ),
                event_set_pitch: sym!(
                    EventInstanceSetPitchFn,
                    "FMOD_Studio_EventInstance_SetPitch"
                ),
                event_playback_state: sym!(
                    EventInstanceGetPlaybackStateFn,
                    "FMOD_Studio_EventInstance_GetPlaybackState"
                ),
                get_bus: sym!(StudioSystemGetBusFn, "FMOD_Studio_System_GetBus"),
                bus_set_volume: sym!(BusSetVolumeFn, "FMOD_Studio_Bus_SetVolume"),
                // The user volume is applied through VCAs in vanilla
                // (references/Celeste.exe.cs.d/Celeste/Audio.cs:70-92).
                get_vca: sym!(StudioSystemGetVcaFn, "FMOD_Studio_System_GetVCA"),
                vca_set_volume: sym!(VcaSetVolumeFn, "FMOD_Studio_VCA_SetVolume"),
            })
        }
    }
}

/// A loaded bank.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BankHandle(pub *mut c_void);

// The raw-pointer handle is only used on the audio thread; FMOD itself is thread-safe.
unsafe impl Send for BankHandle {}

/// FMOD Studio system.
///
/// Holds the dynamic library handle, the resolved symbols and the FMOD system pointer.
pub struct FmodStudio {
    /// Must be kept alive: the function pointers in `api` all point into it.
    _library: Library,
    api: StudioApi,
    system: *mut c_void,
    /// The headerversion actually accepted.
    header_version: u32,
    /// Loaded banks (to prevent duplicate loading).
    banks: Vec<(String, BankHandle)>,
    /// Live event instances, keyed by the engine-facing sound handle.
    instances: HashMap<u64, *mut c_void>,
    next_handle: u64,
}

// The FMOD system is thread-safe; we only call it while holding &mut.
unsafe impl Send for FmodStudio {}

fn bank_paths(directory: &Path) -> Result<Vec<PathBuf>, AudioError> {
    let read_dir = std::fs::read_dir(directory).map_err(|error| AudioError::BankLoad {
        path: directory.display().to_string(),
        message: format!("cannot read converted audio directory: {error}"),
    })?;
    let mut paths = Vec::new();
    for entry in read_dir {
        let entry = entry.map_err(|error| AudioError::BankLoad {
            path: directory.display().to_string(),
            message: format!("cannot read directory entry: {error}"),
        })?;
        let path = entry.path();
        if path.is_file()
            && path
                .extension()
                .is_some_and(|extension| extension == "bank")
        {
            paths.push(path);
        }
    }
    if paths.is_empty() {
        return Err(AudioError::BankLoad {
            path: directory.display().to_string(),
            message: "no converted .bank files found".to_string(),
        });
    }

    fn rank(path: &Path) -> u8 {
        match path.file_name().and_then(|name| name.to_str()) {
            Some("Master Bank.bank") => 0,
            Some("Master Bank.strings.bank") => 1,
            _ => 2,
        }
    }
    paths.sort_by(|left, right| {
        rank(left)
            .cmp(&rank(right))
            .then_with(|| left.file_name().cmp(&right.file_name()))
    });
    Ok(paths)
}

impl FmodStudio {
    /// Opens the library and creates / initializes the Studio system.
    ///
    /// # Errors
    /// - The library cannot be opened or lacks a required symbol -> [`AudioError::FmodUnusable`]
    /// - Every known headerversion was rejected -> [`AudioError::Init`]
    pub fn load(path: &Path) -> Result<Self, AudioError> {
        // SAFETY: loading an external dynamic library is outside Rust's guarantees. This
        // section only resolves symbols and calls them with FMOD's public header
        // signatures; FMOD manages the handles itself.
        let library = unsafe { Library::new(path) }.map_err(|e| {
            AudioError::FmodUnusable(format!("failed to load {}: {e}", path.display()))
        })?;

        // SAFETY: `library` outlives the resolved symbols (stored in `FmodStudio`); `resolve` documents that contract.
        let api = unsafe { StudioApi::resolve(&library)? };

        // Try each known headerversion in turn.
        let mut system: *mut c_void = std::ptr::null_mut();
        let mut accepted = None;
        for &version in KNOWN_HEADER_VERSIONS {
            let mut candidate: *mut c_void = std::ptr::null_mut();
            // SAFETY: `create` is a resolved FMOD symbol; it fills `candidate` with the new system handle.
            let result = unsafe { (api.create)(&mut candidate, version) };
            if result == FMOD_OK && !candidate.is_null() {
                system = candidate;
                accepted = Some(version);
                break;
            }
        }

        let Some(header_version) = accepted else {
            return Err(AudioError::Init(format!(
                "FMOD_Studio_System_Create rejected every known headerversion \
                 (tried {KNOWN_HEADER_VERSIONS:?}). \
                 This build is probably an unsupported FMOD release."
            )));
        };

        let studio = FmodStudio {
            _library: library,
            api,
            system,
            header_version,
            banks: Vec::new(),
            instances: HashMap::new(),
            next_handle: 1,
        };
        Ok(studio)
    }

    /// Initializes the audio output.
    ///
    /// `max_channels` is the cap on simultaneously playing channels (the engine default is 32).
    pub fn initialize(&mut self, max_channels: c_int) -> Result<(), AudioError> {
        // FMOD_STUDIO_INIT_NORMAL = 0, FMOD_INIT_NORMAL = 0
        // SAFETY: `self.system` is the live system from `create`; the arguments match
        // `FMOD_Studio_System_Initialize`.
        let result =
            unsafe { (self.api.initialize)(self.system, max_channels, 0, 0, std::ptr::null_mut()) };
        if result == FMOD_OK {
            tracing::info!(
                header_version = format_args!("0x{:08x}", self.header_version),
                max_channels,
                "FMOD Studio initialised"
            );
            Ok(())
        } else {
            Err(AudioError::Init(format!(
                "FMOD_Studio_System_Initialize failed: FMOD_RESULT={result}"
            )))
        }
    }

    /// The headerversion actually accepted.
    pub fn header_version(&self) -> u32 {
        self.header_version
    }

    /// Loads a bank file.
    ///
    /// Note: resolving events by path requires the **Master Bank** and its
    /// `Master Bank.strings.bank` to be loaded first.
    pub fn load_bank(&mut self, path: &Path) -> Result<BankHandle, AudioError> {
        let key = path.display().to_string();

        if let Some((_, handle)) = self.banks.iter().find(|(p, _)| *p == key) {
            return Ok(*handle);
        }

        let c_path = CString::new(key.clone()).map_err(|e| AudioError::BankLoad {
            path: key.clone(),
            message: format!("path contains NUL: {e}"),
        })?;

        let mut bank: *mut c_void = std::ptr::null_mut();
        // SAFETY: `c_path` is NUL-terminated and outlives the call; `bank` receives the
        // handle.
        let result =
            unsafe { (self.api.load_bank_file)(self.system, c_path.as_ptr(), 0, &mut bank) };
        if result != FMOD_OK || bank.is_null() {
            return Err(AudioError::BankLoad {
                path: key,
                message: format!("FMOD_RESULT={result}"),
            });
        }

        let handle = BankHandle(bank);
        self.banks.push((key, handle));
        Ok(handle)
    }

    /// Loads every converted `.bank` file, with the master and strings banks first.
    pub fn load_bank_directory(&mut self, directory: &Path) -> Result<usize, AudioError> {
        let paths = bank_paths(directory)?;
        let count = paths.len();
        for path in paths {
            self.load_bank(&path)?;
        }
        tracing::info!(count, directory = %directory.display(), "loaded FMOD banks");
        Ok(count)
    }

    /// Number of loaded banks.
    pub fn bank_count(&self) -> usize {
        self.banks.len()
    }

    /// Enumerates the event paths in a bank.
    pub fn event_paths(&self, bank: BankHandle) -> Result<Vec<String>, AudioError> {
        let mut count: c_int = 0;
        // SAFETY: `bank.0` is a live bank handle owned by `self`; `count` is a valid out-pointer.
        let result = unsafe { (self.api.bank_event_count)(bank.0, &mut count) };
        if result != FMOD_OK || count <= 0 {
            return Ok(Vec::new());
        }

        let mut descriptions: Vec<*mut c_void> = vec![std::ptr::null_mut(); count as usize];
        let mut got: c_int = 0;
        // SAFETY: `descriptions` has room for `count` pointers; FMOD writes at most that many.
        let result = unsafe {
            (self.api.bank_event_list)(bank.0, descriptions.as_mut_ptr(), count, &mut got)
        };
        if result != FMOD_OK {
            return Err(AudioError::Play {
                event: "<bank enumeration>".into(),
                message: format!("FMOD_Studio_Bank_GetEventList: FMOD_RESULT={result}"),
            });
        }
        descriptions.truncate(got.max(0) as usize);

        let mut paths = Vec::with_capacity(descriptions.len());
        for desc in descriptions {
            let mut buf = vec![0 as c_char; 512];
            let mut written: c_int = 0;
            // SAFETY: `desc` is a live event description and `buf` has room for `buf.len()` bytes.
            let result = unsafe {
                (self.api.event_path)(desc, buf.as_mut_ptr(), buf.len() as c_int, &mut written)
            };
            if result == FMOD_OK {
                let bytes: Vec<u8> = buf
                    .iter()
                    .take_while(|c| **c != 0)
                    .map(|c| *c as u8)
                    .collect();
                paths.push(String::from_utf8_lossy(&bytes).into_owned());
            }
        }
        Ok(paths)
    }

    /// Plays an event at full volume and original pitch.
    ///
    /// Requires the Master Bank + strings bank to be loaded.
    pub fn play_event(&mut self, event_path: &str) -> Result<u64, AudioError> {
        self.play_event_with_options(event_path, 1.0, 1.0)
    }

    /// Creates, configures and starts an event instance.
    pub fn play_event_with_options(
        &mut self,
        event_path: &str,
        volume: f32,
        pitch: f32,
    ) -> Result<u64, AudioError> {
        let c_path = CString::new(event_path).map_err(|e| AudioError::Play {
            event: event_path.to_string(),
            message: format!("path contains NUL: {e}"),
        })?;

        let mut desc: *mut c_void = std::ptr::null_mut();
        // SAFETY: `c_path` is NUL-terminated; `desc` receives the event description handle.
        let result = unsafe { (self.api.get_event)(self.system, c_path.as_ptr(), &mut desc) };
        if result != FMOD_OK || desc.is_null() {
            return Err(AudioError::Play {
                event: event_path.to_string(),
                message: format!(
                    "FMOD_Studio_System_GetEvent: FMOD_RESULT={result} \
                     (is the Master Bank + strings bank loaded?)"
                ),
            });
        }

        let mut instance: *mut c_void = std::ptr::null_mut();
        // SAFETY: `desc` is a live event description; `instance` receives the new instance.
        let result = unsafe { (self.api.event_create_instance)(desc, &mut instance) };
        if result != FMOD_OK || instance.is_null() {
            return Err(AudioError::Play {
                event: event_path.to_string(),
                message: format!(
                    "FMOD_Studio_EventDescription_CreateInstance: FMOD_RESULT={result}"
                ),
            });
        }

        // SAFETY: `instance` is the live instance created above.
        let volume_result =
            unsafe { (self.api.event_set_volume)(instance, volume.clamp(0.0, 1.0)) };
        // SAFETY: `instance` is the live instance created above.
        let pitch_result = unsafe { (self.api.event_set_pitch)(instance, pitch) };
        let start_result = if volume_result == FMOD_OK && pitch_result == FMOD_OK {
            // SAFETY: `instance` is the live instance created above.
            unsafe { (self.api.event_start)(instance) }
        } else if volume_result != FMOD_OK {
            volume_result
        } else {
            pitch_result
        };
        if start_result != FMOD_OK {
            // SAFETY: no live handle was stored for `instance`, so releasing it here is the only owner.
            unsafe {
                (self.api.event_release)(instance);
            }
            return Err(AudioError::Play {
                event: event_path.to_string(),
                message: format!(
                    "event setup/start failed: volume={volume_result}, \
                     pitch={pitch_result}, start={start_result}"
                ),
            });
        }

        let mut handle = self.next_handle.max(1);
        while self.instances.contains_key(&handle) {
            handle = handle.wrapping_add(1).max(1);
        }
        self.next_handle = handle.wrapping_add(1).max(1);
        self.instances.insert(handle, instance);
        Ok(handle)
    }

    /// Stops one event. Unknown handles are ignored.
    ///
    /// `fade` selects the stop mode: a fade-out stop
    /// (`FMOD_STUDIO_STOP_ALLOWFADEOUT` = 0) or an immediate stop
    /// (`FMOD_STUDIO_STOP_IMMEDIATE` = 1). Vanilla picks the same two modes
    /// (references/Celeste.exe.cs.d/Celeste/Audio.cs:397-401).
    pub fn stop_event_with(&mut self, handle: u64, fade: bool) {
        let Some(&instance) = self.instances.get(&handle) else {
            return;
        };
        // FMOD_STUDIO_STOP_ALLOWFADEOUT = 0, FMOD_STUDIO_STOP_IMMEDIATE = 1.
        let mode = if fade { 0 } else { 1 };
        // SAFETY: `instance` is a live instance borrowed from `self.instances`.
        let result = unsafe { (self.api.event_stop)(instance, mode) };
        if result != FMOD_OK {
            tracing::warn!(handle, result, mode, "failed to stop FMOD event");
        }
    }

    /// Requests a fade-out stop for one event. Unknown handles are ignored.
    pub fn stop_event(&mut self, handle: u64) {
        self.stop_event_with(handle, true);
    }

    /// Requests a fade-out stop for every live event.
    pub fn stop_all_events(&mut self) {
        for (&handle, &instance) in &self.instances {
            // SAFETY: `instance` is a live instance borrowed from `self.instances`.
            let result = unsafe { (self.api.event_stop)(instance, 0) };
            if result != FMOD_OK {
                tracing::warn!(handle, result, "failed to stop FMOD event");
            }
        }
    }

    /// Whether the instance behind a handle is still playing.
    ///
    /// Vanilla asks FMOD for the playback state and treats `PLAYING` and
    /// `STARTING` as active
    /// (references/Celeste.exe.cs.d/Celeste/Audio.cs:476-486).
    pub fn is_event_playing(&self, handle: u64) -> bool {
        let Some(&instance) = self.instances.get(&handle) else {
            return false;
        };
        let mut state = 0;
        // SAFETY: `instance` is a live instance borrowed from `self.instances`.
        let result = unsafe { (self.api.event_playback_state)(instance, &mut state) };
        if result != FMOD_OK {
            tracing::warn!(handle, result, "failed to query FMOD playback state");
            return false;
        }
        playback_state_active(state)
    }

    /// Sets the volume of every FMOD target a bus maps to.
    ///
    /// Vanilla applies the user volume through **VCAs**
    /// (references/Celeste.exe.cs.d/Celeste/Audio.cs:70-92): the music volume
    /// is `vca:/music`, the sfx volume writes **both** `vca:/gameplay_sfx` and
    /// `vca:/ui_sfx` (references/Celeste.exe.cs.d/Celeste/Audio.cs:86-92). The
    /// pause buses (`bus:/music`, `bus:/gameplay_sfx`, `bus:/music/stings`,
    /// `bus:/ui_sfx`, references/Celeste.exe.cs.d/Celeste/Audio.cs:95-129) are a
    /// separate concept and are never used for volume.
    ///
    /// The per-instance volume is **not** multiplied by this value: vanilla
    /// applies the volume once, on the VCA side
    /// (references/Celeste.exe.cs.d/Celeste/Audio.cs:525-538).
    ///
    /// A missing VCA is tolerated the way vanilla tolerates it: the volume is
    /// left unchanged (references/Celeste.exe.cs.d/Celeste/Audio.cs:525-538).
    pub fn set_bus_volume(&mut self, bus: Bus, volume: f32) -> Result<(), AudioError> {
        let volume = volume.clamp(0.0, 1.0);
        apply_volume_targets(bus, volume, |target, volume| match target {
            VolumeTarget::Bus(path) => self.set_fmod_bus_volume(path, volume),
            VolumeTarget::Vca(path) => self.set_fmod_vca_volume(path, volume),
        })
    }

    /// Sets one FMOD bus volume.
    fn set_fmod_bus_volume(&self, path: &str, volume: f32) -> Result<(), AudioError> {
        let c_path = CString::new(path).map_err(|e| AudioError::Init(e.to_string()))?;
        let mut fmod_bus: *mut c_void = std::ptr::null_mut();
        // SAFETY: `c_path` is NUL-terminated; `fmod_bus` receives the bus handle.
        let get_result = unsafe { (self.api.get_bus)(self.system, c_path.as_ptr(), &mut fmod_bus) };
        if get_result != FMOD_OK || fmod_bus.is_null() {
            return Err(AudioError::Init(format!(
                "FMOD_Studio_System_GetBus({path}): FMOD_RESULT={get_result}"
            )));
        }
        // SAFETY: `fmod_bus` is the live bus handle returned above.
        let set_result = unsafe { (self.api.bus_set_volume)(fmod_bus, volume) };
        if set_result != FMOD_OK {
            return Err(AudioError::Init(format!(
                "FMOD_Studio_Bus_SetVolume({path}): FMOD_RESULT={set_result}"
            )));
        }
        Ok(())
    }

    /// Sets one FMOD VCA volume.
    fn set_fmod_vca_volume(&self, path: &str, volume: f32) -> Result<(), AudioError> {
        let c_path = CString::new(path).map_err(|e| AudioError::Init(e.to_string()))?;
        let mut fmod_vca: *mut c_void = std::ptr::null_mut();
        // SAFETY: `c_path` is NUL-terminated; `fmod_vca` receives the VCA handle.
        let get_result = unsafe { (self.api.get_vca)(self.system, c_path.as_ptr(), &mut fmod_vca) };
        if get_result != FMOD_OK || fmod_vca.is_null() {
            return Err(AudioError::Init(format!(
                "FMOD_Studio_System_GetVCA({path}): FMOD_RESULT={get_result}"
            )));
        }
        // SAFETY: `fmod_vca` is the live VCA handle returned above.
        let set_result = unsafe { (self.api.vca_set_volume)(fmod_vca, volume) };
        if set_result != FMOD_OK {
            return Err(AudioError::Init(format!(
                "FMOD_Studio_VCA_SetVolume({path}): FMOD_RESULT={set_result}"
            )));
        }
        Ok(())
    }

    /// Number of event instances not yet reclaimed by [`Self::update`].
    pub fn active_instance_count(&self) -> usize {
        self.instances.len()
    }

    fn release_instance(&self, handle: u64, instance: *mut c_void) {
        // SAFETY: `instance` is a live instance owned by `self.instances` and released exactly once.
        let result = unsafe { (self.api.event_release)(instance) };
        if result != FMOD_OK {
            tracing::warn!(handle, result, "failed to release FMOD event");
        }
    }

    /// Called each frame: drives FMOD's internal virtual voice scheduling.
    pub fn update(&mut self) -> Result<(), AudioError> {
        // SAFETY: `self.system` is the live system handle.
        let result = unsafe { (self.api.update)(self.system) };

        let mut finished = Vec::new();
        for (&handle, &instance) in &self.instances {
            let mut state = 0;
            // SAFETY: `instance` is a live instance borrowed from `self.instances`.
            let state_result = unsafe { (self.api.event_playback_state)(instance, &mut state) };
            if state_result != FMOD_OK {
                tracing::warn!(handle, result = state_result, "failed to query FMOD event");
                finished.push(handle);
            } else if state == PLAYBACK_STATE_STOPPED {
                finished.push(handle);
            }
        }
        for handle in finished {
            if let Some(instance) = self.instances.remove(&handle) {
                self.release_instance(handle, instance);
            }
        }

        if result == FMOD_OK {
            Ok(())
        } else {
            Err(AudioError::Init(format!(
                "FMOD_Studio_System_Update: FMOD_RESULT={result}"
            )))
        }
    }
}

impl AudioBackend for FmodStudio {
    fn play(&mut self, event: &str, volume: f32, pitch: f32) -> Result<u64, AudioError> {
        self.play_event_with_options(event, volume, pitch)
    }

    fn stop(&mut self, handle: u64) {
        self.stop_event(handle);
    }

    fn stop_all(&mut self) {
        self.stop_all_events();
    }

    fn set_bus_volume(&mut self, bus: Bus, volume: f32) {
        if let Err(error) = FmodStudio::set_bus_volume(self, bus, volume) {
            // A missing VCA must not be fatal: vanilla leaves the volume
            // unchanged when the VCA cannot be found
            // (references/Celeste.exe.cs.d/Celeste/Audio.cs:525-538).
            tracing::warn!(?bus, %error, "failed to set FMOD volume");
        }
    }

    fn update(&mut self) -> Result<(), AudioError> {
        FmodStudio::update(self)
    }

    fn is_playing(&mut self, handle: u64) -> bool {
        self.is_event_playing(handle)
    }

    fn stop_with(&mut self, handle: u64, fade: bool) {
        self.stop_event_with(handle, fade);
    }

    fn name(&self) -> &'static str {
        "fmod-studio"
    }
}

impl Drop for FmodStudio {
    fn drop(&mut self) {
        for (&handle, &instance) in &self.instances {
            // FMOD_STUDIO_STOP_IMMEDIATE = 1.
            // SAFETY: `instance` is a live instance about to be released below.
            unsafe {
                (self.api.event_stop)(instance, 1);
            }
            self.release_instance(handle, instance);
        }
        self.instances.clear();

        if !self.system.is_null() {
            // SAFETY: the system came from the create call above and is released only here, once.
            unsafe {
                (self.api.release)(self.system);
            }
            self.system = std::ptr::null_mut();
        }
    }
}

impl std::fmt::Debug for FmodStudio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FmodStudio")
            .field(
                "header_version",
                &format_args!("0x{:08x}", self.header_version),
            )
            .field("banks", &self.banks.len())
            .field("instances", &self.instances.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A6: the playback-state decode must follow the real FMOD enum, not the
    /// declaration order a C header reader might guess. Only `PLAYING` (0) and
    /// `STARTING` (3) are active (references/Celeste.exe.cs.d/Celeste/Audio.cs:476-486);
    /// `SUSTAINING` (1), `STOPPED` (2) and `STOPPING` (4) are not.
    #[test]
    fn playback_states_decode_to_the_fmod_enum() {
        assert!(playback_state_active(0), "PLAYING is active");
        assert!(
            !playback_state_active(1),
            "SUSTAINING is NOT active (A6: used to be read as STARTING)"
        );
        assert!(!playback_state_active(2), "STOPPED is not active");
        assert!(playback_state_active(3), "STARTING is active");
        assert!(!playback_state_active(4), "STOPPING is not active");
        assert_eq!(PLAYBACK_STATE_STOPPED, 2, "the reclaim loop's sentinel");
    }

    /// Both VCA writes are attempted independently, including after an error.
    // references/Celeste.exe.cs.d/Celeste/Audio.cs:90-91 `VCAVolume("vca:/gameplay_sfx", value); VCAVolume("vca:/ui_sfx", value);`
    #[test]
    fn sfx_vca_failures_do_not_skip_the_other_target() {
        for (fail_gameplay, fail_ui) in [(false, false), (true, false), (false, true), (true, true)]
        {
            let mut visited = Vec::new();
            let result = apply_volume_targets(Bus::Sfx, 0.35, |target, volume| {
                assert_eq!(volume, 0.35);
                let path = target.path();
                visited.push(path);
                let failed = (path == "vca:/gameplay_sfx" && fail_gameplay)
                    || (path == "vca:/ui_sfx" && fail_ui);
                if failed {
                    Err(AudioError::Init(format!("injected {path} failure")))
                } else {
                    Ok(())
                }
            });

            assert_eq!(visited, ["vca:/gameplay_sfx", "vca:/ui_sfx"]);
            let error = result.err().map(|error| error.to_string());
            assert_eq!(error.is_some(), fail_gameplay || fail_ui);
            if let Some(error) = error {
                assert_eq!(error.contains("injected vca:/gameplay_sfx"), fail_gameplay);
                assert_eq!(error.contains("injected vca:/ui_sfx"), fail_ui);
            }
        }
    }

    #[test]
    fn bank_paths_load_master_and_strings_first() {
        let directory =
            std::env::temp_dir().join(format!("releste-audio-bank-order-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        for name in [
            "sfx.bank",
            "Master Bank.strings.bank",
            "music.bank",
            "Master Bank.bank",
        ] {
            std::fs::write(directory.join(name), b"test").unwrap();
        }
        std::fs::write(directory.join("notes.txt"), b"ignored").unwrap();

        let paths = bank_paths(&directory).unwrap();
        let names: Vec<&str> = paths
            .iter()
            .map(|path| path.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "Master Bank.bank",
                "Master Bank.strings.bank",
                "music.bank",
                "sfx.bank"
            ]
        );

        std::fs::remove_dir_all(&directory).unwrap();
    }

    /// Measured value: the vanilla Celeste libfmodstudio.so.10 accepts this version.
    #[test]
    fn celeste_header_version_is_in_the_candidate_list() {
        assert!(
            KNOWN_HEADER_VERSIONS.contains(&0x0001_1014),
            "0x00011014 must stay in the list for the vanilla Celeste library"
        );
    }

    #[test]
    fn candidates_are_ordered_newest_first() {
        let mut sorted = KNOWN_HEADER_VERSIONS.to_vec();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(
            sorted, KNOWN_HEADER_VERSIONS,
            "candidates should be tried newest-first"
        );
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            KNOWN_HEADER_VERSIONS.len(),
            "candidates must be unique"
        );
    }

    /// If `RELESTE_FMOD_STUDIO_LIB` is set, really run the whole pipeline.
    ///
    /// ```text
    /// RELESTE_FMOD_STUDIO_LIB=/path/libfmodstudio.so \
    /// RELESTE_FMOD_BANKS=/path/to/assets/audio \
    ///   cargo test -p releste-audio --features fmod -- --nocapture
    /// ```
    #[test]
    fn full_studio_pipeline_when_library_provided() {
        let Ok(lib) = std::env::var("RELESTE_FMOD_STUDIO_LIB") else {
            eprintln!("skipping: RELESTE_FMOD_STUDIO_LIB not set");
            return;
        };

        let mut studio = FmodStudio::load(Path::new(&lib)).expect("load studio library");
        println!("header_version = 0x{:08x}", studio.header_version());
        studio.initialize(32).expect("initialize");
        studio.update().expect("update");

        let Ok(banks_dir) = std::env::var("RELESTE_FMOD_BANKS") else {
            eprintln!("skipping bank loading: RELESTE_FMOD_BANKS not set");
            return;
        };
        let banks_dir = Path::new(&banks_dir);

        let loaded = studio
            .load_bank_directory(banks_dir)
            .expect("load converted bank directory");
        println!("loaded banks = {loaded}");
        assert!(
            loaded >= 3,
            "master, strings and content banks are required"
        );

        let sfx = banks_dir.join("sfx.bank");
        if !sfx.is_file() {
            eprintln!("skipping event checks: sfx.bank not found");
            return;
        }
        let bank = studio.load_bank(&sfx).expect("load sfx bank");

        let events = studio.event_paths(bank).expect("enumerate events");
        println!("sfx.bank events = {}", events.len());
        for p in events.iter().take(3) {
            println!("  sample path: {p}");
        }
        assert!(!events.is_empty(), "sfx.bank should contain events");

        // The vast majority should carry the event:/ prefix. A few without a resolvable
        // path are allowed (FMOD returns an empty string for some embedded events), but
        // they must be reportable.
        let odd: Vec<&String> = events
            .iter()
            .filter(|p| !p.starts_with("event:/"))
            .collect();
        println!(
            "non event:/ paths = {} (samples: {:?})",
            odd.len(),
            odd.iter().take(3).collect::<Vec<_>>()
        );
        assert!(
            odd.len() * 10 < events.len(),
            "at least 90% of event paths should use the event:/ scheme; \
             got {} non-conforming out of {}",
            odd.len(),
            events.len()
        );

        // Exercise the same Mixer -> AudioBackend path used by the game.
        let event = events[0].clone();
        let mut audio = crate::AudioManager::new(Box::new(studio));
        audio
            .request(crate::AudioRequest::play_sfx(
                &event,
                0.25,
                crate::SoundPriority::Normal,
            ))
            .unwrap_or_else(|e| panic!("play {event}: {e}"));
        audio.tick();
        assert_eq!(audio.stats().played, 1);
        audio
            .request(crate::AudioRequest::StopAll)
            .expect("stop all");
        audio.tick();
        println!("played through AudioManager: {event}");
    }
}
