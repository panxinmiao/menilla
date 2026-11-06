//! Pinned source TAB's documented Classic-priority algorithm and history.
//! This intentionally retains its source deviation from the 1.12 facing cone.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{commit_owing, ObjectRef, SelectAudience, SelectCommit};
use benilla_protocol::{guid, EntityKind};
use menilla_session::world::ObjectBody;
/// Actual same-call camera projection. Coordinates and viewport use one pixel
/// scale; the host converts canonical raw WoW positions to its current camera.
pub(crate) trait TabProjection {
    fn viewport(&self) -> Option<[f32; 2]>;
    fn screen(&self, position_wow: [f32; 3]) -> Option<[f32; 2]>;
}
/// `TargetPriorityFrustumPullInSides`: the viewport width fraction pulled in from each side.
const FRUSTUM_PULL_SIDES: f32 = 0.10;
/// `TargetPriorityFrustumPullInTop`: the viewport height fraction pulled down from the top.
const FRUSTUM_PULL_TOP: f32 = 0.10;
/// `TargetPriorityFrustumPullInBot`: the viewport height fraction pulled up from the bottom.
const FRUSTUM_PULL_BOT: f32 = 0.10;
/// `TargetPriorityHighlightHistoryMs`: how long a tabbed guid is skipped by repeated presses.
const HISTORY_SECS: f64 = 4.0;
/// The weight per unit of off-centerness (0 at the centre, about 1 at a corner).
const W_SCREEN: f32 = 1.0;
/// The weight per unit of distance over the TAB range.
const W_DIST: f32 = 1.0;
/// Above the other terms' largest sum, so an attacker outranks anything peaceful.
const COMBAT_WITH_ME_BONUS: f32 = 3.0;

/// The reference's scan mode: the `TargetNearest*` shims (`0x489a80` enemy 1, `0x489aa0` friend 2,
/// `0x489ac0`/`0x489ae0` party and raid 3/4) all call one cycler, `0x493f60(reverse, mode)`, and
/// the mode reaches only the per-candidate filter `0x493e40`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScanSide {
    /// Mode 1 (`0x493e73`): alive by the reads-dead triple `0x605f90`, and `CanAttack 0x606980`.
    Enemy,
    /// Mode 2 (`0x493eca`): `CanAssist 0x6066f0`, friendly or better (`0x60671e`), whose
    /// `IsPvP 0x605ff0` leg refuses a creature without `UNIT_FLAG_PVP`; then health > 0 with no
    /// dynflag leg, so a feigning ally counts.
    Friend,
    /// Mode 3 (`0x493eed`): not us, then `0x4e7f70`, a member of our party slots. No health, dead
    /// or reaction leg.
    Party,
    /// Mode 4 (`0x493f15`): not us, then `0x4918e0`, party (`0x4e7f70`) or raid roster
    /// (`0x4baee0`).
    Raid,
}

impl ScanSide {
    /// The side a `TargetNearest*` call's mode names.
    pub(crate) fn of(mode: benilla_ui::script::NearestMode) -> Self {
        use benilla_ui::script::NearestMode;
        match mode {
            NearestMode::Enemy => Self::Enemy,
            NearestMode::Friend => Self::Friend,
            NearestMode::PartyMember => Self::Party,
            NearestMode::RaidMember => Self::Raid,
        }
    }
}

/// `score`, lower is better, includes the fighting-me bonus; `on_screen` is the tier-1 gate.
#[derive(Clone, Copy, Debug)]
struct Candidate {
    entity: ObjectRef,
    guid: u64,
    on_screen: bool,
    score: f32,
}

/// Off-centerness (none off-screen) plus normalized distance, minus the fighting-me bonus.
fn priority_score(off_center: Option<f32>, dist: f32, range: f32, combat_with_me: bool) -> f32 {
    off_center.map_or(0.0, |c| W_SCREEN * c) + W_DIST * (dist / range)
        - if combat_with_me {
            COMBAT_WITH_ME_BONUS
        } else {
            0.0
        }
}

