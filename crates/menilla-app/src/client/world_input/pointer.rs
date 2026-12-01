//! Pinned631 world cursor/highlight facts from the same canonical press picker.
//! This reads existing relation/loot/GO policies; it never elects a target or
//! changes an object's fields to manufacture an interaction affordance.
use super::*;
use crate::client::gameobjects::npc::{self, ServiceArm};
use menilla_world::{
    effects::client::Owner,
    environment::reticle::GroundReticle,
    runtime::source_picking::TargetPickOutcome,
    ui::{world_hover::UnitHover, StockUi},
};

#[derive(Clone, Debug)]
pub(crate) struct Facts {
    pub stem: String,
    pub hovered: Option<Owner>,
    pub selected: Option<Owner>,
    pub targeting: bool,
    pub reticle: Option<GroundReticle>,
}
impl Default for Facts {
    fn default() -> Self {
        Self {
            stem: "Point".into(),
            hovered: None,
            selected: None,
            targeting: false,
            reticle: None,
        }
    }
}
fn identity(s: &SharedState, guid: u64) -> Option<Owner> {
    Some(Owner {
        guid,
        allocation: s.objects.object(guid)?.allocation,
    })
}
fn loot_stem(auto_loot: bool, shift: bool, unable: bool) -> String {
    let stem = if auto_loot != shift {
        "LootAll"
    } else {
        "Pickup"
    };
    stemmed(stem, unable)
}
fn stemmed(stem: &str, unable: bool) -> String {
    if unable && stem != "Point" {
        format!("Unable{stem}")
    } else {
        stem.into()
    }
}
fn unit_cursor(
    s: &SharedState,
    c: &ClientCatalogs,
    guid: u64,
    shift: bool,
    dist_sq: f32,
) -> Option<String> {
    let object = s.objects.object(guid)?;
    let me = s.objects.object(s.objects.active_player()?)?;
    let held = s.loot_latch.0;
    let auto = s.cvars.flag("AutoInteract").unwrap_or(false)
        && me.fields.unit_health().unwrap_or(0) > 0
        && !s.objects.control_lost
        && s.objects
            .mover()
            .is_none_or(|mover| Some(mover) == s.objects.active_player());
    let auto_loot = s.cvars.flag("autoLootDefault").unwrap_or(false);
    if matches!(
        object.body,
        ObjectBody::World {
            kind: EntityKind::Corpse,
            ..
        }
    ) {
        if object.fields.corpse_lootable() {
            return Some(loot_stem(
                auto_loot,
                shift,
                !(held == Some(guid) || held.is_none() && (auto || dist_sq <= 25.)),
            ));
        }
        return (object.fields.corpse_pvp_insignia()
            && s.action_state.learned.skin_player_corpse.is_some())
        .then(|| stemmed("Skin", dist_sq > 25.));
    }
    let reach =
        (me.fields.unit_combat_reach() + object.fields.unit_combat_reach() + 1.333_33).max(5.);
    if object.fields.unit_is_dead() {
        if object.fields.unit_lootable() {
            return Some(loot_stem(
                auto_loot,
                shift,
                !(held == Some(guid) || held.is_none() && (auto || dist_sq <= reach * reach)),
            ));
        }
        return (object.fields.unit_flags() & 0x0400_0000 != 0
            && s.action_state.learned.skinning.is_some())
        .then(|| stemmed("Skin", dist_sq > reach * reach));
    }
    let relations = s.relations(c);
    let (a, b) = relations.me().zip(relations.unit(guid))?;
    if relations.get().can_interact(&a, &b) {
        let stem = match npc::service_arm(
            object.fields.unit_npc_flags(),
            s.quest_statuses.status(guid),
        )? {
            ServiceArm::Vendor => "Pickup",
            ServiceArm::FlightMaster => "Taxi",
            ServiceArm::Trainer => "Trainer",
            ServiceArm::Innkeeper => "Interact",
            ServiceArm::Banker | ServiceArm::Auctioneer => "Buy",
            _ => "Speak",
        };
        return Some(stemmed(stem, dist_sq > 30.864));
    }
    if relations.get().can_attack(&a, &b)
        && !me.fields.is_dead_or_ghost()
        && me.fields.unit_mount_display_id() == 0
        && me.fields.unit_flags() & 0x20000 == 0
        && !s.objects.control_lost
    {
        return Some(stemmed("Attack", dist_sq > 109.2025));
    }
    None
}
fn winner(s: &SharedState, c: &ClientCatalogs, pick: TargetPickOutcome) -> Option<u64> {
    // Source ObjectPicker publishes only eligible GO targets; a standing word
    // forks before ordinary mouseover eligibility. The press picker remains
    // broader and must keep the same physical refused hits for click routing.
    let go = pick
        .object
        .filter(|go| {
            let PickKey::Object(guid) = go.key else {
                return false;
            };
            s.spell_state.targeting.active()
                || super::super::gameobjects::pick_policy(s, c, guid).is_some_and(|p| p.0)
        })
        .filter(|go| pick.unit.is_none_or(|unit| go.distance < unit.distance));
    if let Some(go) = go {
        let PickKey::Object(guid) = go.key else {
            return None;
        };
        return Some(guid);
    }
    let unit = pick.unit.filter(|u| !u.refused)?;
    let PickKey::Unit(guid) = unit.key else {
        return None;
    };
    let object = s.objects.object(guid)?;
    if matches!(unit.kind, PickKind::Corpse { .. })
        && object.fields.corpse_is_bones()
        && !object.fields.corpse_lootable()
    {
        return None;
    }
    Some(guid)
}

