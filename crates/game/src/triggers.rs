//! Trigger entities: the vanilla `Trigger` subclasses that fire on player overlap.
//!
//! Vanilla builds one entity per entry in `LevelData.Triggers` and lets each subclass
//! react to `OnEnter` / `OnStay` / `OnLeave`
//! (`references/Celeste.exe.cs.d/Celeste/Level.cs:1184-1260`). This module keeps the same split:
//! [`TriggerKind`] names the kinds the engine actually acts on, [`TriggerEvent`] is what a
//! fired trigger asks the host to do, and everything the engine cannot yet honour is
//! reported once instead of being silently dropped.

use releste_math::Vec2;

/// What a trigger did, queued for the host to apply after the tick.
///
/// Triggers never touch the world from inside the overlap test: they emit an event and
/// the service applies it, which keeps the update order explicit (AGENTS.md 4.5).
#[derive(Debug, Clone, PartialEq)]
pub enum TriggerEvent {
    /// `eventTrigger` (`references/Celeste.exe.cs.d/Celeste/EventTrigger.cs:12-30`): the named
    /// cutscene/script event. The engine has no cutscene host yet, so the service logs it
    /// and records it as the last event.
    Event {
        /// The `event` attribute.
        name: String,
        /// Whether it fires on spawn (`onSpawn`).
        on_spawn: bool,
    },
    /// `changeRespawnTrigger` (`references/Celeste.exe.cs.d/Celeste/ChangeRespawnTrigger.cs:6-28`):
    /// move the respawn point to `target` (world coordinates).
    RespawnPoint { target: Vec2 },
    /// `musicTrigger` / `altMusicTrigger` (`references/Celeste.exe.cs.d/Celeste/Level.cs:1200-1205`):
    /// which track should play.
    Music {
        /// The `track` attribute (a music decision name).
        track: String,
        /// `altMusicTrigger` keeps the current track and layers on top instead.
        alt: bool,
    },
    /// `windTrigger` (`references/Celeste.exe.cs.d/Celeste/Level.cs:1212-1216`): the room's wind
    /// pattern changes.
    Wind { pattern: String },
}

/// The trigger kinds this engine acts on.
///
/// Every other vanilla kind (`bloomFadeTrigger`, `lightFadeTrigger`, `musicFadeTrigger`,
/// `ambienceParamTrigger`, `checkpointBlockerTrigger`, `creditsTrigger`, `interactTrigger`,
/// `lookoutBlocker`, `minitextboxTrigger`, `noRefillTrigger`, `oshiroTrigger`,
/// `stopBoostTrigger`, `windAttackTrigger`) is recorded as
/// unsupported so the loader can warn once per kind rather than pretending it works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerKind {
    /// `eventTrigger`.
    Event,
    /// `changeRespawnTrigger`.
    RespawnPoint,
    /// `respawnTargetTrigger`.
    ///
    /// It is inert on overlap: vanilla's `RespawnTargetTrigger` is a plain `Entity` with no
    /// `OnEnter` (`references/Celeste.exe.cs.d/Celeste/RespawnTargetTrigger.cs:1-18`), so the
    /// service reads its `Target` when a transition ends instead.
    RespawnTarget,
    /// `musicTrigger`.
    Music,
    /// `altMusicTrigger`.
    AltMusic,
    /// `windTrigger`.
    Wind,
}

impl TriggerKind {
    /// Classify a `TriggerData.kind`, or `None` when the engine cannot honour it.
    pub fn parse(kind: &str) -> Option<Self> {
        match kind.to_ascii_lowercase().as_str() {
            "eventtrigger" => Some(Self::Event),
            "changerespawntrigger" => Some(Self::RespawnPoint),
            "respawntargettrigger" => Some(Self::RespawnTarget),
            "musictrigger" => Some(Self::Music),
            "altmusictrigger" => Some(Self::AltMusic),
            "windtrigger" => Some(Self::Wind),
            _ => None,
        }
    }
}