/// On-screen before off-screen, then ascending score.
fn candidate_order(a: &Candidate, b: &Candidate) -> std::cmp::Ordering {
    b.on_screen
        .cmp(&a.on_screen)
        .then(a.score.total_cmp(&b.score))
}

/// The on-screen tier when it is not empty, else every candidate (`AllowAnyOnScreen` = 1).
fn select_pool(cands: &[Candidate]) -> Vec<Candidate> {
    if cands.iter().any(|c| c.on_screen) {
        cands.iter().filter(|c| c.on_screen).copied().collect()
    } else {
        cands.to_vec()
    }
}

/// The best candidate neither current nor visited; else the best non-current, wrapped (the caller
/// clears the history); else the current one itself.
fn pick_forward(
    pool: &[Candidate],
    visited: &[u64],
    current: Option<u64>,
) -> Option<(usize, bool)> {
    if pool.is_empty() {
        return None;
    }
    if let Some(i) = pool
        .iter()
        .position(|c| Some(c.guid) != current && !visited.contains(&c.guid))
    {
        return Some((i, false));
    }
    if let Some(i) = pool.iter().position(|c| Some(c.guid) != current) {
        return Some((i, true));
    }
    Some((0, true))
}

/// The reverse pick: the newest history guid neither current nor gone from the pool, `None` falling
/// through to [`pick_forward`]. The reference steps its snapshot cursor back one slot instead.
fn pick_back(visited: &[u64], pool: &[Candidate], current: Option<u64>) -> Option<usize> {
    visited.iter().rev().find_map(|g| {
        (Some(*g) != current)
            .then(|| pool.iter().position(|c| c.guid == *g))
            .flatten()
    })
}

/// Recently picked guids, skipped by the forward pick: the stand-in for 1.12's snapshot cursor.
#[derive(Default)]
pub(crate) struct TabHistory {
    /// `(guid, when)`, oldest first.
    visited: Vec<(u64, f64)>,
    /// A side switch clears the history, as `0x493f60` rebuilds its list on a mode change.
    side: Option<ScanSide>,
}

impl TabHistory {
    fn prune(&mut self, now: f64) {
        self.visited.retain(|&(_, t)| now - t < HISTORY_SECS);
    }
    fn enter(&mut self, side: ScanSide) {
        if self.side != Some(side) {
            self.visited.clear();
            self.side = Some(side);
        }
    }
    fn guids(&self) -> Vec<u64> {
        self.visited.iter().map(|&(g, _)| g).collect()
    }
    /// Record a visit; a re-visit moves the guid to most recent.
    fn push(&mut self, guid: u64, now: f64) {
        self.visited.retain(|&(g, _)| g != guid);
        self.visited.push((guid, now));
    }
}