/// The picked object takes precedence over the ground verdict (0x4828d0).
/// Unlike ray admission, the cast cursor grades the object from the record's caster.
fn cast_on_hover(s: &SharedState, c: &ClientCatalogs, guid: u64) -> Option<bool> {
    let (id, commit, word) = s.spell_state.targeting.pending()?;
    let object = s.objects.object(guid)?;
    let ObjectBody::World { kind, .. } = object.body else {
        return None;
    };
    match kind {
        EntityKind::GameObject if word & 0x4800 != 0 => {
            Some(super::super::gameobjects::can_target_pending(s, c, guid))
        }
        EntityKind::Player | EntityKind::Unit if s.spell_state.targeting.wants_unit() => Some(
            ActualFacts::from_state(s)
                .with_caster_context(c, true, commit.unit_caster(), |ctx| {
                    s.spell_state.can_target_cursor(guid, ctx)
                })
                .unwrap_or(false),
        ),
        EntityKind::Corpse if word & 0x8600 != 0 => Some(
            ActualFacts::from_state(s)
                .with_caster_context(c, true, commit.unit_caster(), |ctx| {
                    let friendly = relations::corpse_friendly(
                        &object.fields,
                        Some(&c.factions),
                        Some(ctx.caster.fields),
                    );
                    super::super::spells::targeting::corpse_bind(word, &object.fields, friendly)
                        .is_some()
                        && ctx
                            .spells
                            .and_then(|spells| spells.catalog.get(id))
                            .is_none_or(|d| {
                                ctx.corpse_range_refusal(d, guid, &s.spell_state.modifiers)
                                    .is_none()
                            })
                })
                .unwrap_or(false),
        ),
        _ => None,
    }
}

fn read(host: &ClientHost, hovered: Option<u64>, shift: bool, dist_sq: Option<f32>) -> Facts {
    let s = host.shared.borrow();
    let targeting = s.spell_state.targeting.shown();
    let selected = s
        .selection
        .lit
        .and_then(|o| identity(&s, o.guid).filter(|live| live.allocation == o.allocation));
    let stem = hovered
        .filter(|_| !targeting)
        .and_then(|guid| {
            let object = s.objects.object(guid)?;
            let distance = dist_sq?;
            if matches!(
                object.body,
                ObjectBody::World {
                    kind: EntityKind::GameObject,
                    ..
                }
            ) {
                super::super::gameobjects::cursor_at_distance(
                    &s,
                    &host.catalogs,
                    guid,
                    Some(distance),
                )
                .map(|go| stemmed(go.stem, go.unable))
            } else {
                unit_cursor(&s, &host.catalogs, guid, shift, distance)
            }
        })
        .unwrap_or_else(|| "Point".into());
    Facts {
        stem,
        hovered: hovered.and_then(|g| identity(&s, g)),
        selected,
        targeting,
        reticle: None,
    }
}

