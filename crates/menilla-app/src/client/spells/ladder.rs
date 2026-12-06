//! Ordinary player TryCast/ArmCast/SendCast continuation ladder, pinned631.
//! Each stage returns to the real Lua host before the next stage re-reads state.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::actions::Spells;
use super::super::selection::ObjectRef;
use super::*;
use benilla_formats::{RangeUnit, SpellDisplay};
use benilla_protocol::messages::{CorpseTarget, HeldTargets, UseItemTarget};
use crossbeam_channel::Sender;
use menilla_session::{world::ObjectWorld, ClientCommand};
use std::time::Instant;

pub(crate) struct CastContext<'a> {
    pub spells: Option<&'a Spells>,
    pub objects: &'a ObjectWorld,
    /// Object whose position, range and relations this cast reads.
    pub actor: Option<u64>,
    pub caster: validator::CasterState<'a>,
    pub selection: Option<u64>,
    pub auto_self_cast: bool,
    pub engaged: bool,
    pub loot_guid: Option<u64>,
    pub permitted: bool,
    pub level: SpellLevel<'a>,
    pub knows: &'a dyn Fn(u32) -> bool,
    pub standing: &'a dyn Fn(u32) -> i32,
    pub pet_learn: &'a dyn Fn(u64, u32) -> Option<validator::PetLearn>,
    /// Source reagent/tool/equipment/ammunition inventory walk, borrowing the
    /// actual held item objects and template cache. None is a genuine pass.
    pub inventory_refusal: &'a dyn Fn(&SpellDisplay) -> Option<(u8, Option<u32>)>,
    pub unit_bind: &'a dyn Fn(Option<&SpellDisplay>, u16, u64) -> Option<u16>,
    pub range_caster: RangeUnit,
    pub range_unit: &'a dyn Fn(u64) -> Option<RangeUnit>,
    /// The source reporter's precise early exits (DONT_REPORT, missing form/item).
    pub report_reaches: &'a dyn Fn(u32, u8, Option<u32>) -> bool,
    pub precast_resolves: &'a dyn Fn(u64, u32) -> bool,
    pub item_record: &'a dyn Fn(u32) -> Option<&'a benilla_protocol::messages::ItemInfo>,
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct Attempt {
    pub spell_id: u32,
    pub commit: CastCommit,
    bound: Option<BoundCandidate>,
    pub now: Instant,
    pub on_self: bool,
    pub attack_guid: Option<u64>,
    pub control_lost: bool,
    pub fill: u32,
    pub word: u16,
    pub initial: Target,
}
#[derive(Clone, Copy, Debug)]
enum BoundCandidate {
    GameObject(u64),
    Unit(u64),
    PetPress { target: Option<u64>, picked: bool },
    Body(ObjectRef),
}
#[derive(Clone, Copy, Debug)]
pub(crate) enum CastStage {
    /// TryCast's Effect[0] == ATTACK fork, after its dead rung and before loot,
    /// cursor, in-flight, cooldown, power and requirement checks.
    AttackToggle,
    AttackPick(Attempt),
    Pushed(Attempt),
    Arm(Attempt),
    Send(Attempt),
    Sent {
        attempt: Attempt,
        spell_id: u32,
    },
    AutoRepeatStop {
        attempt: Attempt,
        spell_id: u32,
    },
    RangeRefused {
        attempt: Attempt,
        record: u32,
        word: u16,
        reason: u8,
        reaches: bool,
        standing: targeting::StandingWord,
    },
    /// BindTarget has emptied its own standing word; the signal precedes this send.
    CursorSend {
        now: Instant,
        /// BindLocation and trade-slot binding retest the word after Changed's listeners.
        reread_word: bool,
    },
    /// A cursor sends only the source cursor tail, never a synthetic TryCast attempt.
    CursorSent {
        spell_id: u32,
        now: Instant,
    },
    CursorRangeRefused {
        spell_id: u32,
        commit: CastCommit,
        word: u16,
        in_slot: bool,
        shown: bool,
        reason: u8,
        reaches: bool,
    },
    AttackTail(Attempt),
    Returned,
    Refused {
        spell_id: u32,
        reason: u8,
        reaches: bool,
        at_arm: bool,
    },
}
impl CastStage {
    /// Arm and range fallback keep the press's caster. Cursor binds use the
    /// current record, which a synchronous listener may have replaced.
    pub(crate) fn caster(self, state: &SpellState) -> Option<u64> {
        match self {
            Self::Pushed(a)
            | Self::Arm(a)
            | Self::AttackPick(a)
            | Self::AttackTail(a)
            | Self::RangeRefused { attempt: a, .. } => a.commit.unit_caster(),
            Self::Send(_) | Self::CursorSend { .. } => state
                .pending
                .record_send()
                .and_then(|s| s.commit.unit_caster()),
            Self::CursorRangeRefused { commit, .. } => commit.unit_caster(),
            _ => None,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Implicit,
    Parked(u64),
    Unit(u64),
    Partial { unit: u64, word: u16 },
    Item(u64),
    Object(u64),
    Cursor(u16),
    Refused(u8),
    RefusedAtArm(u8),
}
impl CastContext<'_> {
    fn def(&self, id: u32) -> Option<&SpellDisplay> {
        self.spells.and_then(|s| s.catalog.get(id))
    }
    fn selected(&self, a: Attempt) -> Option<u64> {
        if let Some(BoundCandidate::PetPress { target, .. }) = a.bound {
            return target;
        }
        if let Some(BoundCandidate::Unit(guid)) = a.bound {
            return Some(guid);
        }
        if let Some(BoundCandidate::Body(body)) = a.bound {
            return self
                .objects
                .object(body.guid)
                .filter(|record| record.allocation == body.allocation)
                .map(|_| body.guid);
        }
        if a.on_self {
            self.caster.guid
        } else {
            self.selection
        }
    }
    pub(crate) fn resolve(
        &self,
        a: Attempt,
        word: u16,
        record: u32,
        binds: bool,
        mods: &SpellModifiers,
        candidate: bool,
        own_word: bool,
    ) -> Target {
        let arm = self.def(a.spell_id);
        let def = self.def(record);
        let object = match a.bound {
            Some(BoundCandidate::GameObject(guid)) => Some(guid),
            _ => None,
        }
        .or(match a.commit {
            CastCommit::Item { on_object, .. } => on_object,
            _ => None,
        });
        let selected = self.selected(a).filter(|_| candidate && object.is_none());
        if candidate && selected.is_none() && matches!(a.bound, Some(BoundCandidate::Body(_))) {
            return Target::Refused(0x09);
        }
        if let Some(guid) = object {
            if candidate && binds && (own_word || word & 0x4800 != 0) {
                return Target::Object(guid);
            }
        }
        if arm.is_none() {
            return selected.map_or(Target::Implicit, Target::Unit);
        }
        if word == 0 {
            return Target::Implicit;
        }
        if arm.is_some_and(|d| d.implicit_target_a1 == 16) {
            return Target::Cursor(word | 0x40);
        }
        if arm.is_some_and(|d| d.targets_main_hand_item()) {
            if !self.caster.active {
                return Target::RefusedAtArm(0x2d);
            }
            let main = self
                .caster
                .fields
                .player_inv_slot(15)
                .filter(|g| self.objects.object(*g).is_some());
            match main.filter(|_| binds) {
                Some(g) if word & 0x4010 != 0 && word & !0x4010 == 0 => return Target::Item(g),
                None => return Target::RefusedAtArm(0x2d),
                _ => {}
            }
        }
        let held = selected.is_some_and(|g| self.objects.object(g).is_some());
        let long = arm.is_some_and(|d| {
            self.spells.is_some_and(|s| {
                mods.min_max_range(
                    d,
                    s.ranges.get(d.range_index),
                    self.range_caster,
                    benilla_formats::RangeTargets {
                        target: None,
                        attack_target: None,
                    },
                )
                .is_some_and(|(_, max)| max > 100.)
            })
        });
        if let Some(g) = selected.filter(|_| !self.auto_self_cast && long && !held) {
            return Target::Parked(g);
        }
        const UNIT_BITS: u16 = 2 | 4 | 8 | 0x80 | 0x100 | 0x200 | 0x400 | 0x8000;
        if word & !UNIT_BITS != 0 {
            return if word & 0x60 != 0 && word & UNIT_BITS == 0
                || word & (0x10 | 0x4000 | 0x800) != 0
            {
                Target::Cursor(word)
            } else {
                Target::Refused(0x0a)
            };
        }
        let bound = |guid, rest| {
            if rest == 0 {
                Target::Unit(guid)
            } else {
                Target::Partial {
                    unit: guid,
                    word: rest,
                }
            }
        };
        if let Some(g) = selected.filter(|&guid| {
            held && binds
                && (!matches!(a.bound, Some(BoundCandidate::Body(_)))
                    || self.objects.object(guid).is_some_and(|record| record.is_unit()))
        }) {
            if let Some(rest) = (self.unit_bind)(def, word, g) {
                return bound(g, rest);
            }
        }
        if self.auto_self_cast && binds {
            if let Some(g) = self.caster.guid {
                if let Some(rest) = (self.unit_bind)(def, word, g) {
                    return bound(g, rest);
                }
            }
        }
        if word & 0x80 != 0 {
            Target::RefusedAtArm(if self.selection.is_some() { 0x0a } else { 0x09 })
        } else {
            Target::Cursor(word)
        }
    }
    pub(crate) fn range_refusal(
        &self,
        d: &SpellDisplay,
        guid: u64,
        mods: &SpellModifiers,
    ) -> Option<u8> {
        self.range_refusal_against(d, guid, (self.range_unit)(guid), mods)
    }

    /// A corpse has no unit reach or movement; 0x6e34e1 uses its caster's reach.
    pub(crate) fn corpse_range_refusal(
        &self,
        d: &SpellDisplay,
        guid: u64,
        mods: &SpellModifiers,
    ) -> Option<u8> {
        self.range_refusal_against(
            d,
            guid,
            Some(RangeUnit::still(self.range_caster.reach)),
            mods,
        )
    }

    fn range_refusal_against(
        &self,
        d: &SpellDisplay,
        guid: u64,
        target: Option<RangeUnit>,
        mods: &SpellModifiers,
    ) -> Option<u8> {
        let dist = self
            .actor
            .and_then(|g| self.objects.object(g))
            .and_then(|o| o.pose())
            .zip(self.objects.object(guid).and_then(|o| o.pose()))
            .map(|(a, b)| {
                a.position
                    .iter()
                    .zip(b.position)
                    .map(|(a, b)| (a - b) * (a - b))
                    .sum()
            });
        validator::cast_range_refusal(
            d,
            self.spells.and_then(|s| s.ranges.get(d.range_index)),
            self.range_caster,
            target,
            dist,
            mods,
        )
    }
}
impl SpellState {
    pub(crate) fn refused_stage(
        &mut self,
        id: u32,
        reason: u8,
        arg: Option<u32>,
        ctx: &CastContext<'_>,
        at_arm: bool,
        commands: &Sender<ClientCommand>,
    ) -> CastStage {
        if reason == 0x61 && menilla_assets::trace::enabled_for("combat") {
            menilla_assets::trace::line(
                "combat",
                &format!("local_cast_in_progress spell={id} slot={:?}", self.slot()),
            );
        }
        if self.auto_repeat.0 == Some(id) && reason != 0x17 {
            self.cancel_repeat_on(ctx.caster.guid, commands);
        }
        self.report_line(id, reason, arg);
        CastStage::Refused {
            spell_id: id,
            reason,
            reaches: (ctx.report_reaches)(id, reason, arg),
            at_arm,
        }
    }
    pub(crate) fn start_attempt(
        &mut self,
        id: u32,
        on_self: bool,
        ctx: &CastContext<'_>,
        commands: &Sender<ClientCommand>,
        now: Instant,
    ) -> Option<CastStage> {
        self.start_commit_attempt(id, CastCommit::Spell, on_self, ctx, commands, now)
    }
    pub(crate) fn start_pet_attempt(
        &mut self,
        id: u32,
        caster: u64,
        target: Option<u64>,
        picked: bool,
        ctx: &CastContext<'_>,
        commands: &Sender<ClientCommand>,
        now: Instant,
    ) -> Option<CastStage> {
        self.start_bound_attempt(
            id,
            CastCommit::Pet { caster },
            false,
            Some(BoundCandidate::PetPress { target, picked }),
            ctx,
            commands,
            now,
        )
    }
    pub(crate) fn start_commit_attempt(
        &mut self,
        id: u32,
        commit: CastCommit,
        on_self: bool,
        ctx: &CastContext<'_>,
        commands: &Sender<ClientCommand>,
        now: Instant,
    ) -> Option<CastStage> {
        self.start_bound_attempt(id, commit, on_self, None, ctx, commands, now)
    }
    pub(crate) fn start_object_attempt(
        &mut self,
        id: u32,
        guid: u64,
        ctx: &CastContext<'_>,
        commands: &Sender<ClientCommand>,
        now: Instant,
    ) -> Option<CastStage> {
        self.start_bound_attempt(
            id, CastCommit::Spell, false, Some(BoundCandidate::GameObject(guid)), ctx, commands, now,
        )
    }
    /// The plain spell ladder with a caller-provided unit GUID, including an unheld roster member.
    pub(crate) fn start_unit_attempt(
        &mut self,
        id: u32,
        guid: u64,
        ctx: &CastContext<'_>,
        commands: &Sender<ClientCommand>,
        now: Instant,
    ) -> Option<CastStage> {
        self.start_bound_attempt(
            id,
            CastCommit::Spell,
            false,
            Some(BoundCandidate::Unit(guid)),
            ctx,
            commands,
            now,
        )
    }
    pub(crate) fn start_body_attempt(
        &mut self,
        id: u32,
        body: ObjectRef,
        ctx: &CastContext<'_>,
        commands: &Sender<ClientCommand>,
        now: Instant,
    ) -> Option<CastStage> {
        self.start_bound_attempt(
            id, CastCommit::Spell, false, Some(BoundCandidate::Body(body)), ctx, commands, now,
        )
    }
    fn start_bound_attempt(
        &mut self,
        id: u32,
        commit: CastCommit,
        on_self: bool,
        bound: Option<BoundCandidate>,
        ctx: &CastContext<'_>,
        commands: &Sender<ClientCommand>,
        now: Instant,
    ) -> Option<CastStage> {
        if !ctx.permitted {
            return None;
        }
        let def = ctx.def(id);
        if def.is_some_and(|d| d.effects[0] == benilla_formats::SPELL_EFFECT_TRADE_SKILL) {
            self.emit(SpellEffect::ProfessionOpen(id));
            return None;
        }
        if ctx.caster.fields.is_dead_or_ghost()
            && def.is_none_or(|d| d.attributes & benilla_formats::ATTR_CASTABLE_WHILE_DEAD == 0)
        {
            return Some(self.refused_stage(id, 0x13, None, ctx, false, commands));
        }
        if ctx.caster.active && def.is_some_and(|d| d.is_melee_auto_attack()) {
            return Some(CastStage::AttackToggle);
        }
        if ctx.caster.active && ctx.loot_guid.is_some_and(|g| g != 0) {
            if let Some(reason) = def.and_then(|d| match d.effects[0] {
                99 => Some(0x82),
                127 => Some(0x83),
                53 | 54 | 92 => Some(0x61),
                _ => None,
            }) {
                return Some(self.refused_stage(id, reason, None, ctx, false, commands));
            }
        }
        if self.slot().map(Inflight::spell_id) == Some(id) {
            return None;
        }
        self.stop_targeting(commands);
        if self
            .slot()
            .is_some_and(|s| !matches!(s, Inflight::Strike(_)))
        {
            return Some(self.refused_stage(id, 0x61, None, ctx, false, commands));
        }
        if let Some(d) = def {
            if let Some((reason, arg)) = ctx
                .caster
                .active
                .then(|| (ctx.inventory_refusal)(d))
                .flatten()
            {
                return Some(self.refused_stage(id, reason, arg, ctx, false, commands));
            }
            let fields = ctx.caster.fields;
            let player_object = ctx.caster.active
                || fields.object_type() == Some(benilla_protocol::messages::ObjectType::Player);
            let ranged = if player_object {
                fields.player_visible_item_entry(17).is_some()
                    && fields.player_visible_item_flags(17) & 1 == 0
            } else {
                fields.unit_virtual_item_display(2).unwrap_or(0) != 0
            };
            if d.ranged_slot() && !ranged {
                return Some(self.refused_stage(id, 0x18, None, ctx, false, commands));
            }
            if ctx.caster.active
                && d.needs_combo_points()
                && ctx.caster.fields.player_combo_points().unwrap_or(0) == 0
            {
                return Some(self.refused_stage(
                    id,
                    if ctx.caster.fields.unit_class() == Some(4) {
                        0x46
                    } else {
                        0x12
                    },
                    None,
                    ctx,
                    false,
                    commands,
                ));
            }
        }
        let mut a = Attempt {
            spell_id: id,
            commit,
            bound,
            now,
            on_self,
            attack_guid: None,
            control_lost: ctx.objects.control_lost,
            fill: 0,
            word: def.map_or(0, targeting::cast_target_mask),
            initial: Target::Implicit,
        };
        a.attack_guid = ctx.selected(a);
        if !matches!(
            bound,
            Some(BoundCandidate::GameObject(_) | BoundCandidate::PetPress { picked: true, .. })
        ) && !commit.is_item()
            && def.is_some_and(|d| d.initiates_combat())
            && !ctx.engaged
        {
            return Some(CastStage::AttackPick(a));
        }
        self.attempt_after_pick(a, ctx, commands)
    }
    /// Resume after the owning source attack validator, with the selected GUID
    /// and all descriptors re-read by the host at this actual signal point.
    pub(crate) fn attempt_after_pick(
        &mut self,
        mut a: Attempt,
        ctx: &CastContext<'_>,
        commands: &Sender<ClientCommand>,
    ) -> Option<CastStage> {
        a.attack_guid = ctx.selected(a);
        let def = ctx.def(a.spell_id);
        let leg = ctx.resolve(a, a.word, a.spell_id, true, &self.modifiers, true, true);
        a.initial = leg;
        if let Target::Refused(r) = leg {
            return Some(self.refused_stage(a.spell_id, r, None, ctx, false, commands));
        }
        if let (Some(d), Target::Unit(g) | Target::Partial { unit: g, .. }) = (def, leg) {
            if Some(g) == ctx.selected(a) && Some(g) != ctx.actor {
                if let Some(r) = ctx.range_refusal(d, g, &self.modifiers) {
                    return Some(self.refused_stage(a.spell_id, r, None, ctx, false, commands));
                }
            }
        }
        let item = match a.commit {
            CastCommit::Item { entry, .. } => entry,
            _ => 0,
        };
        let item_category = (ctx.item_record)(item)
            .and_then(|r| r.use_spell)
            .filter(|u| u.spell_id == a.spell_id)
            .map_or(0, |u| u.category);
        if self
            .cooldowns
            .not_ready(a.spell_id, item, item_category, def, a.now)
        {
            if let Some(repeat) = self.auto_repeat.0.filter(|id| {
                !a.commit.is_item() && ctx.def(*id).is_some_and(|d| d.casting_cancels_autorepeat())
            }) {
                let _ = commands.send(ClientCommand::CancelCast { spell_id: repeat });
                self.cancel_repeat_on(ctx.caster.guid, commands);
            }
            return Some(self.refused_stage(
                a.spell_id,
                a.commit.not_ready_reason(),
                None,
                ctx,
                false,
                commands,
            ));
        }
        if let Some(d) = def.filter(|_| !a.commit.is_item()) {
            let avail = if (d.power_type as i32) < 0 {
                ctx.caster.fields.unit_health().unwrap_or(0)
            } else {
                ctx.caster
                    .fields
                    .unit_power(d.power_type as u8)
                    .unwrap_or(0)
            };
            if (avail as i32)
                < power::power_cost_at(d, ctx.caster.fields, ctx.level, &self.modifiers)
            {
                return Some(self.refused_stage(a.spell_id, 0x4d, None, ctx, false, commands));
            }
        }
        let cast_time = def.map_or(0, |d| {
            ctx.spells.map_or(0, |s| {
                s.cast_time_ms(d, Some(ctx.caster.fields), ctx.level, &self.modifiers)
            })
        });
        let form = ctx
            .spells
            .and_then(|s| {
                s.forms
                    .get(&u32::from(ctx.caster.fields.unit_shapeshift_form()))
            })
            .is_some_and(|f| f.is_stance());
        let inputs = validator::SpellInputs {
            cast_time_ms: cast_time,
            form_is_stance: form,
            standing: ctx.standing,
            knows: ctx.knows,
            pet_learn: ctx.pet_learn,
        };
        let mut scan = |aura_type| {
            def.map_or_else(benilla_formats::CcExemption::default, |d| {
                benilla_formats::cc_exemption(
                    d,
                    ctx.caster.fields.unit_aura_ids(),
                    aura_type,
                    |id| ctx.def(id),
                )
            })
        };
        if let Some(r) = validator::caster_refusal(def, &ctx.caster, &inputs, &mut scan) {
            if let Some(line) = r.line {
                self.emit(SpellEffect::Line(line));
            }
            return r
                .report
                .map(|r| self.refused_stage(a.spell_id, r.reason, r.arg, ctx, false, commands));
        }
        if a.commit.unit_caster().is_some() {
            self.pending.fill_unit_record();
        } else {
            self.pending.fill_record();
        }
        self.pending.fill_record_spell(a.spell_id);
        self.pending.fill_record_item(a.commit.item_guid());
        self.pending.set_record_send(CastSend {
            spell_id: a.spell_id,
            commit: a.commit,
            packet: commit::packet_for(a.spell_id, a.commit, UseItemTarget::SelfImplicit),
        });
        let flags = match a.commit {
            CastCommit::Item { entry, .. } => Some((ctx.item_record)(entry).map_or(0, |r| r.flags)),
            _ => None,
        };
        let pushed =
            !flags.is_some_and(|f| f & benilla_protocol::messages::ITEM_FLAG_PLAYERCAST == 0);
        if pushed {
            self.push(
                a.spell_id,
                if def.is_some_and(|d| d.on_next_swing()) {
                    Held::Strike
                } else {
                    Held::Cast {
                        item_flags: flags,
                        item: a.commit.item_guid(),
                    }
                },
            );
        }
        a.fill = self.pending.fills();
        if pushed && a.word != 0 {
            Some(CastStage::Pushed(a))
        } else {
            self.targeting.arm_word(a.spell_id, a.commit, a.word);
            self.emit(SpellEffect::Changed);
            Some(CastStage::Arm(a))
        }
    }
    pub(crate) fn resume(
        &mut self,
        stage: CastStage,
        ctx: &CastContext<'_>,
        commands: &Sender<ClientCommand>,
    ) -> Option<CastStage> {
        match stage {
            // The actual Selection/Attack host consumes this continuation. No
            // pending record is filled and no CastSpell packet/GCD is created.
            CastStage::AttackToggle => None,
            CastStage::AttackPick(a) => self.attempt_after_pick(a, ctx, commands),
            CastStage::Pushed(a) => {
                let commit = self.pending.record_send().map_or(a.commit, |s| s.commit);
                self.targeting
                    .arm_word(self.pending.record_spell(), commit, a.word);
                self.emit(SpellEffect::Changed);
                Some(CastStage::Arm(a))
            }
            CastStage::Arm(a) => {
                let refilled = self.pending.fills() != a.fill;
                let (record, word) = match (self.targeting.pending(), refilled) {
                    (Some((id, _, word)), true) => (id, word),
                    (Some((_, _, word)), false) => (a.spell_id, word),
                    (None, false) if a.word == 0 => (a.spell_id, 0),
                    (None, _) => return Some(CastStage::Send(a)),
                };
                let leg = ctx.resolve(
                    a,
                    word,
                    record,
                    self.pending.record_send().is_some(),
                    &self.modifiers,
                    true,
                    !refilled,
                );
                if let Target::Unit(g) | Target::Partial { unit: g, .. } = leg {
                    if let Some(d) = ctx.def(record).filter(|_| {
                        (refilled || leg != a.initial)
                            && ctx.selected(a) == Some(g)
                            && Some(g) != ctx.actor
                    }) {
                        if let Some(reason) = ctx.range_refusal(d, g, &self.modifiers) {
                            let standing = self.targeting.take_word();
                            self.report_line(record, reason, None);
                            return Some(CastStage::RangeRefused {
                                attempt: a,
                                record,
                                word,
                                reason,
                                reaches: (ctx.report_reaches)(record, reason, None),
                                standing,
                            });
                        }
                    }
                }
                match leg {
                    Target::Implicit => Some(CastStage::Send(a)),
                    Target::Parked(g) => {
                        self.pending.bind_target(g);
                        Some(CastStage::Send(a))
                    }
                    Target::Unit(g) => {
                        self.bind_unit(record, g);
                        Some(CastStage::Send(a))
                    }
                    Target::Partial { unit, word } => {
                        let inslot = self.slot().map(Inflight::spell_id) == Some(a.spell_id);
                        self.pending.clear_if(a.spell_id);
                        if inslot {
                            self.targeting.hold_slot();
                        }
                        self.pending.hold_target(unit, 2);
                        self.targeting.narrow(word);
                        self.emit(SpellEffect::Changed);
                        None
                    }
                    Target::Cursor(word) => {
                        if !refilled {
                            let inslot = self.slot().map(Inflight::spell_id) == Some(a.spell_id);
                            self.pending.clear_if(a.spell_id);
                            self.targeting.enter_as(a.spell_id, a.commit, word, inslot);
                        }
                        self.emit(SpellEffect::Changed);
                        None
                    }
                    Target::Item(g) | Target::Object(g) => {
                        let commit = self.targeting.pending().map_or(a.commit, |(_, c, _)| c);
                        let target = if matches!(leg, Target::Item(_)) {
                            UseItemTarget::Item(g)
                        } else {
                            UseItemTarget::Object(g)
                        };
                        self.bind_record_target(record, commit, target);
                        Some(CastStage::Send(a))
                    }
                    Target::Refused(r) | Target::RefusedAtArm(r) => {
                        self.targeting.clear();
                        Some(self.refused_stage(a.spell_id, r, None, ctx, true, commands))
                    }
                }
            }
            CastStage::Send(mut a) => {
                self.targeting.hide();
                let Some(send) = self.pending.record_send().cloned() else {
                    self.emit(SpellEffect::Changed);
                    return None;
                };
                if commands.send(send.packet).is_err() {
                    self.emit(SpellEffect::SendFailed("CastSpell"));
                }
                if send.spell_id != a.spell_id {
                    a.attack_guid = None;
                }
                a.commit = send.commit;
                if let Some(caster) = send.commit.unit_caster() {
                    self.unit_send_tail(send.spell_id, caster, ctx, a.now);
                    return Some(CastStage::AttackTail(a));
                }
                if let Some(me) = ctx
                    .caster
                    .guid
                    .filter(|&me| (ctx.precast_resolves)(me, send.spell_id))
                {
                    self.set_precast(me, send.spell_id, ctx.def(send.spell_id));
                }
                self.emit(SpellEffect::Changed);
                Some(CastStage::Sent {
                    attempt: a,
                    spell_id: send.spell_id,
                })
            }
            CastStage::Sent {
                attempt: a,
                spell_id,
            } => {
                if let Some(d) = ctx.def(spell_id) {
                    self.cooldowns
                        .start_gcd(spell_id, d, a.now, &self.modifiers);
                    // Benilla cast_send at the successful player send tail
                    // (0x6e5930): request the ranged stance without a ceremony.
                    if let Some(unit) = ctx.caster.guid.filter(|_| d.ranged_attack()) {
                        self.emit(SpellEffect::RangedSheath { unit });
                    }
                    if d.auto_repeat() {
                        self.auto_repeat.0 = Some(spell_id);
                        self.emit(SpellEffect::AutoRepeat(true));
                        return Some(CastStage::AutoRepeatStop {
                            attempt: a,
                            spell_id,
                        });
                    }
                }
                Some(CastStage::AttackTail(a))
            }
            CastStage::AutoRepeatStop { attempt, spell_id } => {
                if self.slot().map(Inflight::spell_id) == Some(spell_id) {
                    self.pop();
                }
                Some(CastStage::AttackTail(attempt))
            }
            CastStage::RangeRefused {
                attempt,
                record,
                word,
                reason,
                reaches,
                standing,
            } => {
                self.report_tail(record, reason, false, reaches, commands);
                self.targeting.restore_word(standing);
                let record_commit = self
                    .targeting
                    .pending()
                    .map_or(attempt.commit, |(_, c, _)| c);
                let fallback = ctx.resolve(
                    attempt,
                    word,
                    record,
                    self.pending.record_send().is_some(),
                    &self.modifiers,
                    false,
                    self.pending.fills() == attempt.fill,
                );
                match fallback {
                    Target::Unit(g) => {
                        self.bind_unit(record, g);
                        Some(CastStage::Send(attempt))
                    }
                    Target::Cursor(word) => {
                        let in_slot = self.slot().map(Inflight::spell_id) == Some(record);
                        self.pending.clear_if(record);
                        self.targeting
                            .enter_as(record, record_commit, word, in_slot);
                        self.emit(SpellEffect::Changed);
                        None
                    }
                    Target::Refused(r) | Target::RefusedAtArm(r) => {
                        self.targeting.clear();
                        Some(self.refused_stage(attempt.spell_id, r, None, ctx, true, commands))
                    }
                    Target::Partial { unit, word } => {
                        self.pending.hold_target(unit, 2);
                        self.targeting.narrow(word);
                        self.emit(SpellEffect::Changed);
                        None
                    }
                    _ => Some(CastStage::Send(attempt)),
                }
            }
            CastStage::CursorSend { now, reread_word } => {
                if reread_word && self.targeting.active() {
                    return None;
                }
                self.targeting.hide();
                // SendCast reads the completed record after the bind's listeners. A cancel
                // can have removed its caster, or a nested attempt can have refilled it.
                let send = self.pending.record_send().cloned()?;
                if commands.send(send.packet).is_err() {
                    self.emit(SpellEffect::SendFailed("cursor cast"));
                }
                if let Some(caster) = send.commit.unit_caster() {
                    self.unit_send_tail(send.spell_id, caster, ctx, now);
                    return None;
                }
                if let Some(me) = ctx
                    .caster
                    .guid
                    .filter(|&me| (ctx.precast_resolves)(me, send.spell_id))
                {
                    self.set_precast(me, send.spell_id, ctx.def(send.spell_id));
                }
                self.emit(SpellEffect::Changed);
                Some(CastStage::CursorSent {
                    spell_id: send.spell_id,
                    now,
                })
            }
            CastStage::CursorSent { spell_id, now } => {
                let def = ctx.def(spell_id);
                // Source CursorSent pops before its GCD and does not arm auto-repeat,
                // switch sheath or run the TryCast attempt's attack tail.
                if def.is_some_and(|d| d.auto_repeat())
                    && self.slot().map(Inflight::spell_id) == Some(spell_id)
                {
                    self.pop();
                }
                if let Some(d) = def {
                    self.cooldowns.start_gcd(spell_id, d, now, &self.modifiers);
                }
                None
            }
            CastStage::CursorRangeRefused {
                spell_id,
                commit,
                word,
                in_slot,
                shown,
                reason,
                reaches,
            } => {
                self.report_tail(spell_id, reason, false, reaches, commands);
                // Source merge deliberately re-arms a range-failed cursor that its report
                // cancelled, keeping the pre-click mode and slot hold. A listener's still
                // active word stands; the outer bind must not overwrite that word.
                if !self.targeting.active() {
                    if in_slot {
                        let strike = match self.slot() {
                            Some(Inflight::Strike(id)) => Some(id),
                            _ => None,
                        };
                        self.queued.push(strike, None);
                    }
                    self.targeting.enter_as(spell_id, commit, word, in_slot);
                    if !shown {
                        self.targeting.hide();
                    }
                    let mask = self.pending.record_mask();
                    self.pending.fill_record();
                    self.pending.restore_mask(mask);
                    self.pending.fill_record_item(commit.item_guid());
                }
                None
            }
            CastStage::AttackTail(_) => Some(CastStage::Returned),
            CastStage::Returned => {
                self.emit(SpellEffect::Changed);
                None
            }
            CastStage::Refused {
                spell_id,
                reason,
                reaches,
                at_arm,
            } => {
                self.report_tail(spell_id, reason, false, reaches, commands);
                if at_arm {
                    self.emit(SpellEffect::Changed);
                }
                None
            }
        }
    }
    fn unit_send_tail(&mut self, spell: u32, caster: u64, ctx: &CastContext<'_>, now: Instant) {
        if self.slot().is_some_and(|slot| slot.spell_id() == spell) {
            self.pop();
        }
        let Some(def) = ctx.def(spell) else { return };
        let owner = ctx.objects.object(caster).and_then(|unit| {
            unit.fields
                .unit_owner(benilla_protocol::OwnerFallback::SummonedBy)
        });
        let history = if owner.is_some() && owner == ctx.objects.active_player() {
            &mut self.pet_cooldowns
        } else {
            &mut self.cooldowns
        };
        history.start_gcd(spell, def, now, &self.modifiers);
    }
    /// `SpellCanTargetUnit` / the world-hover unit leg. The bind and hover share the
    /// exact ordered relation arms, followed by the inclusive min/max range test.
    pub(crate) fn can_target_cursor(&self, guid: u64, ctx: &CastContext<'_>) -> bool {
        let Some((id, _, word)) = self.targeting.pending() else {
            return false;
        };
        if !self.pending.has_caster()
            || !self.targeting.wants_unit()
            || ctx.objects.object(guid).is_none()
        {
            return false;
        }
        (ctx.unit_bind)(ctx.def(id), word, guid).is_some()
            && ctx
                .def(id)
                .is_none_or(|d| ctx.range_refusal(d, guid, &self.modifiers).is_none())
    }

