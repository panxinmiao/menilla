//! A scoped native input host over the actual current Myth scene and camera.
//! The scene borrow ends with this OS record; no raw engine pointer or cached
//! hover is substituted for the source press-time trace.
use super::{
    ClientCatalogs, ClientHost, host::SharedState, relations, selection, selection_click,
    spell_facts::ActualFacts, spells::targeting::UnitBindFacts,
};
use benilla_protocol::EntityKind;
use benilla_ui::script::*;
use menilla_session::world::ObjectBody;
use menilla_world::{
    WorldView,
    presentation::actors::picking::{ClientPickFacts, ClientPicking, ClientProjection},
    runtime::source_picking::{PickKey, PickKind, PickOutcome, PickRay},
};
use myth::prelude::Engine;
pub(crate) use selection_click::ClickContext;
use std::rc::Rc;
use winit::event::{MouseButton, WindowEvent};
pub(crate) mod pointer;

impl selection::TabProjection for ClientProjection {
    fn viewport(&self) -> Option<[f32; 2]> {
        Some([self.size.0 as f32, self.size.1 as f32])
    }
    fn screen(&self, p: [f32; 3]) -> Option<[f32; 2]> {
        self.screen_wow(p)
    }
}

impl ClientHost {
    pub(crate) fn seat_click_context(&mut self, context: ClickContext) {
        self.shared.borrow_mut().click.set_context(context);
    }
    pub(crate) fn seat_pick_camera(&mut self, projection: Option<ClientProjection>) {
        self.shared.borrow_mut().tab_projection =
            projection.map(|p| Rc::new(p) as Rc<dyn selection::TabProjection>);
    }
    pub(crate) fn charge_click_travel(&mut self, travel: [f32; 2]) {
        self.shared.borrow_mut().click.add_travel(travel);
    }
}

/// Pinned631 spell/targeting/pick.rs PickFlags. Candidate admission is broader
/// than CanTargetUnit: creature-type and min/max range grade the cast cursor,
/// and must not make an out-of-range body transparent to a press trace.
fn unit_pick_admits(word: u16, facts: &UnitBindFacts<'_>) -> bool {
    const UNITS: u32 = 0x18;
    const PARTY: u32 = 0x1_0000;
    const ASSIST: u32 = 0x2_0000;
    const ATTACK: u32 = 0x4_0000;
    const ALIVE: u32 = 0x10_0000;
    const DEAD: u32 = 0x20_0000;
    let mut flags = 0;
    if word & 0x878e != 0 {
        flags |= UNITS;
        if word & 0x040c != 0 {
            flags |= PARTY;
        }
        if word & 0x0500 != 0 {
            flags |= ASSIST;
        }
        if word & 0x0480 != 0 {
            flags |= ATTACK;
        }
        flags |= if word & 0x8600 != 0 { DEAD } else { ALIVE };
    }
    if word & 0x8000 != 0 {
        flags |= ASSIST;
    }
    if word & 0x0200 != 0 {
        flags |= ATTACK;
    }
    if flags & UNITS == 0 {
        return false;
    }
    if !(flags & (PARTY | ASSIST | ATTACK) == 0
        || flags & PARTY != 0 && facts.in_party
        || flags & ASSIST != 0 && facts.assistable
        || flags & ATTACK != 0 && facts.attackable)
    {
        return false;
    }
    if flags & (ALIVE | DEAD) != 0 {
        let alive = facts
            .fields
            .and_then(|f| f.unit_health())
            .is_some_and(|health| health as i32 > 0);
        if flags & if alive { ALIVE } else { DEAD } == 0 {
            return false;
        }
    }
    facts.fields.is_none_or(|f| f.unit_flags() & 0x100 == 0)
}