/// One real world trace after the scene's pose settlement. Hover publication
/// precedes stock callbacks; the final cursor/selection reads their results.
pub(crate) fn pick_at(
    engine: &Engine,
    world: &WorldView,
    host: &ClientHost,
    cache: &mut ClientPicking,
    pixel: [f32; 2],
) -> anyhow::Result<Option<TargetPickOutcome>> {
    let Some(ray) = world
        .client_camera_projection(engine, engine.size())
        .and_then(|projection| projection.ray(pixel))
    else {
        return Ok(None);
    };
    let s = host.shared.borrow();
    world
        .client_pick_targets_ray(engine, cache, ray, super::pick_guids(&s), |guid| {
            super::facts(&s, &host.catalogs, guid)
        })
        .map(Some)
}

fn location_trace(
    engine: &Engine,
    world: &WorldView,
    host: &ClientHost,
    cache: &mut ClientPicking,
    pixel: [f32; 2],
    word: u16,
) -> anyhow::Result<(Option<TargetPickOutcome>, Option<myth::prelude::Vec3>)> {
    let Some(ray) = world
        .client_camera_projection(engine, engine.size())
        .and_then(|projection| projection.ray(pixel))
    else {
        return Ok((None, None));
    };
    let s = host.shared.borrow();
    let targets = (word & 0xcf8e != 0).then(|| super::pick_guids(&s));
    let outcome = world.client_pick_ray(
        engine,
        cache,
        ray,
        targets.into_iter().flatten().filter(|&guid| {
            let Some(record) = s.objects.object(guid) else {
                return false;
            };
            match record.body {
                ObjectBody::World {
                    kind: EntityKind::GameObject,
                    ..
                } => word & 0x4800 != 0,
                ObjectBody::World {
                    kind: EntityKind::Corpse,
                    ..
                } => word & 0x8600 != 0,
                _ => word & 0x878e != 0,
            }
        }),
        |guid| super::facts(&s, &host.catalogs, guid),
    )?;
    Ok((
        Some(outcome.into()),
        outcome
            .world_distance
            .map(|distance| ray.origin + ray.direction * distance),
    ))
}

/// Read the same live range verdict for the cursor and decal. Hover is advisory
/// and does not affect BindLocation or what the server can accept.
fn location_preview(
    host: &ClientHost,
    world: &WorldView,
    engine: &Engine,
    point: myth::prelude::Vec3,
) -> Option<GroundReticle> {
    use benilla_formats::{RangeTargets, RangeUnit};
    let s = host.shared.borrow();
    let (id, commit, word) = s.spell_state.targeting.pending()?;
    if word & 0x60 == 0 {
        return None;
    }
    let active = s.objects.active_player();
    let caster = commit.unit_caster().or(active);
    let spells = host.catalogs.spells.as_ref();
    let spell = spells.and_then(|spells| spells.catalog.get(id));
    let modifiers = &s.spell_state.modifiers;
    let acceptable = caster.is_some_and(|caster| {
        let Some(position) = engine
            .scene_manager
            .get_scene(world.client_actor_scene_handle())
            .and_then(|scene| {
                menilla_world::runtime::source_visibility::live_world(
                    scene,
                    world.client_actor_entity(caster)?,
                )
            })
            .map(|world| world.translation)
        else {
            return false;
        };
        let Some((spell, row)) = spell.zip(spells).and_then(|(spell, spells)| {
            spells.ranges.get(spell.range_index).map(|row| (spell, row))
        }) else {
            return true;
        };
        let facts = ActualFacts::from_state(&s);
        let range_caster = if active == Some(caster) {
            facts.range_caster()
        } else {
            facts
                .range_unit(caster)
                .unwrap_or_else(|| RangeUnit::still(1.5))
        };
        let targets = RangeTargets {
            target: None,
            attack_target: s
                .attack
                .attack_target(caster)
                .and_then(|target| facts.range_unit(target)),
        };
        let (min, max) = modifiers
            .min_max_range(spell, Some(row), range_caster, targets)
            .unwrap_or_default();
        let distance = point.distance_squared(position.into());
        min * min <= distance && distance <= max * max
    });
    let level = active
        .and_then(|guid| s.objects.object(guid))
        .and_then(|object| object.fields.unit_level())
        .unwrap_or(1);
    let radius = spell.zip(spells).map_or(0., |(spell, spells)| {
        let candidate = |slot| {
            let index = spell.effect_radius_index[slot];
            if index == 0 {
                return 0.;
            }
            spells
                .radii
                .get(index)
                .map_or(0., |row| row.radius + level as f32 * row.per_level)
        };
        let first = candidate(0);
        let second = candidate(1);
        let radius = if first > second { first } else { second };
        modifiers
            .apply_float(spell, crate::client::spells::mods::OP_RADIUS, radius)
            .min(20.)
    });
    Some(GroundReticle {
        point,
        radius,
        acceptable,
    })
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn frame(
    ui: &mut StockUi<ClientHost>,
    engine: &Engine,
    world: Option<&WorldView>,
    cache: &mut ClientPicking,
    position: Option<[f32; 2]>,
    looking: bool,
    covered: bool,
    shift: bool,
) -> anyhow::Result<Facts> {
    frame_impl(
        ui,
        engine,
        world,
        cache,
        position,
        looking,
        covered,
        shift,
        #[cfg(all(
            not(target_arch = "wasm32"),
            any(feature = "test-support", feature = "rdg-profile")
        ))]
        &mut |_, _| {},
    )
}

