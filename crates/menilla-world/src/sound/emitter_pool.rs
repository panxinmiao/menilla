//! Pinned benilla-app sound/emitter_pool.rs, backend-only Entity/ECS replacement.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
use myth::prelude::Vec3;
use std::collections::{HashMap, HashSet};
type Entity = u64;

/// Backend capabilities used by the original pump. `emitter` is a persistent
/// sound-source identity, independent of a replaceable output-device voice.
pub trait Output {
    /// The model marker's one-shot lane, without ambient-loop exemptions.
    fn one_shot(&mut self, kit: u32, position: Vec3) -> anyhow::Result<()>;
    /// Apply backend voice cutoff/liveness immediately before the source pool pump.
    fn cull(&mut self, listener: Vec3);
    fn available(&self) -> bool;
    fn has_kit(&self, id: u32) -> bool;
    /// SoundEntries LOOPING selects a GO display marker's ambient-pool lane.
    fn kit_looping(&self, id: u32) -> bool;
    fn create(&mut self, position: Vec3) -> Entity;
    fn reposition(&mut self, emitter: Entity, position: Vec3);
    fn playing(&self, emitter: Entity, kit: u32) -> bool;
    fn gain(&mut self, emitter: Entity, kit: u32, gain: f32);
    fn stop(&mut self, emitter: Entity);
    /// Must force looping and bypass the one-shot NO_DUPLICATES lane.
    fn start(&mut self, emitter: Entity, kit: u32, position: Vec3);
}

/// 32 entries, one per distinct SoundEntries id (`0x461eac`: `0x1c200` over stride `0xe10`); a
/// 33rd id gets handle 0 from `0x461d80` and stays untracked until an entry frees.
const POOL_ENTRIES: usize = 32;

/// 256 emitter records per entry (`[entry+0xC00..+0xCFF]`).
const RECORDS_PER_ENTRY: usize = 256;

/// At most four entries hold a channel at once (`0x4619c0`).
const PLAYING_CAP: usize = 4;

/// The fade a released or cap-evicted channel gets, in seconds (`0x7a5a10(3.0f)`).
const FADE_SECS: f32 = 3.0;

/// One registered emitter (`[entry + 12·rec]`), held by a doodad's anim host or a GameObject.
struct Record {
    owner: Entity,
    pos: Vec3,
}

/// One pool entry: a SoundEntries id, its emitters and the one channel they share.
#[derive(Default)]
struct Entry {
    /// `[+0xE00]`, the SoundEntries id; 0 is free.
    id: u32,
    /// Deviation: the reference marks an unresolvable kit by negating the id (`[+0xE00] = -id`),
    /// so the owner's next `$DSL` re-registers into a fresh entry every cycle; a flag keeps it in
    /// place without the churn. Both are silent.
    failed: bool,
    /// `[+0xC00]`'s active set, in claim order.
    records: Vec<Record>,
    /// The entity carrying this entry's channel (`[+0xE04]`).
    voice: Option<Entity>,
}

impl Entry {
    /// `0x461b40` steps 1-3: occupied, resolvable, with an emitter. This decides whether the cap
    /// walk services the entry, not whether it counts ([`cap_step`]).
    fn entitled(&self) -> bool {
        self.id != 0 && !self.failed && !self.records.is_empty()
    }

    /// The nearest active record (`0x461ca0`); a tie keeps the first (`0x461cf6`).
    fn nearest(&self, listener: Vec3) -> Option<Vec3> {
        self.records
            .iter()
            .map(|r| (listener.distance_squared(r.pos), r.pos))
            .reduce(|best, cand| if cand.0 < best.0 { cand } else { best })
            .map(|(_, pos)| pos)
    }
}

/// A channel fading out over [`FADE_SECS`], detached from its entry: the reference clears
/// `[+0xE04]` as the fade starts (`0x461d20`, `0x4619c5`), so the entry is free at once.
struct Fading {
    emitter: Entity,
    kit: u32,
    gain: f32,
}

