//! Live V-plate descriptor and relation reads from pinned vplates/gate.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{host::SharedState, names, query_cache::Ask, ClientCatalogs, NativeSession};
use benilla_protocol::messages::ObjectType;
use benilla_ui::script::{RankTitle, UiScript};
use menilla_session::ClientCommand;
use menilla_world::{
    effects::client::Owner,
    presentation::actors::{ClientProjection, ClientTargetRing},
    runtime::source_target_ring::{ring_variant, PlayerPath, SelectorInput},
    ui::nameplates::{bar_colour, NameplateUnit, NameplateView},
};
use myth::math::Vec3;
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Copy)]
pub(crate) struct FloatingNameOptions {
    pub player: bool,
    pub npc: bool,
    pub own: bool,
    pub guild: bool,
    pub rank: bool,
}

pub(crate) struct FloatingName<'a> {
    pub guid: u64,
    pub allocation: u64,
    pub name: &'a str,
    pub detail: Option<&'a str>,
    pub flags: u32,
    pub rank: Option<RankTitle>,
    pub color: [f32; 3],
}

impl FloatingNameOptions {
    fn allows(self, owner: bool, faded: bool, targeted: bool, player: bool, dead: bool) -> bool {
        if owner {
            self.own && !faded
        } else if targeted {
            true
        } else if player {
            self.player
        } else {
            self.npc && !dead
        }
    }
}

fn camera_unit(shared: &SharedState) -> Option<(u64, [f32; 3])> {
    let (guid, _) = shared.camera_subject()?;
    let record = shared
        .objects
        .object(guid)
        .filter(|record| record.is_unit())?;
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

fn selection_palette(
    relation: &super::relations::Relations<'_>,
    unit: &super::relations::RelUnit,
    me: Option<&super::relations::RelUnit>,
    dead: bool,
) -> SelectorInput {
    if unit.is_player {
        SelectorInput::Player(PlayerPath {
            attacks_us: me.is_some_and(|me| relation.can_attack(unit, me)),
            attackable: me.is_some_and(|me| relation.can_attack(me, unit)),
            pvp: relation.is_pvp(unit),
            in_party: relation.in_party(unit.guid),
        })
    } else {
        SelectorInput::Npc {
            rank: me.map_or(3, |me| relation.reaction(unit, me)),
            dead,
        }
    }
}

impl NativeSession {
    /// CGUnit OnUpdate (0x607f60): target, the player's live melee word,
    /// and the ordinary CanAttack relation elect the one pulsing unit.
    pub(crate) fn melee_flash_target(&self) -> Option<u64> {
        let shared = self.shared.borrow();
        let target = shared.selection.guid?;
        if !shared.attack.engaged(shared.objects.self_guid()?) {
            return None;
        }
        let relations = shared.relations(&self.catalogs);
        let (me, unit) = (relations.me()?, relations.unit(target)?);
        relations.get().can_attack(&me, &unit).then_some(target)
    }

    pub(crate) fn target_ring_facts(&self, flash: Option<(u64, f32)>) -> Option<ClientTargetRing> {
        let shared = self.shared.borrow();
        let guid = shared.selection.guid?;
        let record = shared
            .objects
            .object(guid)
            .filter(|record| record.is_unit())?;
        let relations = shared.relations(&self.catalogs);
        let unit = relations.unit_of(guid, &record.fields);
        Some(ClientTargetRing {
            owner: Owner {
                guid,
                allocation: record.allocation,
            },
            relation: selection_palette(
                &relations.get(),
                &unit,
                relations.me().as_ref(),
                record.fields.unit_is_dead(),
            ),
            combat_flash: flash
                .filter(|(target, _)| *target == guid)
                .map(|(_, green)| [1., green, 0.]),
        })
    }

    /// Source ShouldShowName (0x6070a0). The native caller supplies actual
    /// body visibility and the current V-key widget gate.
    pub(crate) fn for_each_floating_name(
        &self,
        options: FloatingNameOptions,
        self_faded: bool,
        mut admitted: impl FnMut(u64, u64) -> bool,
        mut emit: impl FnMut(FloatingName<'_>) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let shared = self.shared.borrow();
        let self_guid = shared.objects.self_guid();
        let relations = shared.relations(&self.catalogs);
        let me = relations.me();
        let rel = relations.get();
        for (guid, record) in shared
            .objects
            .objects()
            .filter(|(_, object)| object.is_unit())
        {
            let fields = &record.fields;
            let is_self = self_guid == Some(guid);
            let is_player = fields.object_type() == Some(ObjectType::Player);
            let dead = fields.unit_is_dead();
            let targeted = shared.selection.guid == Some(guid);
            if !super::relations::is_selectable(Some(fields), self_guid)
                || fields.unit_is_ghost_visual()
                || !options.allows(is_self, self_faded, targeted, is_player, dead)
                || !admitted(guid, record.allocation)
            {
                continue;
            }
            let Some(name) = shared.names.resolve_unit(guid, Some(fields), Ask::Read) else {
                continue;
            };
            let detail = if is_player {
                options
                    .guild
                    .then(|| fields.player_guild_id())
                    .and_then(|guild_id| {
                        shared
                            .name_guilds
                            .read(guild_id, Ask::New(&shared.commands), |commands| {
                                let _ = commands.send(ClientCommand::GuildQuery { guild_id });
                            })
                            .map(|guild| guild.name.as_str())
                    })
            } else {
                fields
                    .object_entry()
                    .and_then(|entry| shared.names.creature_subname(entry))
                    .filter(|line| !line.trim().is_empty())
            };
            let unit = relations.unit_of(guid, fields);
            let selector = selection_palette(&rel, &unit, me.as_ref(), dead);
            emit(FloatingName {
                guid,
                allocation: record.allocation,
                name,
                detail,
                flags: if is_player {
                    fields.player_flags() & 0x0e
                } else {
                    0
                },
                rank: (is_player && options.rank).then(|| RankTitle {
                    rank: fields.player_pvp_rank().unwrap_or(0),
                    team: fields
                        .unit_race()
                        .and_then(|race| self.catalogs.race_teams.get(&race))
                        .copied()
                        .unwrap_or(-1),
                    female: fields.unit_gender() == Some(1),
                }),
                color: ring_variant(selector).color(),
            })?;
        }
        Ok(())
    }

    pub(crate) fn raid_mark_board(&self) -> [u64; 8] {
        self.shared.borrow().group.raid_targets
    }

    pub(crate) fn nameplate_draw_candidates(&self) -> Vec<(u64, u64)> {
        let shared = self.shared.borrow();
        let Some((centre, at)) = camera_unit(&shared) else {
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
        let (centre, at) = camera_unit(&shared)?;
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

pub(super) fn refresh_nameplate_colour_here(
    script: &mut UiScript,
    shared: &Rc<RefCell<SharedState>>,
    catalogs: &ClientCatalogs,
    guid: u64,
) {
    script.refresh_nameplate_colour_from(guid, || {
        let shared = shared.borrow();
        let relations = shared.relations(catalogs);
        let me = relations.me()?;
        let (unit, fields) = relations.unit_and_store(guid)?;
        let reaction = relations.get().reaction(&unit, &me);
        Some(bar_colour(
            reaction,
            fields.object_type() == Some(ObjectType::Player),
        ))
    });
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