    /// BindTarget's real unit arm for `SpellTargetUnit` and a world click. The host
    /// consumes an active cursor's click even when this returns None (refused bind,
    /// partial word, or permission failure), so the player's selection never moves.
    pub(crate) fn bind_cursor(
        &mut self,
        guid: u64,
        permitted: bool,
        ctx: &CastContext<'_>,
        _commands: &Sender<ClientCommand>,
        now: Instant,
    ) -> Option<CastStage> {
        let (id, _, word) = self.targeting.pending()?;
        if !permitted || !self.pending.has_caster() || ctx.objects.object(guid).is_none() {
            return None;
        }
        let rest = (ctx.unit_bind)(ctx.def(id), word, guid)?;
        let range = ctx
            .def(id)
            .and_then(|d| ctx.range_refusal(d, guid, &self.modifiers));
        self.merge_cursor(UseItemTarget::Unit(guid), rest, range, ctx, now)
    }

    pub(crate) fn bind_corpse_cursor(
        &mut self,
        guid: u64,
        target: CorpseTarget,
        ctx: &CastContext<'_>,
        now: Instant,
    ) -> Option<CastStage> {
        let (id, _, word) = self.targeting.pending()?;
        if !ctx.permitted || !self.pending.has_caster() {
            return None;
        }
        let range = ctx
            .def(id)
            .and_then(|d| ctx.corpse_range_refusal(d, guid, &self.modifiers));
        self.merge_cursor(
            UseItemTarget::Corpse(target, guid),
            word & !target.target_flag(),
            range,
            ctx,
            now,
        )
    }