/// Build the event a trigger would fire, or `None` when it has nothing to say yet.
///
/// `target_of` resolves the trigger's first node into world coordinates (vanilla does the
/// same in `ChangeRespawnTrigger.Added`, `references/Celeste.exe.cs.d/Celeste/ChangeRespawnTrigger.cs:22-27`).
pub fn event_for(
    kind: TriggerKind,
    trigger: &releste_map::TriggerData,
    target_of: impl Fn(&releste_map::TriggerData) -> Option<Vec2>,
) -> Option<TriggerEvent> {
    let string = |key: &str| -> String {
        trigger
            .properties
            .get(key)
            .map(|v| v.to_string())
            .unwrap_or_default()
    };
    // Trigger properties are stored as strings (see `releste_map::TriggerData`), the same
    // way vanilla's `EntityData.Attr` reads them.
    let boolean = |key: &str| -> bool {
        trigger
            .properties
            .get(key)
            .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1")
    };
    match kind {
        TriggerKind::Event => {
            let name = string("event");
            if name.is_empty() {
                return None;
            }
            Some(TriggerEvent::Event {
                name,
                on_spawn: boolean("onSpawn"),
            })
        }
        TriggerKind::RespawnPoint => Some(TriggerEvent::RespawnPoint {
            target: target_of(trigger)?,
        }),
        // `RespawnTargetTrigger` never fires on overlap; the transition path in the service
        // consumes its target instead.
        TriggerKind::RespawnTarget => None,
        TriggerKind::Music | TriggerKind::AltMusic => {
            let track = string("track");
            if track.is_empty() {
                return None;
            }
            Some(TriggerEvent::Music {
                track,
                alt: kind == TriggerKind::AltMusic,
            })
        }
        TriggerKind::Wind => {
            let pattern = string("pattern");
            if pattern.is_empty() {
                return None;
            }
            Some(TriggerEvent::Wind { pattern })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn trigger(kind: &str, props: &[(&str, &str)]) -> releste_map::TriggerData {
        releste_map::TriggerData {
            kind: kind.into(),
            x: 0.0,
            y: 0.0,
            width: 8.0,
            height: 8.0,
            properties: props
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<BTreeMap<_, _>>(),
            nodes: vec![(16.0, 24.0)],
        }
    }

    #[test]
    fn known_kinds_are_classified_case_insensitively() {
        assert_eq!(TriggerKind::parse("eventTrigger"), Some(TriggerKind::Event));
        assert_eq!(TriggerKind::parse("EVENTTRIGGER"), Some(TriggerKind::Event));
        assert_eq!(
            TriggerKind::parse("altMusicTrigger"),
            Some(TriggerKind::AltMusic)
        );
        assert_eq!(TriggerKind::parse("bloomFadeTrigger"), None);
    }

    #[test]
    fn an_event_trigger_reports_its_name() {
        let t = trigger("eventTrigger", &[("event", "ch9_badeline_helps")]);
        let event = event_for(TriggerKind::Event, &t, |_| None).expect("has an event");
        assert_eq!(
            event,
            TriggerEvent::Event {
                name: "ch9_badeline_helps".into(),
                on_spawn: false,
            }
        );
    }

    #[test]
    fn an_event_without_a_name_fires_nothing() {
        let t = trigger("eventTrigger", &[]);
        assert_eq!(event_for(TriggerKind::Event, &t, |_| None), None);
    }

    #[test]
    fn a_respawn_trigger_needs_a_target_node() {
        let t = trigger("changeRespawnTrigger", &[]);
        assert_eq!(
            event_for(TriggerKind::RespawnPoint, &t, |_| None),
            None,
            "vanilla falls back to the trigger centre, which the caller resolves"
        );
        assert_eq!(
            event_for(TriggerKind::RespawnPoint, &t, |_| Some(Vec2::ZERO)),
            Some(TriggerEvent::RespawnPoint { target: Vec2::ZERO })
        );
    }

    #[test]
    fn a_respawn_target_trigger_is_inert_on_overlap() {
        let t = trigger("respawnTargetTrigger", &[]);
        assert_eq!(
            TriggerKind::parse("respawnTargetTrigger"),
            Some(TriggerKind::RespawnTarget)
        );
        assert_eq!(
            event_for(TriggerKind::RespawnTarget, &t, |_| Some(Vec2::ZERO)),
            None,
            "the transition path reads its target directly instead"
        );
    }

    #[test]
    fn music_and_wind_triggers_carry_their_payload() {
        let music = trigger("musicTrigger", &[("track", "music_b")]);
        assert_eq!(
            event_for(TriggerKind::Music, &music, |_| None),
            Some(TriggerEvent::Music {
                track: "music_b".into(),
                alt: false
            })
        );
        let wind = trigger("windTrigger", &[("pattern", "Up")]);
        assert_eq!(
            event_for(TriggerKind::Wind, &wind, |_| None),
            Some(TriggerEvent::Wind {
                pattern: "Up".into()
            })
        );
    }
}