/// The pool itself.
pub struct AmbientEmitterPool {
    entries: [Entry; POOL_ENTRIES],
    /// Each owner's entry, the reference's per-owner handle (`[CMapDoodadDef+0x168]`,
    /// `[handler+0x18]`); one per owner, so a GameObject's `$DSL` and its looping display slot
    /// contend for it.
    handles: HashMap<Entity, usize>,
    fading: Vec<Fading>,
    /// Kit ids already warned about; a `$DSL` re-fires every animation cycle.
    complained: HashSet<u32>,
    /// The last logged `(kit id, live)` census, so the log line reports edges only.
    last_census: Vec<(u32, bool)>,
    /// The last logged ids withheld by the cap, part of the same edge key.
    last_withheld: Vec<u32>,
}

impl Default for AmbientEmitterPool {
    fn default() -> Self {
        Self {
            entries: std::array::from_fn(|_| Entry::default()),
            handles: HashMap::default(),
            fading: Vec::new(),
            complained: HashSet::new(),
            last_census: Vec::new(),
            last_withheld: Vec::new(),
        }
    }
}

impl AmbientEmitterPool {
    /// Original fade/resolve/index-ordered pump. Failed starts consume no slot.
    pub fn pump(&mut self, dt: f32, listener: Vec3, out: &mut impl Output) {
        if !out.available() {
            return;
        }
        let step = if FADE_SECS > 0. { dt / FADE_SECS } else { 1. };
        self.fading.retain_mut(|f| {
            f.gain -= step;
            if f.gain <= 0. || !out.playing(f.emitter, f.kit) {
                out.stop(f.emitter);
                return false;
            }
            out.gain(f.emitter, f.kit, f.gain);
            true
        });
        for entry in &mut self.entries {
            if entry.id != 0 && !entry.failed && !out.has_kit(entry.id) {
                entry.failed = true;
                self.complained.insert(entry.id);
            }
        }
        let mut sounding = 0;
        let mut census = Vec::new();
        let mut withheld = Vec::new();
        for e in 0..POOL_ENTRIES {
            match cap_step(self.entries[e].entitled(), sounding) {
                CapStep::Skip => {
                    self.retire(e);
                    continue;
                }
                CapStep::Retire => {
                    withheld.push(self.entries[e].id);
                    self.retire(e);
                    continue;
                }
                CapStep::Service => {}
            }
            let id = self.entries[e].id;
            let Some(nearest) = self.entries[e].nearest(listener) else {
                continue;
            };
            let emitter = if let Some(em) = self.entries[e].voice {
                out.reposition(em, nearest);
                em
            } else {
                let em = out.create(nearest);
                self.entries[e].voice = Some(em);
                em
            };
            if out.playing(emitter, id) {
                sounding += 1;
                census.push((id, true));
                continue;
            }
            out.start(emitter, id, nearest);
            let live = out.playing(emitter, id);
            if live {
                sounding += 1;
            }
            census.push((id, live));
        }
        self.last_census = census;
        self.last_withheld = withheld;
    }

    /// Map replacement despawns all owners; release rather than reset the pool,
    /// so the original three-second orphan fades survive a map transition.
    pub fn release_all(&mut self) {
        let owners = self.handles.keys().copied().collect::<Vec<_>>();
        for owner in owners {
            self.release(owner);
        }
    }