fn build(
    audience: &SelectAudience<'_>,
    side: ScanSide,
    range: f32,
    projection: Option<&dyn TabProjection>,
) -> Vec<Candidate> {
    let Some(me) = audience.objects().active_player() else {
        return Vec::new();
    };
    let Some(origin) = audience.position(me) else {
        return Vec::new();
    };
    let valid = |guid: u64, fields: &benilla_protocol::ObjectFields| {
        let pair = audience.relations.me().zip(audience.relations.unit(guid));
        match side {
            ScanSide::Enemy => {
                !fields.unit_reads_dead()
                    && pair
                        .is_some_and(|(me, unit)| audience.relations.get().can_attack(&me, &unit))
            }
            ScanSide::Friend => {
                pair.is_some_and(|(me, unit)| audience.relations.get().can_assist(&me, &unit))
                    && !fields.unit_is_dead()
            }
            ScanSide::Party => audience
                .group
                .is_some_and(|group| group.cells.party_slots().any(|member| member.guid == guid)),
            ScanSide::Raid => audience.group.is_some_and(|group| {
                guid != 0
                    && (group.cells.party_slots().any(|member| member.guid == guid)
                        || group.cells.raid_rows().any(|member| member == guid))
            }),
        }
    };
    let project = |mut position: [f32; 3]| -> Option<f32> {
        let projection = projection?;
        let viewport = projection.viewport()?;
        position[2] += 1.; // source root + Vec3::Y, a vertical yard
        let screen = projection.screen(position)?;
        let (x0, x1) = (
            viewport[0] * FRUSTUM_PULL_SIDES,
            viewport[0] * (1. - FRUSTUM_PULL_SIDES),
        );
        let (y0, y1) = (
            viewport[1] * FRUSTUM_PULL_TOP,
            viewport[1] * (1. - FRUSTUM_PULL_BOT),
        );
        if screen[0] < x0 || screen[0] > x1 || screen[1] < y0 || screen[1] > y1 {
            return None;
        }
        let dx = screen[0] - viewport[0] * 0.5;
        let dy = screen[1] - viewport[1] * 0.5;
        Some(
            (dx * dx + dy * dy).sqrt()
                / ((viewport[0] * viewport[0] + viewport[1] * viewport[1]).sqrt() * 0.5),
        )
    };
    let mut out = Vec::new();
    for (guid, record) in audience.objects().objects() {
        if guid == me
            || !matches!(
                &record.body,
                ObjectBody::World {
                    kind: EntityKind::Unit | EntityKind::Player,
                    ..
                }
            )
        {
            continue;
        }
        let fields = &record.fields;
        if !valid(guid, fields) {
            continue;
        }
        if guid::is_creature_or_pet(guid) {
            if let (Some(types), Some(kind)) = (
                audience.creature_types,
                fields
                    .object_entry()
                    .filter(|&entry| entry != 0)
                    .and_then(|entry| audience.relations.names.creature_type(entry)),
            ) {
                if types.no_tab_target(kind) {
                    continue;
                }
            }
        }
        let Some(position) = record.pose().map(|pose| pose.position) else {
            continue;
        };
        let dist = position
            .into_iter()
            .zip(origin)
            .map(|(a, b)| (a - b) * (a - b))
            .sum::<f32>()
            .sqrt();
        if dist > range {
            continue;
        }
        let off_center = project(position);
        let fighting = side == ScanSide::Enemy
            && fields.unit_target() == Some(me)
            && fields.unit_flags() & (1 << 19) != 0;
        out.push(Candidate {
            entity: ObjectRef::of(guid, record),
            guid,
            on_screen: off_center.is_some(),
            score: priority_score(off_center, dist, range, fighting),
        });
    }
    out.sort_by(candidate_order);
    out
}
pub(crate) fn cycle(
    mode: benilla_ui::script::NearestMode,
    reverse: bool,
    now: f64,
    history: &mut TabHistory,
    range: f32,
    projection: Option<&dyn TabProjection>,
    commit: &mut SelectCommit<'_, '_>,
) {
    let side = ScanSide::of(mode);
    history.enter(side);
    history.prune(now);
    let candidates = build(commit.audience, side, range, projection);
    if candidates.is_empty() {
        return;
    }
    let pool = select_pool(&candidates);
    let visited = history.guids();
    let back = reverse
        .then(|| pick_back(&visited, &pool, commit.selection.guid))
        .flatten();
    let (object, guid, wrapped) = match back {
        Some(i) => (pool[i].entity, pool[i].guid, false),
        None => {
            let Some((i, wrapped)) = pick_forward(&pool, &visited, commit.selection.guid) else {
                return;
            };
            (pool[i].entity, pool[i].guid, wrapped)
        }
    };
    if commit.front_takes(object, guid) {
        if wrapped {
            history.visited.clear();
        }
        history.push(guid, now);
        return;
    }
    if wrapped {
        history.visited.clear();
    }
    if let Some(old) = commit.selection.guid {
        history.push(old, now);
    }
    let old_latches = commit.audience.latches_on(commit.selection.guid);
    let (out, owed) = commit_owing(
        commit.selection,
        commit.seam,
        Some(object),
        guid,
        commit.audience.fields(guid),
        commit.audience.objects().active_player(),
        side == ScanSide::Enemy,
        old_latches,
    );
    if out.changed {
        history.push(guid, now);
    }
    commit.owe_all(owed);
}

