//! Live V-plate descriptor and relation reads from pinned vplates/gate.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{names, query_cache::Ask, NativeSession};
use benilla_protocol::messages::ObjectType;
use menilla_session::world::ObjectWorld;
use menilla_world::{
    presentation::actors::ClientProjection,
    ui::nameplates::{NameplateUnit, NameplateView},
};
use myth::math::Vec3;

fn camera_unit(objects: &ObjectWorld) -> Option<(u64, [f32; 3])> {
    // Same actual follow subject as native FollowCamera.
    let guid = objects.mover().or(objects.active_player())?;
    let record = objects.object(guid).filter(|record| record.is_unit())?;
    Some((guid, record.pose()?.position))
}

fn displayed_level(level: u32, drunk: u8, can_attack: bool) -> u32 {
    if (level as i32) <= 0 || drunk == 0 || !can_attack {
        return level;
    }
    // 0x7cbce0: fild + fmul a 32-bit 0.05 + 0.5, truncated to integer.
    let cut = (f64::from(drunk.min(100)) * f64::from(0.05_f32) + 0.5) as i32;
    (level as i32 - cut).max(1) as u32
}

impl NativeSession {
    pub(crate) fn nameplate_draw_candidates(&self) -> Vec<(u64, u64)> {
        let shared = self.shared.borrow();
        let Some((centre, at)) = camera_unit(&shared.objects) else {
            return Vec::new();
        };
        let at = Vec3::from_array(at);
        shared
            .objects
            .objects()
            .filter(|(guid, object)| *guid != centre && object.is_unit())
            .filter_map(|(guid, object)| {
                let position = Vec3::from_array(object.pose()?.position);
                (position.distance_squared(at) <= 400.).then_some((guid, object.allocation))
            })
            .collect()
    }

    pub(crate) fn nameplate_facts(
        &self,
        projection: ClientProjection,
        spots: impl IntoIterator<Item = (u64, u64, Vec3)>,
        unknown: &str,
    ) -> Option<(NameplateView, Vec<NameplateUnit>)> {
        let shared = self.shared.borrow();
        let (centre, at) = camera_unit(&shared.objects)?;
        let relations = shared.relations(&self.catalogs);
        let me = relations.me()?;
        let rel = relations.get();
        let player = &shared.objects.object(me.guid)?.fields;
        let player_level = player.unit_level().unwrap_or(1);
        let drunk = player.player_drunk_byte().unwrap_or(0);
        let types = names::creature_type::CreatureTypeSources {
            names: Some(&shared.names),
            forms: self.catalogs.spells.as_ref().map(|spells| &spells.forms),
            words: self.catalogs.creature_types.as_ref(),
        };
        let view = NameplateView {
            view_projection: projection.view_projection,
            camera_unit: Some((centre, menilla_assets::wow_to_myth(at) - projection.origin)),
            player_level,
            target: shared.selection.guid,
            hovered: shared.hover_guid,
            looking: shared.controller.borrow().is_looking(),
            ground_targeting: shared.spell_state.targeting.wants_location(),
        };
        let units = spots
            .into_iter()
            .filter_map(|(guid, allocation, name_point)| {
                let record = shared
                    .objects
                    .object(guid)
                    .filter(|record| record.is_unit() && record.allocation == allocation)?;
                let fields = &record.fields;
                let unit = relations.unit_of(guid, fields);
                let is_player = fields.object_type() == Some(ObjectType::Player);
                let can_attack = rel.can_attack(&me, &unit);
                let friendly = !can_attack && (!is_player || rel.can_cooperate(&me, &unit));
                let flags = fields.unit_flags();
                let suppress_created = flags & 0x200 != 0
                    && fields.unit_created_by().is_some_and(|owner| owner != 0)
                    && fields.unit_summoned_by().is_none_or(|owner| owner == 0);
                let template = fields
                    .object_entry()
                    .and_then(|entry| shared.names.creature_record(entry));
                let raid = shared.group.raid_target_index(guid);
                Some(NameplateUnit {
                    key: guid,
                    position: menilla_assets::wow_to_myth(record.pose()?.position)
                        - projection.origin,
                    name_point,
                    health: fields.unit_health().unwrap_or(0) as i32 as f32,
                    max_health: fields.unit_max_health().unwrap_or(0) as i32 as f32,
                    name: shared
                        .names
                        .resolve_unit(guid, Some(fields), Ask::Read)
                        .unwrap_or(unknown)
                        .to_owned(),
                    level: fields
                        .unit_level()
                        .map(|level| displayed_level(level, drunk, can_attack)),
                    reaction: rel.reaction(&unit, &me),
                    friendly,
                    is_player,
                    selectable: flags & (1 << 25) == 0,
                    drawn: true,
                    ghost_visual: fields.unit_is_ghost_visual(),
                    reads_dead: fields.unit_reads_dead(),
                    suppress_created,
                    totem: types.of(fields) == 11,
                    boss: names::gated_rank(template, Some(fields)) == 3,
                    raid_icon: raid.checked_sub(1),
                })
            })
            .collect();
        Some((view, units))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn nameplate_level_reduction_uses_the_source_arithmetic_and_attack_gate() {
        use super::displayed_level;
        assert_eq!(displayed_level(10, 9, true), 10);
        assert_eq!(displayed_level(10, 10, true), 9);
        assert_eq!(displayed_level(10, 255, true), 5);
        assert_eq!(displayed_level(10, 100, false), 10);
        assert_eq!(displayed_level(1, 100, true), 1);
    }
}