    pub fn stats(&self) -> serde_json::Value {
        serde_json::json!({"registered_owners":self.handles.len(),
            "occupied_entries":self.entries.iter().filter(|e|e.id!=0).count(),
            "serviced":self.last_census,"withheld":self.last_withheld,
            "missing_kits":self.complained.iter().copied().collect::<Vec<_>>(),
            "fading":self.fading.len()})
    }
    /// The compare-and-swap registrar: a placed doodad's `$DSL` (`0x69521d`) and the display-slot
    /// loop lane (`0x5f4083`). The same id only moves the record, so a loop never retriggers on
    /// wrap; a different id releases and re-registers, so `bellows.m2`'s two `$DSL` ids alternate
    /// through one slot.
    pub fn register(&mut self, owner: Entity, id: u32, pos: Vec3, listener: Vec3) {
        if let Some(&e) = self.handles.get(&owner) {
            if self.entries[e].id == id {
                self.reposition(e, owner, pos);
                return;
            }
            self.release(owner);
        }
        // `0x461e60`: the entry already holding this id, else the first free one.
        let Some(e) = self
            .entries
            .iter()
            .position(|x| x.id == id)
            .or_else(|| self.entries.iter().position(|x| x.id == 0))
        else {
            return; // all 32 entries hold other ids: untracked until one frees
        };
        if self.entries[e].id == 0 {
            self.entries[e].id = id;
            self.entries[e].failed = false;
        }
        if self.entries[e].records.len() >= RECORDS_PER_ENTRY {
            // `0x461a60`: evict the first record, in claim order, farther than the newcomer, or
            // reject the newcomer when none is.
            let d = listener.distance_squared(pos);
            let Some(victim) = self.entries[e]
                .records
                .iter()
                .position(|r| listener.distance_squared(r.pos) > d)
            else {
                return;
            };
            let gone = self.entries[e].records.remove(victim);
            self.handles.remove(&gone.owner);
        }
        self.entries[e].records.push(Record { owner, pos });
        self.handles.insert(owner, e);
    }

    /// A GameObject's `$DSL` (`0x5f3fe5`): registers when it holds nothing, else only repositions;
    /// it never compares the id, so a second id (Onyxia's lava trap's `$DSL(8682)`) never
    /// displaces the first. Only the state dispatch or despawn clears it: GameObjects have no
    /// `$DSE` arm.
    pub fn register_keeping_first(&mut self, owner: Entity, id: u32, pos: Vec3, listener: Vec3) {
        if let Some(&e) = self.handles.get(&owner) {
            self.reposition(e, owner, pos);
            return;
        }
        self.register(owner, id, pos, listener);
    }

    /// Move `owner`'s record in entry `e`, leaving its id and channel alone (`0x462000`).
    fn reposition(&mut self, e: usize, owner: Entity, pos: Vec3) {
        if let Some(r) = self.entries[e]
            .records
            .iter_mut()
            .find(|r| r.owner == owner)
        {
            r.pos = pos;
        }
    }

    /// Release `owner`'s record (`0x461f80` → `0x461d20`); the last one frees the entry and fades
    /// its channel. Reached from a doodad's `$DSE`, a GameObject's state dispatch (`0x5f3cc8`) and
    /// a despawn (`0x6a0840`). There is no map-change reset: the reference's (`0x461a20`) runs only
    /// at shutdown.
    pub fn release(&mut self, owner: Entity) {
        let Some(e) = self.handles.remove(&owner) else {
            return;
        };
        let entry = &mut self.entries[e];
        entry.records.retain(|r| r.owner != owner);
        if !entry.records.is_empty() {
            return;
        }
        let (kit, voice) = (entry.id, entry.voice);
        *entry = Entry::default();
        if let Some(emitter) = voice {
            self.fading.push(Fading {
                emitter,
                kit,
                gain: 1.0,
            });
        }
    }

    /// The cap's eviction (`0x4619c5`): fade the channel, keep the id and records.
    fn retire(&mut self, e: usize) {
        let (kit, voice) = {
            let entry = &mut self.entries[e];
            (entry.id, entry.voice.take())
        };
        if let Some(emitter) = voice {
            self.fading.push(Fading {
                emitter,
                kit,
                gain: 1.0,
            });
        }
    }
}

/// What the cap walk does with one entry, over ascending index (`0x4619c0`-`0x4619f9`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CapStep {
    /// Not entitled: costs the cap nothing and gets no service.
    Skip,
    /// Under the cap: start or reposition, then count it if its channel is live.
    Service,
    /// Four are sounding: fade this channel and keep the entry (`0x4619c5`).
    Retire,
}

