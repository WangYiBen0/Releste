//! Map diff: generate hot-reload patches.

use std::collections::HashMap;

use releste_math::Vec2;
use releste_world::EntityId;

use crate::format::{MapDocument, MapStyle, Props, Room, SyncRule, Tileset, TriggerData};

/// Hot-reload patch.
#[derive(Debug, Clone)]
pub enum Patch {
    AddEntity(releste_world::EntityData),
    RemoveEntity(EntityId),
    UpdateEntity {
        id: EntityId,
        props: Props,
    },
    MoveEntity {
        id: EntityId,
        pos: Vec2,
    },
    ReplaceTiles(Tileset),
    UpdateSync(Vec<SyncRule>),
    /// Replace the complete area style, including backdrop fade data.
    UpdateStyle(MapStyle),
    /// Replace the v4 metadata of one existing room.
    UpdateRoomMetadata {
        room: String,
        camera_offset_x: f32,
        camera_offset_y: f32,
        disable_down_transition: bool,
    },
    /// Replace all triggers in one room, including their node lists.
    UpdateTriggers {
        room: String,
        triggers: Vec<TriggerData>,
    },
    /// Replace the node list of an existing entity without changing its properties.
    UpdateEntityNodes {
        id: EntityId,
        nodes: Vec<(f32, f32)>,
    },
}

/// Compare two maps and produce a patch list.
pub fn diff(old: &MapDocument, new: &MapDocument) -> Vec<Patch> {
    let mut patches = Vec::new();

    // Compare sync rules
    if old.sync_rules != new.sync_rules {
        patches.push(Patch::UpdateSync(new.sync_rules.clone()));
    }

    // Style contains both backdrop lists and their v4 fade configuration.
    if old.style != new.style {
        patches.push(Patch::UpdateStyle(new.style.clone()));
    }

    // Compare each room
    let old_by_name: HashMap<&str, &Room> =
        old.rooms.iter().map(|r| (r.name.as_str(), r)).collect();
    let new_by_name: HashMap<&str, &Room> =
        new.rooms.iter().map(|r| (r.name.as_str(), r)).collect();

    // Iteration order follows "old map order -> new map order", **not HashSet**:
    // the patch sequence must be deterministic, otherwise the same input gives a different order on every diff.
    // Handle changes and removals of existing rooms first, then fill in the added rooms.
    for old_room in &old.rooms {
        match new_by_name.get(old_room.name.as_str()) {
            Some(&new_room) => patches.extend(diff_room(old_room, new_room)),
            // The room was removed entirely: all of its entities disappear with it.
            None => patches.extend(old_room.entities.iter().map(|e| Patch::RemoveEntity(e.id))),
        }
    }

    for new_room in &new.rooms {
        // Existing rooms were handled in the previous loop; only collect the added ones here.
        if old_by_name.contains_key(new_room.name.as_str()) {
            continue;
        }
        // A new room: the whole tileset + all entities.
        patches.push(Patch::ReplaceTiles(new_room.tiles.clone()));
        patches.extend(
            new_room
                .entities
                .iter()
                .map(|e| Patch::AddEntity(e.clone())),
        );
    }

    patches
}

/// Room-level diff.
fn diff_room(old: &Room, new: &Room) -> Vec<Patch> {
    let mut patches = Vec::new();

    // Tileset change
    if old.tiles != new.tiles {
        patches.push(Patch::ReplaceTiles(new.tiles.clone()));
    }

    if old.camera_offset_x != new.camera_offset_x
        || old.camera_offset_y != new.camera_offset_y
        || old.disable_down_transition != new.disable_down_transition
    {
        patches.push(Patch::UpdateRoomMetadata {
            room: new.name.clone(),
            camera_offset_x: new.camera_offset_x,
            camera_offset_y: new.camera_offset_y,
            disable_down_transition: new.disable_down_transition,
        });
    }

    // Triggers have no stable ID, so replace the room's list as one deterministic unit.
    if old.triggers != new.triggers {
        patches.push(Patch::UpdateTriggers {
            room: new.name.clone(),
            triggers: new.triggers.clone(),
        });
    }

    // Entity diff
    let old_refs: Vec<EntityRef> = old
        .entities
        .iter()
        .map(|e| EntityRef {
            id: e.id,
            kind: e.kind.clone(),
            x: e.x,
            y: e.y,
            width: e.width,
            height: e.height,
            origin_x: e.origin_x,
            origin_y: e.origin_y,
            props: Props::from_entity(e),
            nodes: e.nodes.clone(),
        })
        .collect();
    let new_refs: Vec<EntityRef> = new
        .entities
        .iter()
        .map(|e| EntityRef {
            id: e.id,
            kind: e.kind.clone(),
            x: e.x,
            y: e.y,
            width: e.width,
            height: e.height,
            origin_x: e.origin_x,
            origin_y: e.origin_y,
            props: Props::from_entity(e),
            nodes: e.nodes.clone(),
        })
        .collect();

    patches.extend(diff_entities(&old_refs, &new_refs));
    patches
}