#[cfg(all(
    not(target_arch = "wasm32"),
    any(feature = "test-support", feature = "rdg-profile")
))]
#[allow(clippy::too_many_arguments)]
pub(crate) fn frame_profiled(
    ui: &mut StockUi<ClientHost>,
    engine: &Engine,
    world: Option<&WorldView>,
    cache: &mut ClientPicking,
    position: Option<[f32; 2]>,
    looking: bool,
    covered: bool,
    shift: bool,
    record: &mut dyn FnMut(&'static str, std::time::Duration),
) -> anyhow::Result<Facts> {
    frame_impl(
        ui, engine, world, cache, position, looking, covered, shift, record,
    )
}

#[allow(clippy::too_many_arguments)]
fn frame_impl(
    ui: &mut StockUi<ClientHost>,
    engine: &Engine,
    world: Option<&WorldView>,
    cache: &mut ClientPicking,
    position: Option<[f32; 2]>,
    looking: bool,
    covered: bool,
    shift: bool,
    #[cfg(all(
        not(target_arch = "wasm32"),
        any(feature = "test-support", feature = "rdg-profile")
    ))]
    record: &mut dyn FnMut(&'static str, std::time::Duration),
) -> anyhow::Result<Facts> {
    let over_ui = position.is_some_and(|p| ui.hit_test_pixel(p));
    let (pick, ground_point) = if !looking && !covered && !over_ui {
        match world.zip(position) {
            Some((world, pixel)) => {
                #[cfg(all(
                    not(target_arch = "wasm32"),
                    any(feature = "test-support", feature = "rdg-profile")
                ))]
                let started = std::time::Instant::now();
                let word = ui
                    .host
                    .shared
                    .borrow()
                    .spell_state
                    .targeting
                    .pending()
                    .map_or(0, |(_, _, word)| word);
                let result = if word & 0x60 != 0 {
                    location_trace(engine, world, &ui.host, cache, pixel, word)
                } else {
                    pick_at(engine, world, &ui.host, cache, pixel).map(|pick| (pick, None))
                };
                #[cfg(all(
                    not(target_arch = "wasm32"),
                    any(feature = "test-support", feature = "rdg-profile")
                ))]
                record("pointer_pick_at", started.elapsed());
                result?
            }
            None => (None, None),
        }
    } else {
        (None, None)
    };
    #[cfg(all(
        not(target_arch = "wasm32"),
        any(feature = "test-support", feature = "rdg-profile")
    ))]
    let facts_started = std::time::Instant::now();
    // A real stock nameplate's current hover is the source plate picker. A
    // retired plate's leave has already cleared this VM-owned GUID.
    let hovered = if !looking && !covered {
        ui.hovered_nameplate()
    } else {
        None
    }
    .or_else(|| pick.and_then(|p| winner(&ui.host.shared.borrow(), &ui.host.catalogs, p)));
    let dist_sq = world.zip(hovered).and_then(|(world, guid)| {
        let scene = engine
            .scene_manager
            .get_scene(world.client_actor_scene_handle())?;
        let active = ui.host.shared.borrow().objects.active_player()?;
        let me = menilla_world::runtime::source_visibility::live_world(
            scene,
            world.client_actor_entity(active)?,
        )?;
        let target = menilla_world::runtime::source_visibility::live_world(
            scene,
            world.client_actor_entity(guid)?,
        )?;
        Some(me.translation.distance_squared(target.translation))
    });
    let hover = hovered.and_then(|guid| identity(&ui.host.shared.borrow(), guid));
    ui.host.shared.borrow_mut().hover_guid = hover.map(|o| o.guid);
    let unit = {
        let s = ui.host.shared.borrow();
        hover.and_then(|owner| {
            s.objects
                .object(owner.guid)
                .filter(|r| r.is_unit())
                .map(|record| UnitHover {
                    unit: crate::client::world::live_state(
                        &s.objects,
                        owner.guid,
                        &ui.host.catalogs,
                        &s.names,
                        None,
                        false,
                    ),
                    target: record.fields.unit_target().unwrap_or(0),
                })
        })
    };
    #[cfg(all(
        not(target_arch = "wasm32"),
        any(feature = "test-support", feature = "rdg-profile")
    ))]
    record("pointer_hover_facts", facts_started.elapsed());
    #[cfg(all(
        not(target_arch = "wasm32"),
        any(feature = "test-support", feature = "rdg-profile")
    ))]
    let hover_started = std::time::Instant::now();
    if unit.is_some() {
        ui.sync_world_hover(unit);
    } else if let Some(owner) = hover {
        let (corpse, floating) = {
            let s = ui.host.shared.borrow();
            let record = s
                .objects
                .object(owner.guid)
                .expect("hover was just validated");
            (
                matches!(
                    record.body,
                    ObjectBody::World {
                        kind: EntityKind::Corpse,
                        ..
                    }
                ),
                record.fields.gameobject_type_id() == 5
                    && s.gameobjects
                        .of(&record.fields)
                        .is_some_and(|t| t.floating_tooltip),
            )
        };
        ui.sync_world_object_hover(owner.guid, corpse, floating);
    } else {
        ui.sync_world_hover(None);
    }
    #[cfg(all(
        not(target_arch = "wasm32"),
        any(feature = "test-support", feature = "rdg-profile")
    ))]
    record("pointer_hover_ui", hover_started.elapsed());
    #[cfg(all(
        not(target_arch = "wasm32"),
        any(feature = "test-support", feature = "rdg-profile")
    ))]
    let result_started = std::time::Instant::now();
    let mut facts = read(&ui.host, hovered, shift, dist_sq);
    if let Some(world) = world.filter(|_| !looking && !covered && !over_ui) {
        facts.reticle =
            ground_point.and_then(|point| location_preview(&ui.host, world, engine, point));
    }
    if facts.targeting && !covered && !over_ui {
        let shared = ui.host.shared.borrow();
        let able = hovered
            .and_then(|guid| cast_on_hover(&shared, &ui.host.catalogs, guid))
            .unwrap_or_else(|| facts.reticle.is_some_and(|preview| preview.acceptable));
        facts.stem = stemmed("Cast", !able);
        if let Some(preview) = &mut facts.reticle {
            preview.acceptable = able;
        }
    }
    #[cfg(all(
        not(target_arch = "wasm32"),
        any(feature = "test-support", feature = "rdg-profile")
    ))]
    record("pointer_hover_result", result_started.elapsed());
    Ok(facts)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) mod tests;