#[cfg(test)]
mod tests {
    use super::super::attack_target_valid;
    use super::*;
    use crate::client::{
        relations::{RelUnit, Relations},
        reputations::Reputations,
    };
    fn cand(guid: u64, score: f32, on_screen: bool) -> Candidate {
        Candidate {
            entity: ObjectRef {
                guid,
                allocation: 0,
            },
            guid,
            on_screen,
            score,
        }
    }

    #[test]
    fn priority_score_weighs_center_distance_and_combat() {
        const RANGE: f32 = 41.0;
        assert!(
            priority_score(Some(0.05), 30.0, RANGE, false)
                < priority_score(Some(0.9), 3.0, RANGE, false),
            "a centered far mob outranks a screen-edge close one"
        );
        // Same centrality: the nearest wins.
        assert!(
            priority_score(Some(0.2), 5.0, RANGE, false)
                < priority_score(Some(0.2), 35.0, RANGE, false)
        );
        assert!(
            priority_score(Some(0.9), 40.0, RANGE, true)
                < priority_score(Some(0.0), 1.0, RANGE, false),
            "the combat bonus dominates the geometric terms"
        );
    }

    /// No combat lock: an attacker in the pool never shrinks it.
    #[test]
    fn tier_pool_never_locks() {
        let mut v = [cand(1, 0.1, false), cand(2, 5.0, true), cand(3, 0.5, true)];
        v.sort_by(candidate_order);
        assert_eq!(
            v.map(|c| c.guid),
            [3, 2, 1],
            "on-screen first (even at a worse score), then ascending score"
        );

        // Tier: with any on-screen candidate, off-screen ones drop out of the pool.
        let pool = select_pool(&v);
        assert_eq!(pool.iter().map(|c| c.guid).collect::<Vec<_>>(), [3, 2]);
        // No on-screen candidates at all: the fallback tier is everything.
        let off = [cand(1, 0.3, false), cand(2, 0.1, false)];
        assert_eq!(select_pool(&off).len(), 2);

        // With the attacker current and visited, the pick walks onto the peaceful mob.
        let mixed = [cand(1, -2.0, true), cand(2, 0.2, true)];
        let pool = select_pool(&mixed);
        assert_eq!(pool.len(), 2, "no combat lock — the full tier stays");
        assert_eq!(
            pick_forward(&pool, &[1], Some(1)),
            Some((1, false)),
            "TAB moves off the attacker onto the fresh target"
        );
    }

    #[test]
    fn forward_pick_skips_history_then_wraps() {
        let pool = [
            cand(0xA, 0.1, true),
            cand(0xB, 0.2, true),
            cand(0xC, 0.3, true),
        ];
        // Fresh: best.
        assert_eq!(pick_forward(&pool, &[], None), Some((0, false)));
        // Current is best, nothing visited: next-best.
        assert_eq!(pick_forward(&pool, &[0xA], Some(0xA)), Some((1, false)));
        // Two visited: the third.
        assert_eq!(
            pick_forward(&pool, &[0xA, 0xB], Some(0xB)),
            Some((2, false))
        );
        // All visited: wrap to the best non-current.
        assert_eq!(
            pick_forward(&pool, &[0xA, 0xB, 0xC], Some(0xC)),
            Some((0, true))
        );
        // Only the current selection in the pool: itself, wrapped, which the commit dedups.
        let solo = [cand(0xA, 0.1, true)];
        assert_eq!(pick_forward(&solo, &[0xA], Some(0xA)), Some((0, true)));
        assert_eq!(pick_forward(&[], &[], None), None);
    }