    fn merge_cursor(
        &mut self,
        bound: UseItemTarget,
        rest: u16,
        range: Option<u8>,
        ctx: &CastContext<'_>,
        now: Instant,
    ) -> Option<CastStage> {
        let (id, commit, word) = self.targeting.pending()?;
        if rest != 0 && range.is_none() {
            let (guid, mask) = match bound {
                UseItemTarget::Unit(guid) => (guid, 0x0002),
                UseItemTarget::Corpse(kind, guid) => (guid, kind.target_flag()),
                _ => unreachable!(),
            };
            // Source partial BindTarget is deliberately silent: no Changed and no send.
            self.pending.hold_target(guid, mask);
            self.targeting.narrow(rest);
            return None;
        }
        if let Some(reason) = range {
            let in_slot = self.slot().map(Inflight::spell_id) == Some(id);
            let shown = self.targeting.shown();
            self.report_line(id, reason, None);
            return Some(CastStage::CursorRangeRefused {
                spell_id: id,
                commit,
                word,
                in_slot,
                shown,
                reason,
                reaches: (ctx.report_reaches)(id, reason, None),
            });
        }
        self.bind_record_target(id, commit, bound);
        Some(CastStage::CursorSend {
            now,
            reread_word: false,
        })
    }

    pub(crate) fn bind_location_cursor(&mut self, point: [f32; 3], now: Instant) -> Option<CastStage> {
        let (id, commit, _) = self.targeting.pending()?;
        if !self.pending.has_caster() {
            return None;
        }
        let Some(bound) = self.targeting.location(point) else {
            self.emit(SpellEffect::Changed);
            return None;
        };
        self.bind_record_target(id, commit, bound);
        Some(CastStage::CursorSend {
            now,
            reread_word: true,
        })
    }