pub(super) fn facts(
    shared: &SharedState,
    catalogs: &ClientCatalogs,
    guid: u64,
) -> Option<ClientPickFacts> {
    let object = shared.objects.object(guid)?;
    let ObjectBody::World { kind, .. } = object.body else {
        return None;
    };
    let self_guid = shared.objects.self_guid();
    let f = &object.fields;
    let (kind, admitted, selectable) = match kind {
        EntityKind::Unit | EntityKind::Player => {
            // The ray filters candidates against SelfPlayer (0x480610); the cursor
            // then grades the hit against the caster recorded by the spell (0x6e6460).
            let targeting = &shared.spell_state.targeting;
            let picks_self = targeting.picks_self(catalogs.spells.as_ref().map(|s| &s.catalog));
            let excluded = !picks_self
                && (shared.objects.active_player() == Some(guid)
                    || relations::is_possessed_by(Some(f), self_guid));
            let admitted = !excluded
                && targeting.pending().is_none_or(|(_, _, word)| {
                    unit_pick_admits(
                        word,
                        &ActualFacts::from_state(shared).unit_facts(catalogs, guid),
                    )
                });
            (
                // Source halo priority reads signed health, not the visual
                // unit_reads_dead (Feign Death or stand-state) predicate.
                PickKind::Unit {
                    alive: !f.unit_is_dead(),
                },
                admitted,
                targeting.active() || relations::is_selectable(Some(f), self_guid),
            )
        }
        EntityKind::Corpse => (
            PickKind::Corpse {
                lootable: f.corpse_lootable(),
            },
            shared.spell_state.targeting.pending().is_none_or(|(_, _, word)| {
                let own = shared.objects.active_player()
                    .and_then(|guid| shared.objects.object(guid))
                    .map(|record| &record.fields);
                let friendly = relations::corpse_friendly(f, Some(&catalogs.factions), own);
                // The pick tests the ally arm first if both bits are set.
                let mask = if word & 0x8000 != 0 { word & !0x0200 } else { word };
                super::spells::targeting::corpse_bind(mask, f, friendly).is_some()
            }),
            true,
        ),
        EntityKind::GameObject => {
            let (_, highlighted) = super::gameobjects::pick_policy(shared, catalogs, guid)?;
            let admitted =
                shared
                    .spell_state
                    .targeting
                    .pending()
                    .map_or(true, |(id, commit, word)| {
                        word & 0x4800 != 0
                            && super::gameobjects::spell_opens(
                                shared,
                                catalogs,
                                guid,
                                id,
                                commit.item_guid(),
                            )
                    });
            (
                PickKind::Object {
                    interactive: highlighted,
                },
                admitted,
                true,
            )
        }
        _ => return None,
    };
    Some(ClientPickFacts {
        kind,
        admitted,
        selectable,
        mounted: f.unit_mount_display_id() != 0,
    })
}

type Picker<'a> =
    dyn FnMut(&SharedState, Option<[f32; 2]>) -> Option<selection_click::ClickPick> + 'a;
struct InputHost<'a> {
    host: &'a mut ClientHost,
    pick: &'a mut Picker<'a>,
    world_query_ready: bool,
}
impl CallHost for InputHost<'_> {
    fn apply(&mut self, script: &mut UiScript, call: ScriptCall) -> Option<CallTail> {
        if !self.world_query_ready && matches!(&call, ScriptCall::WorldClick(ClickCall::Arm(_))) {
            self.host.cancel_unavailable_world_arm(script);
            return Some(Box::new(|_| {}));
        }
        if !self.world_query_ready && matches!(&call, ScriptCall::WorldClick(ClickCall::Disarm)) {
            self.host.discard_world_arm(script);
            return Some(Box::new(|_| {}));
        }
        if self.host.click_call(script, &call, Some(&mut *self.pick)) {
            Some(Box::new(|_| {}))
        } else {
            self.host.apply(script, call)
        }
    }
    fn read_item(&mut self, key: ItemKey, read: &mut dyn FnMut(&dyn ItemRead)) -> bool {
        self.host.read_item(key, read)
    }
    fn read_unit_object(&mut self, guid: u64, read: &mut dyn FnMut(&dyn UnitObjectRead)) -> bool {
        self.host.read_unit_object(guid, read)
    }
    fn read_unit_tokens(&mut self, read: &mut dyn FnMut(&dyn UnitTokenObjects)) -> bool {
        self.host.read_unit_tokens(read)
    }
    fn read_unit_identity(
        &mut self,
        guid: u64,
        read: &mut dyn FnMut(&dyn UnitIdentityRead),
    ) -> bool {
        self.host.read_unit_identity(guid, read)
    }
    fn read_unit_stats(
        &mut self,
        guid: u64,
        read: &mut dyn FnMut(&dyn UnitObjectRead, &dyn CombatRead),
    ) -> bool {
        self.host.read_unit_stats(guid, read)
    }
    fn read_own_stats(&mut self, read: &mut dyn FnMut(Option<&dyn CombatRead>)) -> bool {
        self.host.read_own_stats(read)
    }
    fn read_self(&mut self, read: &mut dyn FnMut(&dyn SelfRead)) -> bool {
        self.host.read_self(read)
    }
    fn read_unit_auras(
        &mut self,
        guid: u64,
        read: &mut dyn FnMut(Option<&dyn AuraListRead>),
    ) -> bool {
        self.host.read_unit_auras(guid, read)
    }
    fn read_live(&mut self, ask: &mut live::LiveAsk<'_>) -> bool {
        self.host.read_live(ask)
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch(
    script: &mut UiScript,
    host: &mut ClientHost,
    input: &mut dyn FnMut(&mut UiScript) -> bool,
    engine: &Engine,
    world: &WorldView,
    cache: &mut ClientPicking,
    cursor: Option<[f32; 2]>,
    size: (u32, u32),
    context: selection_click::ClickContext,
    event: Option<&WindowEvent>,
) -> bool {
    let projection = world.client_camera_projection(engine, size);
    let catalogs = host.catalogs.clone();
    dispatch_trace(
        script,
        host,
        input,
        projection,
        cursor,
        context,
        world.client_pick_ready(),
        event,
        &mut |shared, ray| {
            world.client_pick_ray(engine, cache, ray, pick_guids(shared), |g| {
                facts(shared, &catalogs, g)
            })
        },
    )
}

fn pick_guids(shared: &SharedState) -> impl Iterator<Item = u64> + '_ {
    shared.objects.listed_guids().iter().copied()
}

