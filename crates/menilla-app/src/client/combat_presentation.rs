//! Source packet/cast animation presentation, separate from spell/attack state.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{actions::Spells, names::NameCache, spells::SpellEffect};
use benilla_formats::{SpellVisualCatalog, VisualKit, VisualStages};
use benilla_protocol::{messages::AttackerState, SessionEvent};
use menilla_assets::source_creature_animation::{Request, WoundEdge, WoundRequest};
use menilla_session::world::{ObjectBody, ObjectNotice, ObjectWorld};
use menilla_world::{
    effects::client::{Owner, RenderOwner},
    presentation::actors::ActorCombatFrame,
    runtime::actor_pose::CastAnimationEvent,
    WorldView,
};
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KitStage {
    Precast,
    Cast,
    Channel,
}
/// Real presentation consequences whose downstream owner must either consume
/// them or expose them as unbound; none is a guessed hit or completed FX play.
#[derive(Clone, Debug)]
pub(crate) enum PresentationDebt {
    /// The actual native scene Entity was created at this packet place. This
    /// references a real render node, never allocates a logical object.
    RenderEntityBind {
        unit: u64,
        allocation: u64,
        entity: myth::prelude::NodeHandle,
    },
    RenderEntityRelease {
        unit: u64,
        allocation: u64,
        entity: myth::prelude::NodeHandle,
        at: u64,
    },
    /// Current CastEvent presentation survives GUID unindexing on its original
    /// still-live render Entity. Kept reactivation starts a fresh presentation.
    RetiringCombat {
        unit: u64,
        allocation: u64,
        frame: ActorCombatFrame,
        channel: u32,
        hold_spell: Option<u32>,
    },
    /// The actual object-manager world-load cut, never its announcement.
    WorldFxCut {
        at: u64,
    },
    CombatText(super::combat_text_input::CombatTextReceipt),
    CombatTextFont {
        font: Option<String>,
    },
    /// The source KitPush producer precedes CastEvents, independently of the
    /// packet stamp used by its final model resolver.
    KitPush {
        unit: u64,
        allocation: u64,
        kit_id: u32,
        at: u64,
    },
    Kit {
        unit: u64,
        allocation: u64,
        at: u64,
        spell_id: u32,
        kit_id: u32,
        kit: VisualKit,
        stage: KitStage,
        persistent: bool,
    },
    StopHold {
        unit: u64,
        allocation: u64,
        at: u64,
        spell_id: Option<u32>,
    },
    Reap {
        unit: u64,
        allocation: u64,
        at: u64,
        spell_id: u32,
        force: bool,
    },
    /// The public channel poll follows CastEvents and GO targets, with no
    /// packet place. Its stop/reap must follow a prior missile's impact too.
    ChannelCut {
        unit: u64,
        allocation: u64,
        stop_spell: Option<u32>,
        reap_spell: Option<u32>,
    },
    Sheath {
        unit: u64,
        state: u8,
    },
    /// Independent combat audio reader at SwingMessage's receive place.
    MeleeSwing {
        swing: AttackerState,
        attacker: Option<RenderOwner>,
    },
    MeleeImpact {
        swing: AttackerState,
        text_only: bool,
        natural: Option<u8>,
        attacker: Option<RenderOwner>,
        victim: Option<RenderOwner>,
        pos: Option<[f32; 3]>,
    },
    Defense {
        victim: RenderOwner,
        victim_state: u32,
    },
    SwingSlowdown {
        attacker: RenderOwner,
    },
    /// Original targets/misses/ammo/location are retained for the actual FX
    /// owner; this module never launches a projectile or impact on a timer.
    SpellGoFx(Box<super::spell_fx_receipts::GoReceipt>),
    ReleaseFx {
        unit: u64,
        allocation: Option<u64>,
        at: u64,
    },
    RebuildFx {
        unit: u64,
        allocation: u64,
        at: u64,
    },
    ChainTargetsFx(Box<super::spell_fx_receipts::GoReceipt>),
    LevelUpFx(super::unit_fx_receipts::LevelReceipt),
    MeetingStoneJoinFx { owner: Owner, at: u64 },
    AuraFxEdge {
        unit: u64,
        allocation: u64,
        at: u64,
    },
    /// A real aura-slot edge arms the pending morph, even on removal.
    MorphArm {
        unit: u64,
        allocation: u64,
        spell_id: u32,
        at: u64,
    },
}
#[derive(Clone, Copy, Debug)]
struct Hold {
    channel: bool,
    spell_id: u32,
    anim_id: u16,
}
#[derive(Default)]
struct UnitPresentation {
    allocation: u64,
    hold: Option<Hold>,
    channel: u32,
    requests: Vec<Request>,
    recompute: Option<u16>,
    prior_requests: Vec<Request>,
    prior_recompute: Option<u16>,
}
struct PendingSwing {
    attacker: RenderOwner,
    victim: Option<RenderOwner>,
    serial: u64,
    swing: AttackerState,
    defended: bool,
}
#[derive(Default)]
pub(crate) struct CombatPresentation {
    units: BTreeMap<u64, UnitPresentation>,
    pending: BTreeMap<RenderOwner, PendingSwing>,
    // Backend references from the actual RenderEntityBind receipt, not another
    // network object table. Unindexing removes only this live lookup.
    entities: BTreeMap<Owner, myth::prelude::NodeHandle>,
    feedback: Vec<super::combat::UnitCombat>,
    serial: u64,
    debts: VecDeque<PresentationDebt>,
}

#[cfg(test)]
#[path = "combat_presentation/entity_melee_tests.rs"]
mod entity_melee_tests;
fn stages(
    spells: Option<&Spells>,
    visuals: Option<&SpellVisualCatalog>,
    id: u32,
    weapon_visual: Option<u32>,
) -> Option<VisualStages> {
    let (spells, visuals) = (spells?, visuals?);
    let row = spells.catalog.get(id)?;
    let own = visuals.stages(row.visual).copied();
    if !row.ranged_slot() {
        return own;
    }
    match weapon_visual.and_then(|v| visuals.stages(v)) {
        Some(weapon) => Some(own.unwrap_or_default().merged_over_weapon(weapon)),
        None => own,
    }
}
/// PrecastVisuals::resolves at the actual send/START, including real ranged
/// fallback. The caller supplies only an equipped weapon's authored visual.
pub(crate) fn precast_resolves(
    objects: &ObjectWorld,
    spells: Option<&Spells>,
    visuals: Option<&SpellVisualCatalog>,
    unit: u64,
    id: u32,
    weapon_visual: Option<u32>,
) -> bool {
    let Some(record) = objects.object(unit) else {
        return false;
    };
    matches!(
        record.body,
        ObjectBody::World {
            kind: benilla_protocol::EntityKind::Unit | benilla_protocol::EntityKind::Player,
            ..
        }
    ) && stages(spells, visuals, id, weapon_visual).is_some()
}