/// One step of the cap walk. `sounding_so_far` counts entries whose channel is live and in
/// range, in claim order: `0x461b40` returns `[+0xE04] != 0 && 0x7a5810(ch) && !0x7a5870(ch)`,
/// and `0x7a5870` is the `DistanceCutoff` bit that `0x7a5000` sets as it stops an out-of-range
/// channel. So a far ambience holds none of the four, but among audible ones a nearer fifth never
/// takes over. A kit with `DistanceCutoff` 0 is never culled (`0x7a5cca`) and holds a slot at
/// any distance.
const fn cap_step(entitled: bool, sounding_so_far: usize) -> CapStep {
    if !entitled {
        CapStep::Skip
    } else if sounding_so_far >= PLAYING_CAP {
        CapStep::Retire
    } else {
        CapStep::Service
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Entities are only identities here: the pool never looks one up.
    fn doodads(n: u32) -> Vec<Entity> {
        (0..n).map(u64::from).collect()
    }

    fn pool_with(entries: &[(u32, usize)]) -> AmbientEmitterPool {
        let mut pool = AmbientEmitterPool::default();
        let ds = doodads(entries.len() as u32 * 2);
        for (i, (id, records)) in entries.iter().enumerate() {
            for r in 0..*records {
                pool.entries[i].records.push(Record {
                    owner: ds[r % ds.len()],
                    pos: Vec3::ZERO,
                });
            }
            pool.entries[i].id = *id;
        }
        pool
    }

    /// N doodads naming one kit share one entry, and so one channel.
    #[test]
    fn every_doodad_naming_one_kit_shares_a_single_entry() {
        let mut pool = AmbientEmitterPool::default();
        let ds = doodads(30);
        for (i, d) in ds.iter().enumerate() {
            pool.register(*d, 3378, Vec3::new(i as f32, 0.0, 0.0), Vec3::ZERO);
        }
        assert_eq!(pool.entries.iter().filter(|e| e.id != 0).count(), 1);
        assert_eq!(pool.entries[0].records.len(), 30);
        // Its channel goes to the nearest of the thirty.
        assert_eq!(
            pool.entries[0]
                .nearest(Vec3::new(29.0, 0.0, 0.0))
                .unwrap()
                .x,
            29.0
        );
        assert_eq!(pool.entries[0].nearest(Vec3::ZERO).unwrap().x, 0.0);
    }

    /// `0x461cf6` discards a candidate that is not strictly closer.
    #[test]
    fn a_tie_for_nearest_keeps_the_first_record() {
        let mut pool = AmbientEmitterPool::default();
        let ds = doodads(2);
        pool.register(ds[0], 7, Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        pool.register(ds[1], 7, Vec3::new(0.0, 0.0, -5.0), Vec3::ZERO);
        assert_eq!(pool.entries[0].nearest(Vec3::ZERO).unwrap().z, 5.0);
    }

    /// The same id only repositions (`0x462000`).
    #[test]
    fn re_firing_the_same_id_only_moves_the_record() {
        let mut pool = AmbientEmitterPool::default();
        let d = doodads(1)[0];
        pool.register(d, 3378, Vec3::ZERO, Vec3::ZERO);
        pool.register(d, 3378, Vec3::new(1.0, 2.0, 3.0), Vec3::ZERO);
        assert_eq!(pool.entries[0].records.len(), 1);
        assert_eq!(pool.entries[0].records[0].pos, Vec3::new(1.0, 2.0, 3.0));
    }

    /// `0x5f3fe5` never swaps: Onyxia's lava trap's `$DSL(8682)` on Custom0 never displaces its
    /// Stand `$DSL(8681)`.
    #[test]
    fn the_gameobject_arm_keeps_the_id_it_first_registered() {
        let mut pool = AmbientEmitterPool::default();
        let go = doodads(1)[0];
        pool.register_keeping_first(go, 8681, Vec3::ZERO, Vec3::ZERO);
        pool.register_keeping_first(go, 8682, Vec3::new(1.0, 0.0, 0.0), Vec3::ZERO);
        assert_eq!(pool.entries.iter().filter(|e| e.id != 0).count(), 1);
        assert_eq!(pool.entries[0].id, 8681, "8682 must not displace it");
        // The second marker still moved the record.
        assert_eq!(pool.entries[0].records[0].pos, Vec3::new(1.0, 0.0, 0.0));
        pool.release(go);
        pool.register_keeping_first(go, 8682, Vec3::ZERO, Vec3::ZERO);
        assert_eq!(pool.entries[0].id, 8682);
    }

    /// A GameObject's `$DSL` and looping display slot share `[handler+0x18]`, and the display
    /// slot's compare-and-swap displaces.
    #[test]
    fn the_display_slot_lane_shares_the_owners_one_handle() {
        let mut pool = AmbientEmitterPool::default();
        let go = doodads(1)[0];
        pool.register_keeping_first(go, 3880, Vec3::ZERO, Vec3::ZERO); // its `$DSL`
        pool.register(go, 4694, Vec3::ZERO, Vec3::ZERO); // a looping display slot
        assert_eq!(pool.entries.iter().filter(|e| e.id != 0).count(), 1);
        assert_eq!(pool.entries[0].id, 4694);
    }

    /// `bellows.m2`: two `$DSL` ids alternate through the doodad's one handle.
    #[test]
    fn a_different_id_moves_the_doodads_one_registration() {
        let mut pool = AmbientEmitterPool::default();
        let d = doodads(1)[0];
        pool.register(d, 1000, Vec3::ZERO, Vec3::ZERO);
        pool.register(d, 2000, Vec3::ZERO, Vec3::ZERO);
        assert_eq!(pool.entries.iter().filter(|e| e.id != 0).count(), 1);
        assert_eq!(pool.entries.iter().find(|e| e.id != 0).unwrap().id, 2000);
    }

    /// Releasing the last record frees the entry (`0x461d20`).
    #[test]
    fn the_last_release_frees_the_entry() {
        let mut pool = AmbientEmitterPool::default();
        let ds = doodads(2);
        pool.register(ds[0], 42, Vec3::ZERO, Vec3::ZERO);
        pool.register(ds[1], 42, Vec3::ZERO, Vec3::ZERO);
        pool.release(ds[0]);
        assert_eq!(pool.entries[0].id, 42, "one emitter left: the id stays");
        pool.release(ds[1]);
        assert_eq!(pool.entries[0].id, 0);
        assert!(pool.handles.is_empty());
    }

    /// `0x461e60`: a 33rd id evicts nothing; its re-firing `$DSL` takes the next free entry.
    #[test]
    fn a_thirty_third_distinct_id_is_untracked_until_an_entry_frees() {
        let mut pool = AmbientEmitterPool::default();
        let ds = doodads(POOL_ENTRIES as u32 + 1);
        for (i, d) in ds.iter().enumerate() {
            pool.register(*d, 100 + i as u32, Vec3::ZERO, Vec3::ZERO);
        }
        assert_eq!(pool.handles.len(), POOL_ENTRIES);
        let late = ds[POOL_ENTRIES];
        assert!(!pool.handles.contains_key(&late));

        pool.release(ds[0]);
        pool.register(late, 100 + POOL_ENTRIES as u32, Vec3::ZERO, Vec3::ZERO);
        assert_eq!(pool.entries[0].id, 100 + POOL_ENTRIES as u32);
    }

    /// `0x461a60`: the first record in claim order farther than the newcomer goes.
    #[test]
    fn the_two_hundred_and_fifty_seventh_record_evicts_the_first_farther_one() {
        let mut pool = AmbientEmitterPool::default();
        let ds = doodads(RECORDS_PER_ENTRY as u32 + 1);
        // Records 0..255 at x = 255 down to 0: record 0 is the farthest, record 255 the nearest.
        for (i, d) in ds.iter().take(RECORDS_PER_ENTRY).enumerate() {
            let x = (RECORDS_PER_ENTRY - 1 - i) as f32;
            pool.register(*d, 9, Vec3::new(x, 0.0, 0.0), Vec3::ZERO);
        }
        assert_eq!(pool.entries[0].records.len(), RECORDS_PER_ENTRY);

        // A newcomer at x = 10: record 0 (x = 255) is the first farther one and goes.
        let late = ds[RECORDS_PER_ENTRY];
        pool.register(late, 9, Vec3::new(10.0, 0.0, 0.0), Vec3::ZERO);
        assert_eq!(pool.entries[0].records.len(), RECORDS_PER_ENTRY);
        assert!(
            !pool.handles.contains_key(&ds[0]),
            "the evicted one loses its handle"
        );
        assert_eq!(
            pool.entries[0].records[0].pos.x,
            (RECORDS_PER_ENTRY - 2) as f32
        );
        assert_eq!(pool.entries[0].records.last().unwrap().pos.x, 10.0);
    }

    /// A newcomer farther than every incumbent is rejected.
    #[test]
    fn a_record_farther_than_all_of_them_is_rejected() {
        let mut pool = AmbientEmitterPool::default();
        let ds = doodads(RECORDS_PER_ENTRY as u32 + 1);
        for d in ds.iter().take(RECORDS_PER_ENTRY) {
            pool.register(*d, 9, Vec3::new(1.0, 0.0, 0.0), Vec3::ZERO);
        }
        let late = ds[RECORDS_PER_ENTRY];
        pool.register(late, 9, Vec3::new(500.0, 0.0, 0.0), Vec3::ZERO);
        assert_eq!(pool.entries[0].records.len(), RECORDS_PER_ENTRY);
        assert!(!pool.handles.contains_key(&late));
    }

    /// [`cap_step`] folded as [`pump_emitters`] folds it, with liveness given; returns
    /// `(sounding, withheld)` indices.
    fn walk(pool: &AmbientEmitterPool, live: impl Fn(usize) -> bool) -> (Vec<usize>, Vec<usize>) {
        let (mut sounding, mut withheld) = (Vec::new(), Vec::new());
        for e in 0..POOL_ENTRIES {
            match cap_step(pool.entries[e].entitled(), sounding.len()) {
                CapStep::Skip => {}
                CapStep::Retire => withheld.push(e),
                CapStep::Service => {
                    if live(e) {
                        sounding.push(e);
                    }
                }
            }
        }
        (sounding, withheld)
    }

    /// The cap picks by entry index and stops at four sounding entries.
    #[test]
    fn the_cap_admits_the_first_four_sounding_entries_by_index() {
        let pool = pool_with(&[(10, 1), (20, 1), (30, 1), (40, 1), (50, 1), (60, 1)]);
        let (sounding, withheld) = walk(&pool, |_| true);
        assert_eq!(sounding, vec![0, 1, 2, 3]);
        assert_eq!(withheld, vec![4, 5]);
    }

    /// A serviced entry with no live channel consumes no slot (`0x461b40`, `0x7a5870`). The ids are
    /// four out-of-range Stratholme ambiences ahead of an in-range fire.
    #[test]
    fn a_serviced_but_silent_entry_does_not_consume_a_cap_slot() {
        let pool = pool_with(&[(3255, 1), (3379, 1), (4694, 1), (4855, 1), (6437, 1)]);
        let (sounding, withheld) = walk(&pool, |e| e == 4); // only the fire is in range
        assert_eq!(sounding, vec![4], "the audible fifth sounds");
        assert!(
            withheld.is_empty(),
            "nothing was ever withheld: {withheld:?}"
        );
    }

    /// Free, emitter-less and failed entries cost the cap nothing.
    #[test]
    fn unentitled_entries_do_not_consume_a_cap_slot() {
        let mut pool = pool_with(&[(10, 1), (0, 0), (30, 0), (40, 1), (50, 1), (60, 1), (70, 1)]);
        pool.entries[3].failed = true;
        let (sounding, _) = walk(&pool, |_| true);
        assert_eq!(sounding, vec![0, 4, 5, 6]);
    }

    /// Among audible entries distance does not arbitrate: a fifth on the listener stays silent
    /// behind four earlier ones still inside their cutoffs.
    #[test]
    fn distance_never_promotes_a_fifth_entry_over_an_earlier_audible_one() {
        let mut pool = AmbientEmitterPool::default();
        let ds = doodads(5);
        for (i, d) in ds.iter().enumerate().take(4) {
            pool.register(*d, 100 + i as u32, Vec3::new(400.0, 0.0, 0.0), Vec3::ZERO);
        }
        pool.register(ds[4], 999, Vec3::ZERO, Vec3::ZERO);
        let (sounding, withheld) = walk(&pool, |_| true); // all four incumbents audible
        assert_eq!(sounding, vec![0, 1, 2, 3]);
        assert_eq!(
            withheld,
            vec![4],
            "the near fifth is held back by claim order, not distance"
        );
    }
}