    /// An unresolved `SpellTargetUnit(token)` is a source local range report whose
    /// tail can cancel the cursor, rather than a silent invalid-unit bind.
    pub(crate) fn cursor_unit_missing(
        &mut self,
        ctx: &CastContext<'_>,
        commands: &Sender<ClientCommand>,
    ) -> Option<CastStage> {
        let id = self.targeting.spell()?;
        Some(self.refused_stage(id, validator::ERR_OUT_OF_RANGE, None, ctx, false, commands))
    }

    pub(crate) fn bind_unit(&mut self, spell: u32, guid: u64) {
        let commit = self
            .targeting
            .pending()
            .map_or(CastCommit::Spell, |(_, c, _)| c);
        self.bind_unit_record(spell, commit, guid);
    }
    fn bind_unit_record(&mut self, spell: u32, commit: CastCommit, guid: u64) {
        self.bind_record_target(spell, commit, UseItemTarget::Unit(guid));
    }
    pub(crate) fn bind_record_target(
        &mut self,
        spell: u32,
        commit: CastCommit,
        bound: UseItemTarget,
    ) {
        if self.targeting.in_slot() == Some(spell) {
            self.pending.push_cast(spell, None, commit.item_guid());
        }
        if let UseItemTarget::Unit(g) | UseItemTarget::Object(g) | UseItemTarget::Corpse(_, g) =
            bound
        {
            self.pending.bind_target(g);
        }
        let target = if self.pending.record_mask() == 0 {
            bound
        } else {
            UseItemTarget::Held(
                HeldTargets {
                    mask: self.pending.record_mask(),
                    object: self.pending.record_target().unwrap_or(0),
                    ..Default::default()
                }
                .with(bound),
            )
        };
        self.pending.set_record_send(CastSend {
            spell_id: spell,
            commit,
            packet: commit::packet_for(spell, commit, target),
        });
        self.targeting.clear();
        self.emit(SpellEffect::Changed);
    }
}