fn object_mouseover(shared: &SharedState, catalogs: &ClientCatalogs, guid: u64) -> bool {
    shared.spell_state.targeting.active()
        || super::gameobjects::pick_policy(shared, catalogs, guid).is_some_and(|p| p.0)
}

/// The scoped input path takes a live ray tracer, never a cached hover. A
/// projection shared by its trace and world-point reconstruction keeps both at
/// one physical pixel and one camera sample.
#[allow(clippy::too_many_arguments)]
fn dispatch_trace(
    script: &mut UiScript,
    host: &mut ClientHost,
    input: &mut dyn FnMut(&mut UiScript) -> bool,
    projection: Option<ClientProjection>,
    cursor: Option<[f32; 2]>,
    context: ClickContext,
    world_query_ready: bool,
    event: Option<&WindowEvent>,
    trace: &mut dyn FnMut(&SharedState, PickRay) -> anyhow::Result<PickOutcome>,
) -> bool {
    let catalogs = host.catalogs.clone();
    host.seat_pick_camera(projection);
    host.seat_click_context(context);
    if !world_query_ready {
        host.cancel_untraced_world_arm(script);
    }
    let mut errors = Vec::new();
    let mut pick = |shared: &SharedState, at: Option<[f32; 2]>| {
        if !world_query_ready {
            return None;
        }
        let pixel = at.or(cursor)?;
        let projection = projection?;
        let ray = projection.ray(pixel)?;
        let outcome = match trace(shared, ray) {
            Ok(p) => p,
            Err(e) => {
                errors.push(format!("world press trace: {e:#}"));
                return None;
            }
        };
        let mut pick = selection_click::ClickPick::default();
        if let Some(hit) = outcome.unit {
            let PickKey::Unit(guid) = hit.key else {
                unreachable!()
            };
            pick.unit_distance = hit.distance;
            pick.refused = hit.refused;
            match hit.kind {
                PickKind::Corpse { .. } => {
                    pick.corpse = shared
                        .objects
                        .object(guid)
                        .map(|o| selection::ObjectRef::of(guid, o));
                }
                _ if !hit.refused => {
                    pick.attack_fork = super::loot::attack_fork(shared, &catalogs, guid);
                    pick.seat_unit(shared, guid);
                }
                _ => {}
            }
        }
        if let Some(hit) = outcome.object {
            let PickKey::Object(guid) = hit.key else {
                unreachable!()
            };
            pick.object = Some(guid);
            pick.object_cursor = super::gameobjects::cursor(shared, &catalogs, guid);
            pick.object_ref = shared
                .objects
                .object(guid)
                .map(|o| selection::ObjectRef::of(guid, o));
            pick.object_distance = hit.distance;
        }
        pick.world_distance = outcome.world_distance.unwrap_or(f32::INFINITY);
        pick.world_point = outcome
            .world_distance
            .and_then(|d| projection.world_hit_wow(ray, d));
        pick.ray = Some(menilla_assets::myth_to_wow(ray.direction));
        Some(pick)
    };
    // PointerFeed::world_pick uses the published unit and GameObject slots,
    // then the world occlusion distance. Both edges route a held payload.
    if matches!(event, Some(WindowEvent::MouseInput { button: MouseButton::Left, .. }))
        && script.cursor_payload().is_some()
    {
        let shared = host.shared.borrow();
        let world_pick = match pick(&shared, None) {
            Some(hit) if hit.unit.is_some()
                || hit.object.is_some_and(|guid| object_mouseover(&shared, &catalogs, guid)) =>
            {
                WorldPick::Object
            }
            Some(hit) if hit.world_distance.is_finite() => WorldPick::Terrain,
            _ => WorldPick::Nothing,
        };
        script.set_world_pick(world_pick);
    }
    let consumed = script.hosted(
        &mut InputHost {
            host,
            pick: &mut pick,
            world_query_ready,
        },
        input,
    );
    host.finish_click_record(script, &mut pick);
    if !world_query_ready {
        // Unhosted/nested calls may also have left a trace debt. It must never
        // be retried against a later camera, actor pose or world allocation.
        host.cancel_untraced_world_arm(script);
    }
    host.shared.borrow_mut().errors.extend(errors);
    consumed
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "world_input_tests.rs"]
mod tests;
