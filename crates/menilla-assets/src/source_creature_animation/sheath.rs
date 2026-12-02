//! Pinned631 `creature_anim/sheath`: unit state survives replacement of its model.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::*;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CommittedSheath {
    pub cur: Option<u8>,
    pub byte: Option<u8>,
    pub driven: Option<u8>,
    pub owed_ceremony: Option<(u8, u8)>,
}
impl CommittedSheath {
    pub fn set_now(&mut self, state: u8, byte: u8, ranged_allowed: bool) -> bool {
        let cur = *self.cur.get_or_insert(byte);
        self.byte.get_or_insert(byte);
        if (state == 2 && !ranged_allowed) || state == cur {
            return false;
        }
        self.cur = Some(state);
        true
    }
    pub fn toggle_now(&mut self, state: u8, byte: u8, ranged_allowed: bool) -> bool {
        let from = self.cur.unwrap_or(byte);
        let changed = self.set_now(state, byte, ranged_allowed);
        if changed {
            self.owed_ceremony = Some((from, state));
        }
        changed
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisualSheath(pub [u8; 2]);
impl VisualSheath {
    pub fn for_slot(self, slot: usize, inv: u32) -> u8 {
        self.0[match slot {
            0 => 0,
            1 => 1,
            _ if matches!(inv, 0x1a | 0x19) => 0,
            _ => 1,
        }]
    }
}
#[derive(Clone, Copy, Debug)]
pub struct SheathRequest {
    pub state: u8,
    pub ceremony: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SheathEvent {
    Send(u8),
    Swap { slot: u8, drawing: bool },
}
#[derive(Clone, Copy, Debug, Default)]
pub struct ToggleModel {
    pub wielded: Wielded,
    pub refuses: bool,
    pub ceremony: bool,
}
/// Source Wielded edge/DisarmFreeze components belong to the unit Entity,
/// surviving display swaps along with its committed sheath word.
#[derive(Clone, Copy, Debug, Default)]
pub struct DisarmPlacement {
    pub seen: Option<bool>,
    pub frozen: Option<(usize, u32, Option<u16>)>,
}
/// One shared unit word, borrowed by synchronous Lua and the real actor driver.
#[derive(Debug, Default)]
pub struct UnitSheath {
    pub committed: CommittedSheath,
    pub visual: Option<VisualSheath>,
    pub request: Option<SheathRequest>,
    pub model: Option<ToggleModel>,
    pub events: Vec<SheathEvent>,
    pub disarm: DisarmPlacement,
}
#[derive(Clone, Debug)]
pub struct SheathInput {
    pub unit: Rc<RefCell<UnitSheath>>,
    pub descriptor: u8,
    pub is_self: bool,
    pub mounted: bool,
    pub ranged_allowed: bool,
    pub auto_repeat: bool,
    pub ranged_hold: bool,
}
#[derive(Clone, Debug, Default)]
pub struct SheathAnimations {
    pub arms: Option<[usize; 2]>,
    pub owns: [bool; 2],
    pub swap_at: BTreeMap<usize, f32>,
}
impl SheathAnimations {
    pub fn from_metadata(metadata: &serde_json::Value) -> Self {
        let v = &metadata["source_sheath"];
        Self {
            arms: serde_json::from_value(v["arms"].clone()).ok(),
            owns: serde_json::from_value(v["owns"].clone()).unwrap_or_default(),
            swap_at: v["swaps"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| {
                    Some((v["sequence"].as_u64()? as usize, v["time"].as_f64()? as f32))
                })
                .collect(),
        }
    }
}
pub fn sheath_arm_node(sequence: usize, arm: usize) -> usize {
    // Existing even/odd base/upper keys remain stable.
    usize::MAX / 2 + sequence * 2 + arm
}
pub fn toggle_sheath_next(cur: u8, (melee, ranged): (bool, bool)) -> Option<u8> {
    match cur {
        0 if melee => Some(1),
        0 if ranged => Some(2),
        0 => None,
        1 if ranged => Some(2),
        1 | 2 => Some(0),
        _ => None,
    }
}
pub fn holds_the_toggle(anim: u16) -> bool {
    matches!(anim, 46 | 49 | 105..=107 | 109..=112)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ArmLeg {
    clip: u16,
    drawing: bool,
}
fn ranged_arm(w: &Wielded) -> Option<usize> {
    w.ranged.map(|_| {
        if matches!(w.ranged_inv, 0x1a | 0x19) {
            0
        } else {
            1
        }
    })
}
fn draw_leg(arm: usize, cur: u8, w: &Wielded) -> Option<ArmLeg> {
    let (item, sheath) = match (cur, arm) {
        (1, 0) => (w.armed_main(), w.main_sheath),
        (1, 1) => (w.armed_off(), w.off_sheath),
        (2, _) if ranged_arm(w) == Some(arm) => (w.ranged, w.ranged_sheath),
        _ => return None,
    };
    item.map(|_| ArmLeg {
        clip: select::sheath_clip(sheath),
        drawing: true,
    })
}
fn phase2(arm: usize, prev: u8, cur: u8, w: &Wielded) -> Option<ArmLeg> {
    (prev != 0).then(|| draw_leg(arm, cur, w)).flatten()
}
fn phase1(prev: u8, cur: u8, w: &Wielded) -> [Option<ArmLeg>; 2] {
    let stow = |sheath| {
        Some(ArmLeg {
            clip: select::sheath_clip(sheath),
            drawing: false,
        })
    };
    let ranged = Some(ArmLeg {
        clip: 89,
        drawing: false,
    });
    match prev {
        0 => [draw_leg(0, cur, w), draw_leg(1, cur, w)],
        1 => [
            w.armed_main()
                .and_then(|_| stow(w.main_sheath))
                .or_else(|| phase2(0, prev, cur, w)),
            w.armed_off()
                .and_then(|_| stow(w.off_sheath))
                .or_else(|| phase2(1, prev, cur, w)),
        ],
        2 => match ranged_arm(w) {
            None => [draw_leg(0, cur, w), draw_leg(1, cur, w)],
            Some(1) => [phase2(0, prev, cur, w), ranged],
            Some(_) => [ranged, phase2(1, prev, cur, w)],
        },
        _ => [None, None],
    }
}
#[derive(Clone, Debug)]
struct SheathArm {
    node: usize,
    swap_at: f32,
    drawing: bool,
    slot: u8,
    crossed: bool,
}
#[derive(Clone, Debug)]
pub(super) struct SheathSwap {
    arms: [Option<SheathArm>; 2],
    prev: u8,
}
impl SheathSwap {
    fn arm_state(&self, arm: usize, cur: u8) -> u8 {
        match &self.arms[arm] {
            None => cur,
            Some(a) if a.drawing => {
                if a.crossed {
                    cur
                } else {
                    0
                }
            }
            Some(a) => {
                if a.crossed {
                    0
                } else {
                    self.prev
                }
            }
        }
    }
}
#[allow(clippy::too_many_arguments)] // One authored arm leg on the existing player.
fn arm_leg(
    arm: usize,
    leg: ArmLeg,
    state: u8,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    data: &SheathAnimations,
) -> Option<SheathArm> {
    data.arms?;
    let c = find_resolved(anims, leg.clip, catalog)?;
    if !matches!(c.anim_id, 89 | 90) {
        return None;
    }
    let node = sheath_arm_node(c.seq_index, arm);
    player.play(node).replay().set_weight(8.);
    Some(SheathArm {
        node,
        swap_at: data
            .swap_at
            .get(&c.seq_index)
            .copied()
            .unwrap_or(c.duration * 0.5),
        drawing: leg.drawing,
        slot: if state == 2 { 2 } else { arm as u8 },
        crossed: false,
    })
}
#[allow(clippy::too_many_arguments)] // Source phase-one uses the same unit/model/player transaction.
fn start(
    drv: &mut AnimDriver,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    data: &SheathAnimations,
    w: &Wielded,
    old: u8,
    new: u8,
    unit: &mut UnitSheath,
) {
    let arms = phase1(old, new, w)
        .into_iter()
        .enumerate()
        .map(|(arm, leg)| {
            leg.and_then(|leg| {
                arm_leg(
                    arm,
                    leg,
                    if leg.drawing { new } else { old },
                    player,
                    anims,
                    catalog,
                    data,
                )
            })
        })
        .collect::<Vec<_>>();
    let mut it = arms.into_iter();
    let arms = [it.next().unwrap(), it.next().unwrap()];
    if arms.iter().any(Option::is_some) {
        let swap = SheathSwap { arms, prev: old };
        unit.visual = Some(VisualSheath([
            swap.arm_state(0, new),
            swap.arm_state(1, new),
        ]));
        drv.sheath_swap = Some(swap);
    }
}
pub(super) fn prepare(
    input: &SheathInput,
    data: &SheathAnimations,
    drv: &mut AnimDriver,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    w: &Wielded,
) {
    let mut unit = input.unit.borrow_mut();
    if unit.committed.cur.is_none() {
        unit.committed.cur = Some(input.descriptor);
        unit.committed.byte = Some(input.descriptor);
    } else if unit.committed.byte != Some(input.descriptor) {
        unit.committed.byte = Some(input.descriptor);
        if input.descriptor != 2 || input.ranged_allowed {
            unit.committed.cur = Some(input.descriptor);
        }
    }
    if let Some((old, new)) = unit.committed.owed_ceremony.take() {
        start(drv, player, anims, catalog, data, w, old, new, &mut unit);
    }
    if let Some(req) = unit.request.take() {
        let cur = unit.committed.cur.unwrap_or(0);
        if req.state != cur
            && !(input.mounted && req.state != 0)
            && (req.state != 2 || input.ranged_allowed)
        {
            unit.committed.cur = Some(req.state);
            if input.is_self {
                unit.events.push(SheathEvent::Send(req.state));
            }
            if req.ceremony {
                start(
                    drv, player, anims, catalog, data, w, cur, req.state, &mut unit,
                );
            }
        }
    }
    let cur = unit.committed.cur.unwrap_or(0);
    if let Some(mut swap) = drv.sheath_swap.take() {
        for arm in 0..2 {
            let Some(leg) = &mut swap.arms[arm] else {
                continue;
            };
            let (crossed, finished) = player.animation(leg.node).map_or((true, true), |a| {
                (a.seek_time() >= leg.swap_at, a.is_finished())
            });
            if crossed && !leg.crossed {
                leg.crossed = true;
                unit.events.push(SheathEvent::Swap {
                    slot: leg.slot,
                    drawing: leg.drawing,
                });
            }
            if finished {
                let drawing = leg.drawing;
                player.stop(leg.node);
                swap.arms[arm] = (!drawing)
                    .then(|| phase2(arm, swap.prev, cur, w))
                    .flatten()
                    .and_then(|next| arm_leg(arm, next, cur, player, anims, catalog, data));
            }
        }
        if swap.arms.iter().any(Option::is_some) {
            unit.visual = Some(VisualSheath([
                swap.arm_state(0, cur),
                swap.arm_state(1, cur),
            ]));
            drv.sheath_swap = Some(swap);
        } else {
            unit.visual = None;
        }
    } else {
        unit.visual = None;
    }
}
pub(super) fn reconcile(
    input: &SheathInput,
    drv: &AnimDriver,
    catalog: Option<&AnimDataCatalog>,
    engaged: bool,
    played: Option<u16>,
    hold: Option<u16>,
    base: bool,
) {
    let mut unit = input.unit.borrow_mut();
    if played.is_some()
        || hold.is_some()
        || base
        || (input.mounted && unit.committed.cur.unwrap_or(0) != 0)
    {
        let cur = unit.committed.cur.unwrap_or(0);
        let anim = played
            .or(hold)
            .or_else(|| drv.active_anim())
            .unwrap_or(STAND);
        if let Some(state) = select::reconcile_sheath(
            cur,
            anim,
            catalog.map_or(0, |c| c.weapon_flags(anim)),
            engaged,
            input.is_self,
            input.descriptor,
            input.mounted,
        ) {
            let state = if state != 2 && input.ranged_hold {
                2
            } else {
                state
            };
            if state != cur && (state != 2 || input.ranged_allowed) {
                unit.committed.cur = Some(state);
                if input.is_self {
                    unit.events.push(SheathEvent::Send(state));
                }
            }
        }
    }
    unit.committed.driven = unit.committed.cur;
}

#[cfg(test)]
mod tests {
    use super::*;
    fn weapon() -> Wielded {
        Wielded {
            main: Some((2, 7)),
            off: Some((4, 6)),
            ranged: Some((2, 2)),
            main_sheath: 3,
            off_sheath: 4,
            ranged_sheath: 1,
            ranged_inv: 15,
            ..Default::default()
        }
    }
    fn animations() -> ModelAnimations {
        ModelAnimations {
            clips: [0, 17, 26, 53, 89, 90]
                .into_iter()
                .enumerate()
                .map(|(seq, id)| ModelClip {
                    anim_id: id,
                    seq_index: seq,
                    node: seq * 2,
                    upper_node: Some(seq * 2 + 1),
                    looping: matches!(id, 0 | 26),
                    duration: 1.,
                    move_speed: 2.5,
                    blend_time: 0.,
                    frequency: 32768,
                    variation_next: None,
                    replay: (0, 0),
                    clip_name: format!("{id}"),
                })
                .collect(),
            playable_animation_lookup: vec![],
        }
    }
    fn data() -> SheathAnimations {
        SheathAnimations {
            arms: Some([0, 1]),
            owns: [true; 2],
            swap_at: [(4, 0.7), (5, 0.3)].into(),
        }
    }
    fn input(local: bool) -> SheathInput {
        SheathInput {
            unit: Rc::default(),
            descriptor: 0,
            is_self: local,
            mounted: false,
            ranged_allowed: true,
            auto_repeat: false,
            ranged_hold: false,
        }
    }
    #[test]
    fn sheath_engagement_draws_a_real_sword_and_cast_reconcile_restores_it() {
        let (mut drv, mut tr, mut player, mut rng) = (
            AnimDriver::default(),
            AnimationTransitions::default(),
            AnimationPlayer::default(),
            AnimRng::default(),
        );
        let input = input(true);
        let data = data();
        let animations = animations();
        let w = weapon();
        let catalog = AnimDataCatalog::from_rows(vec![(
            53,
            benilla_formats::AnimEntry {
                fallback: 0,
                weapon_flags: 0x10,
            },
        )]);
        let run = |drv: &mut AnimDriver,
                   tr: &mut AnimationTransitions,
                   player: &mut AnimationPlayer,
                   rng: &mut AnimRng,
                   engaged,
                   requests: &[Request]| {
            run_ground_frame_with_sheath(
                Frame {
                    entity: 1,
                    movement: Default::default(),
                    model_scale: 1.,
                    walk_speed: 2.5,
                    dead: false,
                    engaged,
                    looting: false,
                    cast_hold: None,
                    wielded: Some(&w),
                    requests,
                    dt: 0.016,
                },
                drv,
                tr,
                player,
                &animations,
                Some(&catalog),
                rng,
                Some((&input, &data)),
            )
            .unwrap()
        };
        run(&mut drv, &mut tr, &mut player, &mut rng, true, &[]);
        assert_eq!(drv.active_anim(), Some(26));
        assert_eq!(input.unit.borrow().committed.cur, Some(1));
        assert_eq!(
            input.unit.borrow_mut().events.drain(..).collect::<Vec<_>>(),
            [SheathEvent::Send(1)]
        );
        assert_eq!(
            run(
                &mut drv,
                &mut tr,
                &mut player,
                &mut rng,
                true,
                &[Request::Swing { hit_info: 0 }]
            ),
            Some(17)
        );
        assert_eq!(
            run(
                &mut drv,
                &mut tr,
                &mut player,
                &mut rng,
                true,
                &[Request::Emote {
                    anim_id: 53,
                    via_player: false
                }]
            ),
            Some(53)
        );
        assert_eq!(input.unit.borrow().committed.cur, Some(0));
        // Reconcile runs on a play, not an otherwise silent frame.
        assert_eq!(
            input.unit.borrow_mut().events.drain(..).collect::<Vec<_>>(),
            [SheathEvent::Send(0)]
        );
        for active in player.active.values_mut() {
            active.finished = true;
        }
        run(&mut drv, &mut tr, &mut player, &mut rng, true, &[]);
        assert_eq!(input.unit.borrow().committed.cur, Some(1));
    }
    #[test]
    fn sheath_ceremony_crosses_each_real_arm_clock_once_and_defers_ranged_draw() {
        let input = input(true);
        let data = data();
        let animations = animations();
        let w = weapon();
        let (mut drv, mut player) = (AnimDriver::default(), AnimationPlayer::default());
        assert!(input.unit.borrow_mut().committed.toggle_now(1, 0, true));
        prepare(&input, &data, &mut drv, &mut player, &animations, None, &w);
        assert_eq!(input.unit.borrow().visual, Some(VisualSheath([0, 0])));
        let right = sheath_arm_node(5, 0);
        let left = sheath_arm_node(4, 1);
        player.animation_mut(right).unwrap().elapsed = 0.3;
        prepare(&input, &data, &mut drv, &mut player, &animations, None, &w);
        assert_eq!(input.unit.borrow().visual, Some(VisualSheath([1, 0])));
        assert_eq!(
            std::mem::take(&mut input.unit.borrow_mut().events),
            [SheathEvent::Swap {
                slot: 0,
                drawing: true
            }]
        );
        prepare(&input, &data, &mut drv, &mut player, &animations, None, &w);
        assert!(input.unit.borrow().events.is_empty());
        player.animation_mut(left).unwrap().elapsed = 0.7;
        player.animation_mut(left).unwrap().finished = true;
        player.animation_mut(right).unwrap().finished = true;
        prepare(&input, &data, &mut drv, &mut player, &animations, None, &w);
        assert!(input.unit.borrow().visual.is_none());
        assert_eq!(
            std::mem::take(&mut input.unit.borrow_mut().events),
            [SheathEvent::Swap {
                slot: 1,
                drawing: true
            }]
        );
        assert!(input.unit.borrow_mut().committed.toggle_now(2, 0, true));
        prepare(&input, &data, &mut drv, &mut player, &animations, None, &w);
        assert_eq!(input.unit.borrow().visual, Some(VisualSheath([1, 1])));
        player.animation_mut(left).unwrap().elapsed = 1.;
        player.animation_mut(left).unwrap().finished = true;
        prepare(&input, &data, &mut drv, &mut player, &animations, None, &w);
        assert_eq!(
            input.unit.borrow().visual.unwrap().0[1],
            0,
            "bow starts only after shield stows"
        );
        assert_eq!(
            player.animation(left).unwrap().seek_time(),
            0.,
            "same arm replays its own source track"
        );
        player.animation_mut(left).unwrap().elapsed = 0.7;
        prepare(&input, &data, &mut drv, &mut player, &animations, None, &w);
        assert!(input.unit.borrow().events.contains(&SheathEvent::Swap {
            slot: 2,
            drawing: true
        }));
    }
    #[test]
    fn sheath_model_rebuild_keeps_committed_and_descriptor_change_is_class_gated() {
        let mut input = input(true);
        let data = data();
        let animations = animations();
        let w = weapon();
        input.unit.borrow_mut().committed.set_now(1, 0, true);
        let (mut drv, mut player) = (AnimDriver::default(), AnimationPlayer::default());
        prepare(&input, &data, &mut drv, &mut player, &animations, None, &w);
        assert_eq!(input.unit.borrow().committed.cur, Some(1));
        input.descriptor = 2;
        input.ranged_allowed = false;
        prepare(&input, &data, &mut drv, &mut player, &animations, None, &w);
        assert_eq!(input.unit.borrow().committed.cur, Some(1));
        assert_eq!(input.unit.borrow().committed.byte, Some(2));
        input.descriptor = 0;
        prepare(&input, &data, &mut drv, &mut player, &animations, None, &w);
        assert_eq!(input.unit.borrow().committed.cur, Some(0));
        input.unit.borrow_mut().request = Some(SheathRequest {
            state: 1,
            ceremony: false,
        });
        prepare(&input, &data, &mut drv, &mut player, &animations, None, &w);
        assert_eq!(
            input.unit.borrow_mut().events.drain(..).collect::<Vec<_>>(),
            [SheathEvent::Send(1)],
            "snap has no swap sound"
        );
    }
}