/// Source WeaponVisualSrc read, without asking for or duplicating item state.
/// The callback must borrow the actual held item-template cache by entry.
pub(crate) fn ranged_weapon_visual<'a>(
    objects: &ObjectWorld,
    unit: u64,
    displays: Option<&benilla_formats::ItemDisplayCatalog>,
    held_item: impl FnOnce(u32) -> Option<&'a benilla_protocol::ItemInfo>,
) -> Option<u32> {
    let record = objects.object(unit)?;
    let ObjectBody::World { kind, .. } = &record.body else {
        return None;
    };
    let display = match kind {
        benilla_protocol::EntityKind::Unit => record.fields.unit_virtual_item_display(2),
        benilla_protocol::EntityKind::Player => record
            .fields
            .player_visible_item_entry(17)
            .filter(|&entry| entry != 0)
            .and_then(held_item)
            .map(|item| item.display_info_id),
        _ => None,
    }
    .filter(|&display| display != 0)?;
    let visual = displays?.get(display)?.spell_visual;
    (visual != 0).then_some(visual)
}
impl CombatPresentation {
    fn unit(&mut self, objects: &ObjectWorld, guid: u64) -> Option<&mut UnitPresentation> {
        let record = objects.object(guid).filter(|r| r.is_unit())?;
        let state = self.units.entry(guid).or_default();
        if state.allocation != record.allocation {
            *state = UnitPresentation {
                allocation: record.allocation,
                ..Default::default()
            };
        }
        Some(state)
    }
    pub(crate) fn clear(&mut self) {
        self.units.clear();
        self.pending.clear();
        self.entities.clear();
        self.feedback.clear();
        self.debts.clear();
    }
    /// Worldport retires old presentation ownership at this exact FIFO place.
    /// Earlier receipts still precede the cut; new packets may append after it
    /// before the native destination has finished loading.
    pub(crate) fn world_cut(&mut self) {
        self.units.clear();
        self.pending.clear();
        self.entities.clear();
        self.debts.push_back(PresentationDebt::WorldFxCut {
            at: super::group::stamp(),
        });
    }
    pub(crate) fn notice(&mut self, notice: &ObjectNotice) {
        match notice {
            ObjectNotice::Allocated(guid) => {
                self.units.remove(guid);
                self.entities.retain(|owner, _| owner.guid != *guid);
                self.pending
                    .retain(|owner, _| owner.entity.is_some() || owner.guid != *guid);
            }
            ObjectNotice::Released(guid) | ObjectNotice::Destroyed(guid) => {
                if let Some(mut state) = self.units.remove(guid) {
                    let mut requests = std::mem::take(&mut state.prior_requests);
                    requests.append(&mut state.requests);
                    self.debts.push_back(PresentationDebt::RetiringCombat {
                        unit: *guid,
                        allocation: state.allocation,
                        channel: state.channel,
                        hold_spell: state.hold.map(|h| h.spell_id),
                        frame: ActorCombatFrame {
                            cast_hold: state.hold.map(|h| h.anim_id),
                            requests,
                            swing_id: {
                                let owner = Owner {
                                    guid: *guid,
                                    allocation: state.allocation,
                                };
                                let bound = self
                                    .entities
                                    .get(&owner)
                                    .map_or(owner.unbound(), |&entity| owner.at_entity(entity));
                                self.pending.get(&bound).map(|pending| pending.serial)
                            },
                            aura_recompute: state.recompute.or(state.prior_recompute),
                            ..Default::default()
                        },
                    });
                }
                self.entities.retain(|owner, _| owner.guid != *guid);
                self.pending
                    .retain(|owner, _| owner.entity.is_some() || owner.guid != *guid);
            }
            _ => {}
        }
    }
    /// Actual kit/arrival animation lane; allocation prevents a late projectile
    /// from addressing a different unit that reused the same GUID.
    pub(crate) fn fx_request(
        &mut self,
        objects: &ObjectWorld,
        owner: menilla_world::effects::client::Owner,
        intent: menilla_assets::spell_visual::AnimationIntent,
    ) -> bool {
        self.fx_request_ordered(objects, owner, intent, false)
    }
    pub(crate) fn fx_prior_request(
        &mut self,
        objects: &ObjectWorld,
        owner: menilla_world::effects::client::Owner,
        intent: menilla_assets::spell_visual::AnimationIntent,
    ) -> bool {
        self.fx_request_ordered(objects, owner, intent, true)
    }
    fn fx_request_ordered(
        &mut self,
        objects: &ObjectWorld,
        owner: menilla_world::effects::client::Owner,
        intent: menilla_assets::spell_visual::AnimationIntent,
        prior: bool,
    ) -> bool {
        if !objects
            .object(owner.guid)
            .is_some_and(|r| r.allocation == owner.allocation)
        {
            return false;
        }
        let Some(state) = self.unit(objects, owner.guid) else {
            return false;
        };
        use menilla_assets::spell_visual::AnimationIntent as I;
        let (requests, recompute) = if prior {
            (&mut state.prior_requests, &mut state.prior_recompute)
        } else {
            (&mut state.requests, &mut state.recompute)
        };
        match intent {
            I::Recompute(id) => *recompute = Some(id),
            I::Play(anim_id) => requests.push(Request::Emote {
                anim_id,
                via_player: false,
            }),
            I::Wound => requests.push(Request::Wound(WoundRequest {
                edge: WoundEdge::Spell,
                no_wound_anim: false,
                proc11_rate_node: false,
            })),
        };
        true
    }
    pub(crate) fn queue_fx_notice(&mut self, debt: PresentationDebt) {
        if let PresentationDebt::RenderEntityBind {
            unit,
            allocation,
            entity,
        } = &debt
        {
            self.entities.insert(
                Owner {
                    guid: *unit,
                    allocation: *allocation,
                },
                *entity,
            );
        }
        self.debts.push_back(debt);
    }
    pub(super) fn owner(&self, objects: &ObjectWorld, guid: u64) -> Option<RenderOwner> {
        let record = objects.object(guid).filter(|record| record.is_unit())?;
        let owner = Owner {
            guid,
            allocation: record.allocation,
        };
        Some(
            self.entities
                .get(&owner)
                .map_or(owner.unbound(), |&node| owner.at_entity(node)),
        )
    }
    fn indexed(&self, objects: &ObjectWorld, owner: RenderOwner) -> bool {
        self.owner(objects, owner.guid) == Some(owner)
    }
    pub(crate) fn held_spell(&self, objects: &ObjectWorld, owner: RenderOwner) -> Option<u32> {
        self.indexed(objects, owner)
            .then(|| self.units.get(&owner.guid))
            .flatten()
            .filter(|unit| unit.allocation == owner.allocation)?
            .hold
            .map(|hold| hold.spell_id)
    }
    pub(crate) fn take_melee_feedback(&mut self) -> Vec<super::combat::UnitCombat> {
        std::mem::take(&mut self.feedback)
    }
    fn impact(
        &mut self,
        objects: &ObjectWorld,
        pending: PendingSwing,
        text_only: bool,
        natural: Option<u8>,
        pos: Option<[f32; 3]>,
    ) {
        // ImpactSinks::fire snapshots whether the actual victim still has Guid
        // here; the queued chat feedback later resolves that guid's UI tokens.
        if pending.swing.displayed() && pending.victim.is_some_and(|v| self.indexed(objects, v)) {
            self.feedback
                .extend(super::combat::melee_feedback(&pending.swing));
        }
        self.debts.push_back(PresentationDebt::MeleeImpact {
            swing: pending.swing,
            attacker: Some(pending.attacker),
            victim: pending.victim,
            text_only,
            natural,
            pos,
        });
    }
    pub(crate) fn retain_melee_entities(&mut self, objects: &ObjectWorld, world: &WorldView) {
        self.retain_melee_nodes(objects, |entity| world.contains_client_actor_entity(entity));
    }
    fn retain_melee_nodes(
        &mut self,
        objects: &ObjectWorld,
        alive: impl Fn(myth::prelude::NodeHandle) -> bool,
    ) {
        self.pending.retain(|owner, _| {
            owner.entity.map_or_else(
                || {
                    objects
                        .object(owner.guid)
                        .is_some_and(|r| r.allocation == owner.allocation)
                },
                &alive,
            )
        });
        self.entities.retain(|_, entity| alive(*entity));
    }
    pub(crate) fn emote_request(
        &mut self,
        objects: &ObjectWorld,
        guid: u64,
        anim_id: u16,
        via_player: bool,
    ) {
        if let Some(unit) = self.unit(objects, guid) {
            unit.requests.push(Request::Emote {
                anim_id,
                via_player,
            });
        }
    }