/// Entity-internal comparison.
///
/// Carries **all** fields needed to build a patch. Miss one and [`Patch::AddEntity`]
/// silently drops the corresponding data -- previously `kind` was hard-coded to an empty string, so every
/// entity added by hot reload shared the same fallback `EntityKindId`.
struct EntityRef {
    id: EntityId,
    kind: String,
    x: f32,
    y: f32,
    width: Option<i32>,
    height: Option<i32>,
    origin_x: f32,
    origin_y: f32,
    props: Props,
    /// Nodes are copied for AddEntity and compared separately for existing entities.
    nodes: Vec<(f32, f32)>,
}

/// Entity diff.
fn diff_entities(old: &[EntityRef], new: &[EntityRef]) -> Vec<Patch> {
    let old_map: HashMap<EntityId, &EntityRef> = old.iter().map(|e| (e.id, e)).collect();
    let new_map: HashMap<EntityId, &EntityRef> = new.iter().map(|e| (e.id, e)).collect();

    let mut patches = Vec::new();

    // All three passes iterate in slice order, **not HashSet**: the patch sequence must be
    // deterministic, otherwise the same input gives patches in a different order on every diff.
    for e in new {
        if !old_map.contains_key(&e.id) {
            patches.push(Patch::AddEntity(releste_world::EntityData {
                id: e.id,
                kind: e.kind.clone(),
                x: e.x,
                y: e.y,
                width: e.width,
                height: e.height,
                origin_x: e.origin_x,
                origin_y: e.origin_y,
                properties: e.props.fields.clone(),
                nodes: e.nodes.clone(),
            }));
        }
    }

    for e in old {
        if !new_map.contains_key(&e.id) {
            patches.push(Patch::RemoveEntity(e.id));
        }
    }

    for old_e in old {
        let Some(new_e) = new_map.get(&old_e.id) else {
            continue;
        };
        if (old_e.x - new_e.x).abs() > f32::EPSILON || (old_e.y - new_e.y).abs() > f32::EPSILON {
            patches.push(Patch::MoveEntity {
                id: old_e.id,
                pos: Vec2::from_f32s(new_e.x, new_e.y),
            });
        }
        if old_e.props != new_e.props {
            patches.push(Patch::UpdateEntity {
                id: old_e.id,
                props: new_e.props.clone(),
            });
        }
        if old_e.nodes != new_e.nodes {
            patches.push(Patch::UpdateEntityNodes {
                id: old_e.id,
                nodes: new_e.nodes.clone(),
            });
        }
    }

    patches
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{Backdrop, FadeSegment, RectDef};
    use releste_world::EntityData;

    fn doc(rooms: Vec<Room>) -> MapDocument {
        MapDocument {
            area: "Test".into(),
            rooms,
            sync_rules: vec![],
            style: crate::format::MapStyle::default(),
            load_seed: 0,
        }
    }

    fn room(name: &str, entities: Vec<EntityData>) -> Room {
        Room {
            name: name.to_string(),
            bounds: RectDef {
                x: 0.0,
                y: 0.0,
                w: 320.0,
                h: 180.0,
            },
            tiles: Tileset::new("Gameplay", 4, 4),
            bg: Tileset::new("Gameplay", 4, 4),
            entities,
            triggers: vec![],
            script: None,
            bg_decals: vec![],
            fg_decals: vec![],
            bg_scenery: crate::format::Tileset::default(),
            fg_scenery: crate::format::Tileset::default(),
            ..Default::default()
        }
    }

    fn entity(id: u64, kind: &str, x: f32, y: f32) -> EntityData {
        EntityData::new(kind, EntityId::new(id), x, y)
    }

    /// Pick out the payload of every `AddEntity`.
    fn added(patches: &[Patch]) -> Vec<&EntityData> {
        patches
            .iter()
            .filter_map(|p| match p {
                Patch::AddEntity(d) => Some(d),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn empty_diff() {
        let a = MapDocument {
            area: "Test".into(),
            rooms: vec![],
            sync_rules: vec![],
            style: crate::format::MapStyle::default(),
            load_seed: 0,
        };
        let b = a.clone();
        let patches = diff(&a, &b);
        assert!(patches.is_empty());
    }

    /// A new room must not be silently ignored -- both tiles and entities must go into the patch.
    #[test]
    fn added_room_emits_replace_tiles_and_add_entity() {
        let old = doc(vec![]);
        let new = doc(vec![room("r1", vec![entity(1, "wall", 8.0, 8.0)])]);

        let patches = diff(&old, &new);
        assert!(
            patches.iter().any(|p| matches!(p, Patch::ReplaceTiles(_))),
            "a new room should emit ReplaceTiles, got {patches:?}"
        );

        let list = added(&patches);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, EntityId::new(1));
        assert_eq!(list[0].kind, "wall");
    }

    /// Removing a room must retract all of its entities, otherwise they stay in the world forever.
    #[test]
    fn removed_room_emits_remove_entity_for_every_entity() {
        let old = doc(vec![room(
            "r1",
            vec![entity(1, "wall", 8.0, 8.0), entity(2, "door", 64.0, 8.0)],
        )]);
        let new = doc(vec![]);

        let patches = diff(&old, &new);
        let removed: Vec<EntityId> = patches
            .iter()
            .filter_map(|p| match p {
                Patch::RemoveEntity(id) => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(removed, vec![EntityId::new(1), EntityId::new(2)]);
    }

    /// `AddEntity` must restore kind and geometry and must not drop fields.
    #[test]
    fn add_entity_preserves_kind_and_geometry() {
        let mut grown = entity(7, "crystal", 4.0, 4.0);
        grown.width = Some(8);
        grown.height = Some(16);
        grown.origin_x = 1.5;
        grown.origin_y = 2.5;

        let old = doc(vec![room("r1", vec![])]);
        let new = doc(vec![room("r1", vec![grown])]);

        let patches = diff(&old, &new);
        let list = added(&patches);
        assert_eq!(
            list.len(),
            1,
            "expected exactly one AddEntity, got {patches:?}"
        );

        let d = list[0];
        assert_eq!(d.kind, "crystal");
        assert_eq!(d.width, Some(8));
        assert_eq!(d.height, Some(16));
        assert_eq!(d.origin_x, 1.5);
        assert_eq!(d.origin_y, 2.5);
    }

    #[test]
    fn each_v4_room_metadata_edit_emits_an_update() {
        let old = doc(vec![room("r1", vec![])]);
        let mut camera_x = old.clone();
        camera_x.rooms[0].camera_offset_x = 1.5;
        let mut camera_y = old.clone();
        camera_y.rooms[0].camera_offset_y = -2.0;
        let mut disable_down = old.clone();
        disable_down.rooms[0].disable_down_transition = true;

        for new in [camera_x, camera_y, disable_down] {
            let patches = diff(&old, &new);
            assert_eq!(
                patches.len(),
                1,
                "v4-only metadata edit must not produce an empty or noisy patch: {patches:?}"
            );
            match &patches[0] {
                Patch::UpdateRoomMetadata {
                    room,
                    camera_offset_x,
                    camera_offset_y,
                    disable_down_transition,
                } => {
                    let expected = &new.rooms[0];
                    assert_eq!(room.as_str(), "r1");
                    assert_eq!(*camera_offset_x, expected.camera_offset_x);
                    assert_eq!(*camera_offset_y, expected.camera_offset_y);
                    assert_eq!(*disable_down_transition, expected.disable_down_transition);
                }
                other => panic!("expected UpdateRoomMetadata, got {other:?}"),
            }
        }
    }

    #[test]
    fn v4_trigger_node_edit_replaces_the_room_triggers() {
        let trigger = TriggerData {
            kind: "cameraTargetTrigger".into(),
            x: 0.0,
            y: 0.0,
            width: 32.0,
            height: 32.0,
            properties: Default::default(),
            nodes: vec![(16.0, 24.0)],
        };
        let mut old_room = room("r1", vec![]);
        old_room.triggers = vec![trigger];
        let old = doc(vec![old_room]);
        let mut new = old.clone();
        new.rooms[0].triggers[0].nodes = vec![(80.0, 96.0), (112.0, 128.0)];

        let patches = diff(&old, &new);
        assert_eq!(patches.len(), 1, "got {patches:?}");
        match &patches[0] {
            Patch::UpdateTriggers { room, triggers } => {
                assert_eq!(room.as_str(), "r1");
                assert_eq!(triggers, &new.rooms[0].triggers);
            }
            other => panic!("expected UpdateTriggers, got {other:?}"),
        }
    }

    #[test]
    fn v4_backdrop_fade_edit_replaces_the_map_style() {
        let mut old = doc(vec![]);
        let mut backdrop = Backdrop::new("parallax");
        backdrop.texture = "bgs/00/bg0".into();
        old.style.backgrounds.push(backdrop);
        let mut new = old.clone();
        new.style.backgrounds[0].fade_in = true;
        new.style.backgrounds[0].fade_x = vec![FadeSegment {
            pos_from: -160.0,
            pos_to: 0.0,
            from: 0.0,
            to: 1.0,
        }];
        new.style.backgrounds[0].fade_y = vec![FadeSegment {
            pos_from: -90.0,
            pos_to: 90.0,
            from: 1.0,
            to: 0.25,
        }];

        let patches = diff(&old, &new);
        assert_eq!(patches.len(), 1, "got {patches:?}");
        match &patches[0] {
            Patch::UpdateStyle(style) => assert_eq!(style, &new.style),
            other => panic!("expected UpdateStyle, got {other:?}"),
        }
    }

    #[test]
    fn existing_entity_node_edit_emits_an_update() {
        let mut original = entity(7, "introCrusher", 8.0, 16.0);
        original.nodes = vec![(8.0, 80.0)];
        let old = doc(vec![room("r1", vec![original])]);
        let mut new = old.clone();
        new.rooms[0].entities[0].nodes = vec![(8.0, 112.0), (32.0, 128.0)];

        let patches = diff(&old, &new);
        assert_eq!(patches.len(), 1, "got {patches:?}");
        match &patches[0] {
            Patch::UpdateEntityNodes { id, nodes } => {
                assert_eq!(*id, EntityId::new(7));
                assert_eq!(nodes, &new.rooms[0].entities[0].nodes);
            }
            other => panic!("expected UpdateEntityNodes, got {other:?}"),
        }
    }

    #[test]
    fn unchanged_populated_v4_data_has_an_empty_diff() {
        let mut original = entity(7, "wire", 8.0, 16.0);
        original.nodes = vec![(8.0, 80.0)];
        let mut populated_room = room("r1", vec![original]);
        populated_room.camera_offset_x = 2.0;
        populated_room.camera_offset_y = -1.0;
        populated_room.disable_down_transition = true;
        populated_room.triggers = vec![TriggerData {
            kind: "cameraTargetTrigger".into(),
            x: 0.0,
            y: 0.0,
            width: 32.0,
            height: 32.0,
            properties: Default::default(),
            nodes: vec![(16.0, 24.0)],
        }];
        let mut old = doc(vec![populated_room]);
        let mut backdrop = Backdrop::new("parallax");
        backdrop.fade_in = true;
        backdrop.fade_x = vec![FadeSegment {
            pos_from: -160.0,
            pos_to: 0.0,
            from: 0.0,
            to: 1.0,
        }];
        old.style.backgrounds.push(backdrop);

        assert!(diff(&old, &old.clone()).is_empty());
    }

    /// The patch sequence must be deterministic: diffing the same input repeatedly gives identical results.
    ///
    /// Previously rooms and entities both iterated a `HashSet`, so the order varied with the process's random state.
    #[test]
    fn diff_sequence_is_deterministic() {
        let make = || {
            doc((0u64..24)
                .map(|i| room(&format!("room_{i}"), vec![entity(i, "wall", 0.0, 0.0)]))
                .collect())
        };

        let old = make();
        let mut new = make();
        new.rooms.remove(3); // remove room_3
        new.rooms
            .push(room("brand_new", vec![entity(999, "door", 0.0, 0.0)]));

        let render = |p: &[Patch]| p.iter().map(|p| format!("{p:?}")).collect::<Vec<String>>();

        let expected = render(&diff(&old, &new));
        assert!(
            !expected.is_empty(),
            "sanity: this case should produce patches"
        );
        for _ in 0..16 {
            assert_eq!(
                render(&diff(&old, &new)),
                expected,
                "diff order is unstable"
            );
        }
    }
}