    /// `0x613152`–`0x613169`: a zero-health target is invalid unless dynamic-flag bit 5 is set.
    #[test]
    fn the_attack_orders_final_gate_reads_health_then_can_attack() {
        use benilla_protocol::ObjectFields;
        const HEALTH: u16 = 22;
        const DYNFLAGS: u16 = 143;
        const FLAGS: u16 = 46;
        const TPL: u16 = 35;
        let reps = Reputations::default();
        let unit = |pairs: &[(u16, u32)]| ObjectFields::from_pairs(pairs);
        // With no catalog both reactions are neutral, which `CanAttack`'s mixed arm (< 4) admits,
        // so the legs below decide.
        let me = RelUnit::of(1, &unit(&[(TPL, 1), (FLAGS, 1 << 3)]));
        let rel = Relations {
            factions: None,
            reputations: &reps,
            me: Some(1),
            roster: None,
            units: &crate::client::relations::NoUnits,
        };
        let valid = |s: &ObjectFields| attack_target_valid(&rel, Some(&me), &RelUnit::of(2, s), s);

        assert!(valid(&unit(&[(HEALTH, 120)])), "a live mob");
        assert!(!valid(&unit(&[(HEALTH, 0)])), "a corpse");
        assert!(
            valid(&unit(&[(HEALTH, 0), (DYNFLAGS, 1 << 5)])),
            "0x613159's second leg, verbatim"
        );
        assert!(
            !valid(&unit(&[(HEALTH, 120), (FLAGS, 1 << 25)])),
            "NOT_SELECTABLE is one of CanAttack's disqualifiers"
        );
        // No player is refused.
        let mob = unit(&[(HEALTH, 120)]);
        assert!(!attack_target_valid(
            &rel,
            None,
            &RelUnit::of(2, &mob),
            &mob
        ));
    }

    /// `reverse` is the optional Lua argument of `TargetNearestEnemy` and `TargetNearestFriend`
    /// (fetched with `0x6f1c10`, default 0): back walks the forward order in reverse.
    #[test]
    fn pick_back_walks_the_history_newest_first() {
        let pool = [
            cand(0xA, 0.1, true),
            cand(0xB, 0.2, true),
            cand(0xC, 0.3, true),
        ];
        // Forward over a fresh pool visits A, then B, then C.
        assert_eq!(pick_forward(&pool, &[], None), Some((0, false)));
        assert_eq!(pick_forward(&pool, &[0xA], Some(0xA)), Some((1, false)));
        assert_eq!(
            pick_forward(&pool, &[0xA, 0xB], Some(0xB)),
            Some((2, false))
        );
        // Back from C is B, and back from B is A.
        assert_eq!(pick_back(&[0xA, 0xB, 0xC], &pool, Some(0xC)), Some(1));
        assert_eq!(pick_back(&[0xA, 0xB], &pool, Some(0xB)), Some(0));
        // Nothing behind us: the caller falls through to the forward rule.
        assert_eq!(pick_back(&[], &pool, None), None);
        assert_eq!(pick_back(&[0xA], &pool, Some(0xA)), None);
        // A remembered guid that has left the pool (died, streamed out) is skipped, not picked.
        let shrunk = [cand(0xA, 0.1, true), cand(0xC, 0.3, true)];
        assert_eq!(pick_back(&[0xA, 0xB, 0xC], &shrunk, Some(0xC)), Some(0));
    }

    /// `0x493f60` rebuilds its list when the mode changes.
    #[test]
    fn a_side_switch_clears_the_history() {
        let mut h = TabHistory::default();
        h.enter(ScanSide::Enemy);
        h.push(0xA, 0.0);
        h.push(0xB, 1.0);
        h.enter(ScanSide::Enemy); // same side: nothing happens
        assert_eq!(h.guids(), [0xA, 0xB]);
        h.enter(ScanSide::Friend); // the other side: start from nothing
        assert!(h.guids().is_empty());
    }

    #[test]
    fn history_prunes_and_reorders() {
        let mut h = TabHistory::default();
        h.push(0xA, 0.0);
        h.push(0xB, 1.0);
        h.push(0xA, 2.0); // re-visit: A moves to the back
        assert_eq!(h.guids(), [0xB, 0xA]);
        h.prune(1.0 + HISTORY_SECS); // B (t=1.0) ages out at exactly the window
        assert_eq!(h.guids(), [0xA]);
    }
}