    pub(crate) fn melee_request(
        &mut self,
        objects: &ObjectWorld,
        owner: Owner,
        request: Request,
    ) -> bool {
        if !objects
            .object(owner.guid)
            .is_some_and(|r| r.allocation == owner.allocation)
        {
            return false;
        }
        let Some(unit) = self.unit(objects, owner.guid) else {
            return false;
        };
        unit.requests.push(request);
        true
    }
    pub(crate) fn take_debts(&mut self) -> Vec<PresentationDebt> {
        self.debts.drain(..).collect()
    }
    fn kit(
        &mut self,
        objects: &ObjectWorld,
        unit: u64,
        id: u32,
        spells: Option<&Spells>,
        visuals: Option<&SpellVisualCatalog>,
        weapon: Option<u32>,
        stage: KitStage,
    ) -> Option<VisualKit> {
        let rows = stages(spells, visuals, id, weapon)?;
        let kit_id = match stage {
            KitStage::Precast => rows.precast,
            KitStage::Cast => rows.cast,
            KitStage::Channel => rows.channel,
        };
        let kit = *visuals?.kit(kit_id)?;
        self.unit(objects, unit)?;
        self.debts.push_back(PresentationDebt::Kit {
            unit,
            allocation: objects.object(unit).map_or(0, |r| r.allocation),
            at: super::group::stamp(),
            spell_id: id,
            kit_id,
            kit,
            stage,
            persistent: stage != KitStage::Cast,
        });
        Some(kit)
    }
    fn start(
        &mut self,
        objects: &ObjectWorld,
        unit: u64,
        id: u32,
        spells: Option<&Spells>,
        visuals: Option<&SpellVisualCatalog>,
        weapon: Option<u32>,
    ) {
        let Some(state) = self.unit(objects, unit) else {
            return;
        };
        let prior = state.hold.map(|h| h.spell_id);
        self.debts.push_back(PresentationDebt::StopHold {
            unit,
            allocation: objects.object(unit).map_or(0, |r| r.allocation),
            at: super::group::stamp(),
            spell_id: None,
        });
        if let Some(spell_id) = prior {
            self.debts.push_back(PresentationDebt::Reap {
                unit,
                allocation: objects.object(unit).map_or(0, |r| r.allocation),
                at: super::group::stamp(),
                spell_id,
                force: true,
            });
        }
        if spells
            .and_then(|s| s.catalog.get(id))
            .is_some_and(|d| d.ranged_attack())
        {
            self.debts
                .push_back(PresentationDebt::Sheath { unit, state: 2 });
        }
        if let Some(anim_id) = self
            .kit(
                objects,
                unit,
                id,
                spells,
                visuals,
                weapon,
                KitStage::Precast,
            )
            .and_then(|k| k.positive_anim())
        {
            self.unit(objects, unit).unwrap().hold = Some(Hold {
                channel: false,
                spell_id: id,
                anim_id,
            });
        }
    }
    pub(crate) fn reap(&mut self, objects: &ObjectWorld, unit: u64, id: u32) {
        self.stop_hold(objects, unit, id, false);
    }
    fn stop_hold(&mut self, objects: &ObjectWorld, unit: u64, id: u32, include_channel: bool) {
        let Some(state) = self.unit(objects, unit) else {
            return;
        };
        // Fail/Reap spare the channel kit (0x614179). GO applies its own
        // channel gate before the spell-keyed stop, including auto-repeat.
        if state
            .hold
            .is_some_and(|h| h.spell_id == id && (include_channel || !h.channel))
        {
            state.hold = None;
        }
        self.debts.push_back(PresentationDebt::StopHold {
            unit,
            allocation: objects.object(unit).map_or(0, |r| r.allocation),
            at: super::group::stamp(),
            spell_id: Some(id),
        });
        self.debts.push_back(PresentationDebt::Reap {
            unit,
            allocation: objects.object(unit).map_or(0, |r| r.allocation),
            at: super::group::stamp(),
            spell_id: id,
            force: false,
        });
    }
    fn go(
        &mut self,
        objects: &ObjectWorld,
        unit: u64,
        id: u32,
        spells: Option<&Spells>,
        visuals: Option<&SpellVisualCatalog>,
        weapon: Option<u32>,
        auto_repeat: Option<u32>,
    ) {
        if self.unit(objects, unit).is_none() {
            return;
        }
        let channel = spells
            .and_then(|s| s.catalog.get(id))
            .is_some_and(|d| d.attributes_ex & 4 != 0)
            && objects
                .object(unit)
                .is_some_and(|r| r.fields.unit_channel_spell() != 0);
        if !channel {
            self.stop_hold(objects, unit, id, true);
        }
        if let Some(repeat) = auto_repeat {
            self.stop_hold(objects, unit, repeat, true);
        }
        if spells
            .and_then(|s| s.catalog.get(id))
            .is_some_and(|d| d.ranged_slot())
        {
            self.debts
                .push_back(PresentationDebt::Sheath { unit, state: 2 });
        }
        if let Some(kit) = self.kit(objects, unit, id, spells, visuals, weapon, KitStage::Cast) {
            if let Some(anim_id) = kit.anim_id {
                let request = if matches!(anim_id, 8..=10) {
                    Request::Wound(WoundRequest {
                        edge: WoundEdge::Spell,
                        no_wound_anim: false,
                        proc11_rate_node: false,
                    })
                } else {
                    Request::Emote {
                        anim_id,
                        via_player: false,
                    }
                };
                self.unit(objects, unit).unwrap().requests.push(request);
            }
        }
    }
    /// Logical PrecastEnd is deliberately not a visual Fail: a GO also writes
    /// that word, while channel/auto-repeat gates independently own its hold.
    pub(crate) fn spell_effect(
        &mut self,
        effect: &SpellEffect,
        objects: &ObjectWorld,
        spells: Option<&Spells>,
        visuals: Option<&SpellVisualCatalog>,
        weapon_visual: Option<u32>,
        auto_repeat: Option<u32>,
    ) -> bool {
        if spells.is_none() || visuals.is_none() {
            return false;
        }
        match *effect {
            SpellEffect::PrecastStart { unit, spell_id } => {
                self.start(objects, unit, spell_id, spells, visuals, weapon_visual)
            }
            SpellEffect::AbortCasting { unit, spell_id } => {
                self.reap(objects, unit, spell_id)
            }
            SpellEffect::Go {
                caster, spell_id, ..
            } => self.go(
                objects,
                caster,
                spell_id,
                spells,
                visuals,
                weapon_visual,
                auto_repeat,
            ),
            _ => return false,
        }
        true
    }
    /// Additional original packets retain data missing from a reduced cast
    /// effect. Feed once at packet ingress, not again from the frame renderer.
    pub(crate) fn event(&mut self, event: &SessionEvent, objects: &ObjectWorld) -> bool {
        match event {
            SessionEvent::PlaySpellVisual { unit, kit_id } => {
                // Capture the live allocation before later packets can release
                // or rebind the GUID. RenderEntityBind/Release share this FIFO.
                let owner = objects.object(*unit).map(|record| Owner {
                    guid: *unit,
                    allocation: record.allocation,
                });
                if let Some(owner) = owner.filter(|owner| self.entities.contains_key(owner)) {
                    self.debts.push_back(PresentationDebt::KitPush {
                        unit: owner.guid,
                        allocation: owner.allocation,
                        kit_id: *kit_id,
                        at: super::group::stamp(),
                    });
                }
            }
            SessionEvent::AttackerState(raw) => {
                let mut swing = raw.clone();
                let victim = objects.object(swing.victim).filter(|r| r.is_unit());
                swing.mark_full_block(victim.is_some());
                if let Some(attacker) = self.owner(objects, swing.attacker) {
                    self.debts.push_back(PresentationDebt::MeleeSwing {
                        attacker: Some(attacker),
                        swing: swing.clone(),
                    });
                    self.serial += 1;
                    let serial = self.serial;
                    self.debts.push_back(PresentationDebt::Sheath {
                        unit: swing.attacker,
                        state: 1,
                    });
                    let pending = PendingSwing {
                        attacker,
                        victim: self.owner(objects, swing.victim),
                        serial,
                        swing: swing.clone(),
                        defended: false,
                    };
                    if let Some(old) = self.pending.insert(attacker, pending) {
                        self.impact(objects, old, true, None, None);
                    }
                    self.unit(objects, swing.attacker)
                        .unwrap()
                        .requests
                        .push(Request::Swing {
                            hit_info: swing.hit_info,
                        });
                } else if victim.is_some_and(|r| !r.fields.unit_lootable()) {
                    let victim = self.owner(objects, swing.victim);
                    if swing.displayed() {
                        self.feedback.extend(super::combat::melee_feedback(&swing));
                    }
                    self.debts.push_back(PresentationDebt::MeleeImpact {
                        attacker: None,
                        victim,
                        swing,
                        text_only: false,
                        natural: None,
                        pos: None,
                    });
                }
            }
            SessionEvent::AttackStop { attacker, .. } => {
                if let Some(attacker) = self.owner(objects, *attacker) {
                    if let Some(old) = self.pending.remove(&attacker) {
                        self.impact(objects, old, true, None, None);
                    }
                }
            }
            SessionEvent::SpellFailedOther { caster, spell_id } => {
                self.reap(objects, *caster, *spell_id)
            }
            SessionEvent::CastResult {
                spell_id,
                success: false,
                ..
            } => {
                if let Some(unit) = objects.active_player() {
                    self.reap(objects, unit, *spell_id);
                }
            }
            SessionEvent::SpellGo { .. } => self.debts.push_back(PresentationDebt::SpellGoFx(
                Box::new(super::spell_fx_receipts::GoReceipt::capture(event, objects)),
            )),
            SessionEvent::SpellChainTargets { .. } => {
                self.debts
                    .push_back(PresentationDebt::ChainTargetsFx(Box::new(
                        super::spell_fx_receipts::GoReceipt::capture(event, objects),
                    )))
            }
            _ => return false,
        }
        true
    }
    /// Public UNIT_CHANNEL_SPELL is polled, including observers who never
    /// receive channel packets. No ranged fallback is used on this path.
    pub(crate) fn frame(
        &mut self,
        objects: &ObjectWorld,
        guid: u64,
        engaged: bool,
        spells: Option<&Spells>,
        visuals: Option<&SpellVisualCatalog>,
        names: &NameCache,
    ) -> Option<ActorCombatFrame> {
        let channel = objects.object(guid)?.fields.unit_channel_spell();
        let prev = self.unit(objects, guid)?.channel;
        if channel != prev && spells.is_some() && visuals.is_some() {
            self.unit(objects, guid)?.channel = channel;
            if channel != 0 {
                self.debts.push_back(PresentationDebt::ChannelCut {
                    unit: guid,
                    allocation: objects.object(guid).map_or(0, |r| r.allocation),
                    stop_spell: None,
                    reap_spell: (prev != 0).then_some(prev),
                });
                if let Some(anim_id) = self
                    .kit(
                        objects,
                        guid,
                        channel,
                        spells,
                        visuals,
                        None,
                        KitStage::Channel,
                    )
                    .and_then(|k| k.positive_anim())
                {
                    self.unit(objects, guid)?.hold = Some(Hold {
                        channel: true,
                        spell_id: channel,
                        anim_id,
                    });
                }
            } else {
                let state = self.unit(objects, guid)?;
                if state.hold.is_some_and(|hold| hold.spell_id == prev) {
                    state.hold = None;
                }
                self.debts.push_back(PresentationDebt::ChannelCut {
                    unit: guid,
                    allocation: objects.object(guid).map_or(0, |r| r.allocation),
                    stop_spell: Some(prev),
                    reap_spell: Some(prev),
                });
            }
        }
        let swing_id = self
            .owner(objects, guid)
            .and_then(|owner| self.pending.get(&owner))
            .map(|pending| pending.serial);
        let state = self.unit(objects, guid)?;
        let no_wound_anim = objects
            .object(guid)
            .and_then(|r| r.fields.object_entry())
            .and_then(|entry| names.creature_record(entry))
            .is_some_and(|row| row.type_flags & 8 != 0);
        let mut requests = std::mem::take(&mut state.prior_requests);
        requests.append(&mut state.requests);
        for request in &mut requests {
            if let Request::Wound(wound) = request {
                wound.no_wound_anim = no_wound_anim;
            }
        }
        Some(ActorCombatFrame {
            engaged,
            cast_hold: state.hold.map(|h| h.anim_id),
            ranged_hold: state
                .hold
                .and_then(|h| spells?.catalog.get(h.spell_id))
                .is_some_and(|d| d.ranged_attack()),
            requests,
            swing_id,
            aura_recompute: state.recompute.take().or(state.prior_recompute.take()),
            ..Default::default()
        })
    }
    /// Actual source scanner phase, after every driver and before body rebuild.
    pub(crate) fn marker_bound(
        &mut self,
        objects: &ObjectWorld,
        world: &WorldView,
        attacker: RenderOwner,
        event: &CastAnimationEvent,
    ) {
        self.tag_bound(
            objects,
            Some(world),
            attacker,
            &event.ident,
            event.world_point,
        );
    }
    // Engine-free adapter retained by source packet/kernel tests.
    #[cfg(test)]
    fn tag(&mut self, objects: &ObjectWorld, _names: &NameCache, attacker: u64, ident: &[u8; 4]) {
        if let Some(owner) = self.owner(objects, attacker) {
            self.tag_bound(objects, None, owner, ident, None);
        }
    }
    fn tag_bound(
        &mut self,
        objects: &ObjectWorld,
        world: Option<&WorldView>,
        attacker: RenderOwner,
        ident: &[u8; 4],
        pos: Option<[f32; 3]>,
    ) {
        let Some(pending) = self.pending.get_mut(&attacker) else {
            return;
        };
        if ident == b"$CPP" {
            if !pending.defended {
                pending.defended = true;
                if matches!(pending.swing.victim_state, 2 | 3 | 5 | 8) {
                    if let Some(victim) = pending.victim {
                        self.debts.push_back(PresentationDebt::Defense {
                            victim,
                            victim_state: pending.swing.victim_state,
                        });
                    }
                    pending.swing.hit_info &= !0x2;
                }
            }
            return;
        }
        let natural = match ident {
            b"$AH0" => Some(Some(0)),
            b"$AH1" => Some(Some(1)),
            b"$AH2" => Some(Some(2)),
            b"$AH3" => Some(Some(3)),
            b"$CAH" => Some(None),
            _ => None,
        };
        let Some(natural) = natural else { return };
        let pending = self.pending.remove(&attacker).unwrap();
        if matches!(pending.swing.victim_state, 0 | 2 | 6) {
            self.debts
                .push_back(PresentationDebt::SwingSlowdown { attacker });
        }
        let victim = pending
            .victim
            .and_then(|owner| super::combat_fx_input::melee_fields(objects, world, owner));
        if victim.is_some_and(|fields| fields.unit_lootable()) {
            return;
        }
        self.impact(objects, pending, false, natural, pos);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::{SpellCatalog, SpellDisplay};
    use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields};
    use std::collections::HashMap;
    const ATTACKER: u64 = 7;
    const VICTIM: u64 = 8;
    fn create(o: &mut ObjectWorld, guid: u64) {
        o.apply(&SessionEvent::ObjectCreate {
            guid,
            kind: EntityKind::Unit,
            display_id: None,
            position: [0.; 3],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[(2, 9), (22, 100), (28, 100)])
                .into_created(ObjectType::Unit),
        });
    }
    fn objects() -> ObjectWorld {
        let mut o = ObjectWorld::default();
        create(&mut o, ATTACKER);
        create(&mut o, VICTIM);
        o.apply(&SessionEvent::ObjectUpdateEnd);
        o
    }
    #[test]
    fn direct_kit_before_the_reactivated_actor_binds_is_consumed_silently() {
        let mut objects = objects();
        let allocation = objects.object(VICTIM).unwrap().allocation;
        let mut p = CombatPresentation::default();
        let mut scene = myth::prelude::Scene::new();
        p.queue_fx_notice(PresentationDebt::RenderEntityBind {
            unit: VICTIM,
            allocation,
            entity: scene.create_node(),
        });
        for notice in objects
            .apply(&SessionEvent::ObjectsRemoved(vec![VICTIM]))
            .unwrap()
        {
            p.notice(&notice);
        }
        create(&mut objects, VICTIM);
        assert_eq!(objects.object(VICTIM).unwrap().allocation, allocation);
        p.take_debts();
        assert!(p.event(
            &SessionEvent::PlaySpellVisual {
                unit: VICTIM,
                kit_id: 1064,
            },
            &objects,
        ));
        assert!(p.take_debts().is_empty());
    }
    #[test]
    fn previous_arrival_animation_precedes_current_packets_and_current_recompute_wins() {
        use menilla_assets::spell_visual::AnimationIntent as I;
        let objects = objects();
        let owner = menilla_world::effects::client::Owner {
            guid: VICTIM,
            allocation: objects.object(VICTIM).unwrap().allocation,
        };
        let mut p = CombatPresentation::default();
        assert!(p.fx_request(&objects, owner, I::Play(52)));
        assert!(p.fx_request(&objects, owner, I::Recompute(5)));
        assert!(p.fx_prior_request(&objects, owner, I::Wound));
        assert!(p.fx_prior_request(&objects, owner, I::Play(16)));
        assert!(p.fx_prior_request(&objects, owner, I::Recompute(0)));
        let frame = p
            .frame(&objects, VICTIM, false, None, None, &NameCache::default())
            .unwrap();
        assert!(matches!(
            frame.requests.as_slice(),
            [
                Request::Wound(_),
                Request::Emote { anim_id: 16, .. },
                Request::Emote { anim_id: 52, .. }
            ]
        ));
        assert_eq!(frame.aura_recompute, Some(5));
        let next = p
            .frame(&objects, VICTIM, false, None, None, &NameCache::default())
            .unwrap();
        assert!(next.requests.is_empty());
        assert_eq!(next.aura_recompute, None);
        assert!(!p.fx_prior_request(
            &objects,
            menilla_world::effects::client::Owner {
                allocation: owner.allocation + 1,
                ..owner
            },
            I::Play(16)
        ));
    }
    #[test]
    fn retirement_hands_off_pending_requests_and_hold_without_lending_them_to_reactivation() {
        use menilla_assets::spell_visual::AnimationIntent as I;
        let mut o = objects();
        let (spells, visuals) = tables();
        let owner = menilla_world::effects::client::Owner {
            guid: ATTACKER,
            allocation: o.object(ATTACKER).unwrap().allocation,
        };
        let mut p = CombatPresentation::default();
        p.spell_effect(
            &SpellEffect::PrecastStart {
                unit: ATTACKER,
                spell_id: 100,
            },
            &o,
            Some(&spells),
            Some(&visuals),
            None,
            None,
        );
        p.take_debts();
        assert!(p.fx_request(&o, owner, I::Play(16)));
        assert!(p.fx_request(&o, owner, I::Recompute(5)));
        assert!(p.fx_prior_request(&o, owner, I::Wound));
        assert!(p.fx_prior_request(&o, owner, I::Recompute(0)));
        for notice in o
            .apply(&SessionEvent::ObjectsRemoved(vec![ATTACKER]))
            .unwrap()
        {
            p.notice(&notice);
        }
        let debts = p.take_debts();
        let [PresentationDebt::RetiringCombat {
            unit,
            allocation,
            frame,
            hold_spell,
            ..
        }] = debts.as_slice()
        else {
            panic!("retirement must hand off the actual pending driver state");
        };
        assert_eq!(
            (*unit, *allocation, *hold_spell),
            (ATTACKER, owner.allocation, Some(100))
        );
        assert_eq!(frame.cast_hold, Some(52));
        assert_eq!(frame.aura_recompute, Some(5));
        assert!(matches!(
            frame.requests.as_slice(),
            [Request::Wound(_), Request::Emote { anim_id: 16, .. }]
        ));
        for notice in o.apply(&SessionEvent::ObjectsNear(vec![ATTACKER])).unwrap() {
            p.notice(&notice);
        }
        assert_eq!(o.object(ATTACKER).unwrap().allocation, owner.allocation);
        let fresh = p
            .frame(
                &o,
                ATTACKER,
                false,
                Some(&spells),
                Some(&visuals),
                &NameCache::default(),
            )
            .unwrap();
        assert!(fresh.requests.is_empty());
        assert_eq!((fresh.cast_hold, fresh.aura_recompute), (None, None));
        assert!(p.take_debts().is_empty());
    }
    fn tables() -> (Spells, SpellVisualCatalog) {
        let mut spells = Spells::empty_for_tests();
        spells.catalog = SpellCatalog::from_displays(
            [100, 200, 300]
                .into_iter()
                .map(|id| {
                    (
                        id,
                        SpellDisplay {
                            id,
                            visual: 1,
                            attributes_ex: if id == 300 { 4 } else { 0 },
                            ..Default::default()
                        },
                    )
                })
                .collect(),
        );
        let visuals = SpellVisualCatalog::from_tables(
            HashMap::from([(
                1,
                VisualStages {
                    precast: 1,
                    cast: 2,
                    channel: 3,
                    ..Default::default()
                },
            )]),
            HashMap::from([
                (
                    1,
                    VisualKit {
                        anim_id: Some(52),
                        ..Default::default()
                    },
                ),
                (
                    2,
                    VisualKit {
                        anim_id: Some(53),
                        ..Default::default()
                    },
                ),
                (
                    3,
                    VisualKit {
                        anim_id: Some(69),
                        ..Default::default()
                    },
                ),
            ]),
        );
        (spells, visuals)
    }
    fn swing(damage: u32, state: u32, hit_info: u32) -> SessionEvent {
        SessionEvent::AttackerState(AttackerState {
            attacker: ATTACKER,
            victim: VICTIM,
            damage,
            victim_state: state,
            hit_info,
            absorb: 0,
            resist: 0,
            blocked: 0,
            melee_spell_id: 0,
            school: 0,
        })
    }
    fn full_impacts(debts: &[PresentationDebt]) -> usize {
        debts
            .iter()
            .filter(|d| {
                matches!(
                    d,
                    PresentationDebt::MeleeImpact {
                        text_only: false,
                        ..
                    }
                )
            })
            .count()
    }
    #[test]
    fn actual_visual_row_is_required_and_missing_kit_animation_is_not_a_substitute_hold() {
        let o = objects();
        let (s, _) = tables();
        let mut p = CombatPresentation::default();
        assert!(!precast_resolves(&o, Some(&s), None, ATTACKER, 100, None));
        let v = SpellVisualCatalog::from_tables(
            HashMap::from([(
                1,
                VisualStages {
                    precast: 1,
                    ..Default::default()
                },
            )]),
            HashMap::from([(
                1,
                VisualKit {
                    anim_id: Some(0),
                    ..Default::default()
                },
            )]),
        );
        assert!(
            precast_resolves(&o, Some(&s), Some(&v), ATTACKER, 100, None),
            "the source logical precast requires a row, not a positive animation"
        );
        p.spell_effect(
            &SpellEffect::PrecastStart {
                unit: ATTACKER,
                spell_id: 100,
            },
            &o,
            Some(&s),
            Some(&v),
            None,
            None,
        );
        assert_eq!(
            p.frame(
                &o,
                ATTACKER,
                false,
                Some(&s),
                Some(&v),
                &NameCache::default()
            )
            .unwrap()
            .cast_hold,
            None
        );
    }
    #[test]
    fn local_abort_casting_reaps_its_matching_visual_hold_without_waiting_for_echo() {
        let o = objects();
        let (s, v) = tables();
        let mut p = CombatPresentation::default();
        for effect in [
            SpellEffect::PrecastStart {
                unit: ATTACKER,
                spell_id: 100,
            },
            SpellEffect::AbortCasting {
                unit: ATTACKER,
                spell_id: 200,
            },
        ] {
            assert!(p.spell_effect(&effect, &o, Some(&s), Some(&v), None, None));
        }
        assert_eq!(
            p.frame(
                &o,
                ATTACKER,
                false,
                Some(&s),
                Some(&v),
                &NameCache::default()
            )
            .unwrap()
            .cast_hold,
            Some(52)
        );
        assert!(p.spell_effect(
            &SpellEffect::AbortCasting {
                unit: ATTACKER,
                spell_id: 100
            },
            &o,
            Some(&s),
            Some(&v),
            None,
            None,
        ));
        assert_eq!(
            p.frame(
                &o,
                ATTACKER,
                false,
                Some(&s),
                Some(&v),
                &NameCache::default()
            )
            .unwrap()
            .cast_hold,
            None
        );
        assert!(p.take_debts().iter().any(|d| matches!(
            d,
            PresentationDebt::Reap {
                unit: ATTACKER,
                spell_id: 100,
                force: false,
                ..
            }
        )));
    }

    #[test]
    fn keyed_go_releases_only_its_hold_and_logical_end_does_not_masquerade_as_visual_fail() {
        let o = objects();
        let (s, v) = tables();
        let mut p = CombatPresentation::default();
        p.spell_effect(
            &SpellEffect::PrecastStart {
                unit: ATTACKER,
                spell_id: 100,
            },
            &o,
            Some(&s),
            Some(&v),
            None,
            None,
        );
        assert_eq!(
            p.frame(
                &o,
                ATTACKER,
                false,
                Some(&s),
                Some(&v),
                &NameCache::default()
            )
            .unwrap()
            .cast_hold,
            Some(52)
        );
        assert!(!p.spell_effect(
            &SpellEffect::PrecastEnd {
                unit: ATTACKER,
                spell_id: 100,
                tail: false,
            },
            &o,
            Some(&s),
            Some(&v),
            None,
            None
        ));
        p.spell_effect(
            &SpellEffect::Go {
                caster: ATTACKER,
                spell_id: 200,
                target: Some(VICTIM),
            },
            &o,
            Some(&s),
            Some(&v),
            None,
            None,
        );
        let frame = p
            .frame(
                &o,
                ATTACKER,
                false,
                Some(&s),
                Some(&v),
                &NameCache::default(),
            )
            .unwrap();
        assert_eq!(frame.cast_hold, Some(52));
        assert!(matches!(
            frame.requests.as_slice(),
            [Request::Emote {
                anim_id: 53,
                via_player: false
            }]
        ));
        p.spell_effect(
            &SpellEffect::Go {
                caster: ATTACKER,
                spell_id: 100,
                target: None,
            },
            &o,
            Some(&s),
            Some(&v),
            None,
            None,
        );
        assert_eq!(
            p.frame(
                &o,
                ATTACKER,
                false,
                Some(&s),
                Some(&v),
                &NameCache::default()
            )
            .unwrap()
            .cast_hold,
            None
        );
    }
    #[test]
    fn channel_is_polled_from_received_fields_and_go_preserves_it_until_matching_clear() {
        let mut o = objects();
        let (s, v) = tables();
        let mut p = CombatPresentation::default();
        o.apply(&SessionEvent::ObjectValues {
            guid: ATTACKER,
            fields: ObjectFields::from_pairs(&[(144, 300)]),
        });
        o.apply(&SessionEvent::ObjectUpdateEnd);
        assert_eq!(
            p.frame(
                &o,
                ATTACKER,
                false,
                Some(&s),
                Some(&v),
                &NameCache::default()
            )
            .unwrap()
            .cast_hold,
            Some(69)
        );
        p.spell_effect(
            &SpellEffect::Go {
                caster: ATTACKER,
                spell_id: 300,
                target: None,
            },
            &o,
            Some(&s),
            Some(&v),
            None,
            None,
        );
        assert_eq!(
            p.frame(
                &o,
                ATTACKER,
                false,
                Some(&s),
                Some(&v),
                &NameCache::default()
            )
            .unwrap()
            .cast_hold,
            Some(69)
        );
        o.apply(&SessionEvent::ObjectValues {
            guid: ATTACKER,
            fields: ObjectFields::from_pairs(&[(144, 0)]),
        });
        o.apply(&SessionEvent::ObjectUpdateEnd);
        assert_eq!(
            p.frame(
                &o,
                ATTACKER,
                false,
                Some(&s),
                Some(&v),
                &NameCache::default()
            )
            .unwrap()
            .cast_hold,
            None
        );
    }
    #[test]
    #[ignore = "requires installed original Fishing Spell and SpellVisualKit tables"]
    fn installed_fishing_recast_preserves_the_channel_pose_until_the_field_clears() {
        use benilla_protocol::field::FIELD_UNIT_CHANNEL_SPELL;
        const FISHING: u32 = 7620;
        let mut chain =
            benilla_formats::Chain::open(&benilla_formats::wow_data().unwrap()).unwrap();
        let spells = Spells::load(&mut chain).unwrap();
        let visuals = benilla_formats::load_spell_visual_catalog(&mut chain).unwrap();
        let expected = visuals.kit(830).unwrap().positive_anim().unwrap();
        let mut objects = objects();
        let mut p = CombatPresentation::default();
        let poll = |p: &mut CombatPresentation, objects: &ObjectWorld| {
            p.frame(
                objects,
                ATTACKER,
                false,
                Some(&spells),
                Some(&visuals),
                &NameCache::default(),
            )
            .unwrap()
            .cast_hold
        };
        let set_channel = |o: &mut ObjectWorld, spell| {
            o.apply(&SessionEvent::ObjectValues {
                guid: ATTACKER,
                fields: ObjectFields::from_pairs(&[(FIELD_UNIT_CHANNEL_SPELL, spell)]),
            });
            o.apply(&SessionEvent::ObjectUpdateEnd);
        };
        set_channel(&mut objects, FISHING);
        assert_eq!(poll(&mut p, &objects), Some(expected));
        p.event(
            &SessionEvent::SpellFailedOther {
                caster: ATTACKER,
                spell_id: FISHING,
            },
            &objects,
        );
        p.reap(&objects, ATTACKER, FISHING);
        p.go(
            &objects,
            ATTACKER,
            FISHING,
            Some(&spells),
            Some(&visuals),
            None,
            None,
        );
        assert_eq!(poll(&mut p, &objects), Some(expected));
        set_channel(&mut objects, 0);
        assert_eq!(poll(&mut p, &objects), None);
    }

    #[test]
    fn channel_poll_emits_unstamped_cuts_before_replacement_and_spares_another_cast_hold() {
        let mut o = objects();
        let (s, v) = tables();
        let mut p = CombatPresentation::default();
        let poll = |p: &mut CombatPresentation, o: &mut ObjectWorld, spell| {
            o.apply(&SessionEvent::ObjectValues {
                guid: ATTACKER,
                fields: ObjectFields::from_pairs(&[(144, spell)]),
            });
            o.apply(&SessionEvent::ObjectUpdateEnd);
            p.frame(
                o,
                ATTACKER,
                false,
                Some(&s),
                Some(&v),
                &NameCache::default(),
            )
            .unwrap()
        };
        poll(&mut p, &mut o, 300);
        assert!(matches!(
            p.take_debts().as_slice(),
            [
                PresentationDebt::ChannelCut {
                    unit: ATTACKER,
                    stop_spell: None,
                    reap_spell: None,
                    ..
                },
                PresentationDebt::Kit {
                    stage: KitStage::Channel,
                    spell_id: 300,
                    ..
                }
            ]
        ));
        poll(&mut p, &mut o, 100);
        assert!(matches!(
            p.take_debts().as_slice(),
            [
                PresentationDebt::ChannelCut {
                    unit: ATTACKER,
                    stop_spell: None,
                    reap_spell: Some(300),
                    ..
                },
                PresentationDebt::Kit {
                    stage: KitStage::Channel,
                    spell_id: 100,
                    ..
                }
            ]
        ));
        p.spell_effect(
            &SpellEffect::PrecastStart {
                unit: ATTACKER,
                spell_id: 200,
            },
            &o,
            Some(&s),
            Some(&v),
            None,
            None,
        );
        assert!(
            p.take_debts()
                .iter()
                .any(|d| matches!(d, PresentationDebt::StopHold { .. })),
            "ordinary packet cast cuts retain their original stamped route"
        );
        assert_eq!(
            poll(&mut p, &mut o, 0).cast_hold,
            Some(52),
            "ending channel 100 must not clear the newer spell 200 hold"
        );
        assert!(matches!(
            p.take_debts().as_slice(),
            [PresentationDebt::ChannelCut {
                unit: ATTACKER,
                stop_spell: Some(100),
                reap_spell: Some(100),
                ..
            }]
        ));
    }
    #[test]
    fn held_swing_waits_for_attack_key_hit_is_inert_and_cpp_prevents_the_wound() {
        let o = objects();
        let mut p = CombatPresentation::default();
        let names = NameCache::default();
        p.event(&swing(42, 3, 6), &o);
        assert_eq!(full_impacts(&p.take_debts()), 0);
        let frame = p.frame(&o, ATTACKER, true, None, None, &names).unwrap();
        assert!(matches!(
            frame.requests.as_slice(),
            [Request::Swing { hit_info: 6 }]
        ));
        assert!(frame.swing_id.is_some());
        p.tag(&o, &names, ATTACKER, b"$HIT");
        assert!(p.take_debts().is_empty());
        p.tag(&o, &names, ATTACKER, b"$CPP");
        assert!(matches!(
            p.take_debts().as_slice(),
            [PresentationDebt::Defense {
                victim,
                victim_state: 3
            }] if victim.guid == VICTIM
        ));
        p.tag(&o, &names, ATTACKER, b"$CAH");
        let impact = p.take_debts();
        assert_eq!(full_impacts(&impact), 1);
        assert!(matches!(
            impact.as_slice(),
            [PresentationDebt::MeleeImpact {
                swing: AttackerState { hit_info: 4, .. },
                text_only: false,
                ..
            }]
        ));
        assert!(p
            .frame(&o, VICTIM, false, None, None, &names)
            .unwrap()
            .requests
            .is_empty());
        p.tag(&o, &names, ATTACKER, b"$AH0");
        assert!(p.take_debts().is_empty());
        p.event(&swing(42, 1, 2), &o);
        p.take_debts();
        p.tag(&o, &names, ATTACKER, b"$AH3");
        assert!(matches!(
            p.take_debts().as_slice(),
            [PresentationDebt::MeleeImpact {
                swing: AttackerState { hit_info: 2, .. },
                natural: Some(3),
                ..
            }]
        ));
        assert!(
            p.frame(&o, VICTIM, false, None, None, &names)
                .unwrap()
                .requests
                .is_empty(),
            "the source impact reader applies Wound at the following driver phase, not in the scanner"
        );
        assert_eq!(
            o.object(VICTIM).unwrap().fields.unit_health(),
            Some(100),
            "presentation cannot apply packet damage to descriptor state"
        );
    }
    #[test]
    fn packet_sound_receipt_precedes_sheath_and_does_not_release_a_contact() {
        let o = objects();
        let mut p = CombatPresentation::default();
        p.event(&swing(42, 3, 0x86), &o);
        let debts = p.take_debts();
        assert!(matches!(debts.as_slice(), [
            PresentationDebt::MeleeSwing { swing: AttackerState { damage:42, victim_state:3, hit_info:0x86, .. }, attacker:Some(owner) },
            PresentationDebt::Sheath { unit: ATTACKER, state:1 }
        ] if owner.guid == ATTACKER && owner.allocation == o.object(ATTACKER).unwrap().allocation));
        assert_eq!(
            full_impacts(&debts),
            0,
            "exertion has its own packet place, never an early hit"
        );
        p.tag(&o, &NameCache::default(), ATTACKER, b"$CSS");
        assert!(
            p.take_debts().is_empty(),
            "the whoosh reader cannot release contact"
        );
        p.tag(&o, &NameCache::default(), ATTACKER, b"$CAH");
        assert_eq!(full_impacts(&p.take_debts()), 1);
    }
    #[test]
    fn supersede_and_stop_flush_only_text_while_destroyed_allocation_never_borrows_a_new_record() {
        let mut o = objects();
        let mut p = CombatPresentation::default();
        p.event(&swing(10, 1, 2), &o);
        p.take_debts();
        p.event(&swing(20, 1, 2), &o);
        let debts = p.take_debts();
        assert_eq!(full_impacts(&debts), 0);
        assert!(matches!(
            debts.as_slice(),
            [
                PresentationDebt::MeleeSwing {
                    swing: AttackerState { damage: 20, .. },
                    ..
                },
                PresentationDebt::Sheath { .. },
                PresentationDebt::MeleeImpact {
                    swing: AttackerState { damage: 10, .. },
                    text_only: true,
                    ..
                }
            ]
        ));
        p.event(
            &SessionEvent::AttackStop {
                attacker: ATTACKER,
                victim: VICTIM,
            },
            &o,
        );
        assert!(matches!(
            p.take_debts().as_slice(),
            [PresentationDebt::MeleeImpact {
                swing: AttackerState { damage: 20, .. },
                text_only: true,
                ..
            }]
        ));
        p.event(&swing(30, 1, 2), &o);
        p.take_debts();
        let old = o.object(ATTACKER).unwrap().allocation;
        for notice in o.apply(&SessionEvent::ObjectDestroyed(ATTACKER)).unwrap() {
            p.notice(&notice);
        }
        create(&mut o, ATTACKER);
        assert_ne!(o.object(ATTACKER).unwrap().allocation, old);
        p.tag(&o, &NameCache::default(), ATTACKER, b"$CAH");
        let debts = p.take_debts();
        assert!(matches!(
            debts.as_slice(),
            [PresentationDebt::RetiringCombat {
                unit: ATTACKER,
                allocation,
                ..
            }] if *allocation == old
        ));
        assert!(
            !debts
                .iter()
                .any(|debt| matches!(debt, PresentationDebt::MeleeImpact { .. })),
            "a contact marker from the new allocation cannot flush the old swing"
        );
    }
    #[test]
    fn unresolved_attacker_dispatches_in_packet_and_lootable_victim_suppresses_it() {
        let mut o = ObjectWorld::default();
        create(&mut o, VICTIM);
        let mut p = CombatPresentation::default();
        p.event(&swing(10, 1, 2), &o);
        assert_eq!(full_impacts(&p.take_debts()), 1);
        o.apply(&SessionEvent::ObjectValues {
            guid: VICTIM,
            fields: ObjectFields::from_pairs(&[(143, 1)]),
        });
        p.event(&swing(10, 1, 2), &o);
        assert!(p.take_debts().is_empty());
    }

    #[test]
    fn impact_keeps_the_received_victim_identity_across_destroy_and_same_guid_reuse() {
        for initially_held in [false, true] {
            let mut o = ObjectWorld::default();
            create(&mut o, ATTACKER);
            if initially_held {
                create(&mut o, VICTIM);
            }
            let old = o.object(VICTIM).map(|r| r.allocation);
            let mut p = CombatPresentation::default();
            p.event(&swing(42, 1, 2), &o);
            p.take_debts();
            if initially_held {
                o.apply(&SessionEvent::ObjectDestroyed(VICTIM)).unwrap();
            }
            create(&mut o, VICTIM);
            assert_ne!(old, Some(o.object(VICTIM).unwrap().allocation));
            p.tag(&o, &NameCache::default(), ATTACKER, b"$CAH");
            let debts = p.take_debts();
            let [PresentationDebt::MeleeImpact { victim, .. }] = debts.as_slice() else {
                panic!("actual one contact consequence: {debts:?}")
            };
            assert_eq!(
                victim.map(|v| v.allocation),
                old,
                "receipt cannot borrow a newly allocated victim"
            );
            assert!(
                p.frame(&o, VICTIM, false, None, None, &NameCache::default())
                    .unwrap()
                    .requests
                    .is_empty(),
                "an old swing cannot flinch the new same-guid body"
            );
        }
    }

    #[test]
    fn world_cut_keeps_receipt_fifo_and_drops_the_old_animation_owner() {
        use super::super::{combat_text_input::CombatTextReceipt, unit_fx_receipts::LevelReceipt};
        use menilla_world::{effects::client::Owner, presentation::combat_text::TextBody};
        let mut objects = objects();
        let before = Owner {
            guid: VICTIM,
            allocation: objects.object(VICTIM).unwrap().allocation,
        };
        let mut presentation = CombatPresentation::default();
        presentation.event(&swing(42, 1, 2), &objects);
        presentation.take_debts();
        let text = |owner, value: &str| {
            PresentationDebt::CombatText(CombatTextReceipt {
                target: owner,
                text: TextBody::Literal(value.into()),
                category: 0,
                color: None,
            })
        };
        presentation.queue_fx_notice(text(before, "before"));
        presentation.queue_fx_notice(PresentationDebt::LevelUpFx(LevelReceipt {
            owner: before,
            at: 1,
        }));
        presentation.world_cut();
        objects.world_load();
        create(&mut objects, ATTACKER);
        create(&mut objects, VICTIM);
        let after = Owner {
            guid: VICTIM,
            allocation: objects.object(VICTIM).unwrap().allocation,
        };
        assert_ne!(before, after);
        presentation.queue_fx_notice(text(after, "after"));
        presentation.queue_fx_notice(PresentationDebt::LevelUpFx(LevelReceipt {
            owner: after,
            at: 2,
        }));
        presentation.tag(&objects, &NameCache::default(), ATTACKER, b"$CAH");
        let debts = presentation.take_debts();
        let [PresentationDebt::CombatText(old), PresentationDebt::LevelUpFx(old_level), PresentationDebt::WorldFxCut { .. }, PresentationDebt::CombatText(new), PresentationDebt::LevelUpFx(new_level)] =
            debts.as_slice()
        else {
            panic!("all receipts must keep their actual place around the cut: {debts:?}");
        };
        assert_eq!(old.target, before);
        assert_eq!(old_level.owner, before);
        assert_eq!(new.target, after);
        assert_eq!(new_level.owner, after);
        assert!(
            presentation
                .frame(&objects, ATTACKER, false, None, None, &NameCache::default())
                .unwrap()
                .requests
                .is_empty(),
            "the old swing and its request cannot enter a replacement allocation"
        );
    }
}
