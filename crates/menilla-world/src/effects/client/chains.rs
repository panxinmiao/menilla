//! Source one-use ChainHops, actual asynchronous BLP readiness and the shared
//! ChainRuntime. No target election, shader or catalog is duplicated here.
use super::super::chain::{ChainBinding, ChainPlay, ChainRuntime};
use super::*;
use benilla_formats::{ChainEffect, ChainProc};
struct Waiting {
    owner: RenderOwner,
    spell: u32,
    proc: ChainProc,
    effect: ChainEffect,
    targets: Vec<RenderOwner>,
    born: f64,
}
#[derive(Default)]
pub(super) struct Chains {
    pub runtime: ChainRuntime<RenderOwner>,
    records: BTreeMap<u32, ChainEffect>,
    pub tags: BTreeMap<u32, u16>,
    pub hops: BTreeMap<RenderOwner, Vec<RenderOwner>>,
    pub plays: Vec<(RenderOwner, u32, ChainProc, f64)>,
    waiting: Vec<Waiting>,
    participants: BTreeSet<RenderOwner>,
    pub(super) serial: Option<u64>,
}
impl Chains {
    pub fn clear(&mut self) {
        self.runtime.clear();
        self.hops.clear();
        self.plays.clear();
        self.waiting.clear();
        self.participants.clear();
        self.serial = None;
    }
    pub fn owners(&self) -> impl Iterator<Item = RenderOwner> + '_ {
        self.participants
            .iter()
            .copied()
            .chain(self.hops.keys().copied())
            .chain(self.hops.values().flatten().copied())
    }
    pub fn reap(&mut self, owner: RenderOwner, spell: Option<u32>) {
        for id in self
            .tags
            .keys()
            .copied()
            .filter(|id| spell.is_none_or(|s| s == *id))
        {
            self.runtime.stop(owner, id);
        }
        self.waiting
            .retain(|w| !(w.owner == owner && w.proc.flag && spell.is_none_or(|s| s == w.spell)));
        // Source spawn_chain_beams consumes the whole cut lane before reading
        // this frame's Play messages, including a previous missile's arrival.
    }
    pub fn release(&mut self, owner: RenderOwner) {
        self.reap(owner, None);
        self.hops.remove(&owner);
        self.waiting.retain(|w| w.owner != owner);
        self.plays.retain(|p| p.0 != owner);
    }
    pub fn release_guid(&mut self, guid: u64) {
        let owners: Vec<_> = self.owners().filter(|o| o.guid == guid).collect();
        for owner in owners {
            self.release(owner);
        }
    }
}
impl ClientSpellEffects {
    /// Borrowed rows from NativeSession's one SpellVisualCatalog. No reload.
    pub fn configure_chain(
        &mut self,
        spell: u32,
        proc: ChainProc,
        effect: ChainEffect,
        dest_tag: Option<u16>,
    ) {
        self.chains.tags.insert(spell, dest_tag.unwrap_or(34));
        self.chains.records.insert(proc.effect_id, effect);
    }
    pub(super) fn chain_frame(
        &mut self,
        actors: &BTreeMap<RenderOwner, ActorFrame>,
        units: &[Unit],
        now: f64,
        effects: &super::super::EffectsRuntime,
        eye: Vec3,
        target: Vec3,
        groups: &mut Vec<DrawGroup>,
    ) {
        for (owner, spell, proc, born) in std::mem::take(&mut self.chains.plays) {
            let hops = self.chains.hops.remove(&owner).unwrap_or_default();
            let Some(unit) = units.iter().find(|u| u.owner == owner) else {
                continue;
            };
            let targets = if unit.channel == spell && hops.len() <= 1 {
                unit.channel_object.map_or(hops, |t| vec![t])
            } else {
                hops
            };
            if spell == 0 || proc.beams == 0 || targets.is_empty() {
                continue;
            }
            let Some(effect) = self.chains.records.get(&proc.effect_id).cloned() else {
                continue;
            };
            self.request(&effect.texture);
            self.chains.participants.insert(owner);
            self.chains.participants.extend(targets.iter().copied());
            self.chains.waiting.push(Waiting {
                owner,
                spell,
                proc,
                effect,
                targets,
                born,
            });
        }
        let mut ready = Vec::new();
        self.chains.waiting.retain(|w| {
            if !units.iter().any(|u| u.owner == w.owner) {
                return false;
            }
            let elapsed = (now - w.born).max(0.) as f32;
            if !w.proc.flag
                && elapsed >= w.targets.len() as f32 * w.effect.bolt_life_ms as f32 / 1000.
            {
                return false;
            }
            if let Some(&texture) = self.texture_ids.get(&key(&w.effect.texture)) {
                ready.push((
                    ChainPlay {
                        spell_id: w.spell,
                        caster: w.owner,
                        targets: w.targets.clone(),
                        binding: ChainBinding {
                            effect: w.effect.clone(),
                            proc: w.proc,
                            texture,
                            dest_tag: self.chains.tags.get(&w.spell).copied(),
                        },
                        seed: 0x9E37_79B9 ^ (w.spell.wrapping_mul(2654435761)),
                    },
                    elapsed,
                ));
                false
            } else {
                true
            }
        });
        for (play, elapsed) in ready {
            self.chains.runtime.play_backdated(play, elapsed);
        }
        self.chains
            .participants
            .retain(|o| units.iter().any(|u| u.owner == *o));
        // Persistent beams end only on source reap/release or actual owner loss.
        self.chains.runtime.sample_endpoints(&|owner, request| {
            let a = actors.get(&owner)?;
            use menilla_assets::source_attachments::Endpoint as E;
            Some(match request {
                E::ChainCaster => a.chain_caster,
                E::ChainTarget(tag) => *a.chain_targets.get(&tag.unwrap_or(34))?,
                _ => a.world.w_axis.truncate(),
            })
        });
        let frame = self.chains.runtime.frame(eye, target);
        if !frame.batches.is_empty() {
            let serial = *self
                .chains
                .serial
                .get_or_insert_with(|| effects.reserve_owner_serial());
            groups.push(DrawGroup {
                depth: 0.,
                serial,
                far: false,
                frame,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row() -> ChainEffect {
        ChainEffect {
            avg_seg_len: 2.,
            half_width: 0.1,
            noise_scale: 0.01,
            scroll_period_s: -0.5,
            bolt_life_ms: 500,
            bolt_stagger_ms: 100,
            texture: "Textures\\Beam.blp".into(),
        }
    }
    fn unit(owner: RenderOwner) -> Unit {
        Unit {
            owner,
            dead: false,
            position_wow: [0.; 3],
            auras: vec![],
            channel: 0,
            channel_object: None,
            channel_visual: None,
        }
    }
    #[test]
    fn chain_dispatch_consumes_hops_even_when_the_actual_row_is_unavailable() {
        let owner = (Owner {
            guid: 1,
            allocation: 2,
        })
        .unbound();
        let target = (Owner {
            guid: 3,
            allocation: 4,
        })
        .unbound();
        let mut r = ClientSpellEffects::default();
        let effects = super::super::super::EffectsRuntime::default();
        let proc = ChainProc {
            effect_id: 1,
            beams: 1,
            flag: false,
            ty: 12,
        };
        r.chains.hops.insert(owner, vec![target]);
        r.chains.plays.push((owner, 421, proc, 0.));
        r.chain_frame(
            &BTreeMap::new(),
            &[unit(owner), unit(target)],
            0.,
            &effects,
            Vec3::Z,
            Vec3::ZERO,
            &mut Vec::new(),
        );
        assert!(!r.chains.hops.contains_key(&owner));
        assert!(r.chains.waiting.is_empty());
        r.configure_chain(421, proc, row(), Some(15));
        r.chains.plays.push((owner, 421, proc, 0.));
        r.chain_frame(
            &BTreeMap::new(),
            &[unit(owner), unit(target)],
            0.,
            &effects,
            Vec3::Z,
            Vec3::ZERO,
            &mut Vec::new(),
        );
        assert!(
            r.chains.waiting.is_empty(),
            "an old hop array is never replayed by a later valid CharProc"
        );
    }
    #[test]
    fn actual_channel_object_fallback_and_reap_keep_cast_beams_independent() {
        let owner = (Owner {
            guid: 1,
            allocation: 2,
        })
        .unbound();
        let target = (Owner {
            guid: 3,
            allocation: 4,
        })
        .unbound();
        let mut r = ClientSpellEffects::default();
        let effects = super::super::super::EffectsRuntime::default();
        let proc = ChainProc {
            effect_id: 8,
            beams: 1,
            flag: true,
            ty: 0,
        };
        r.configure_chain(689, proc, row(), Some(15));
        let mut caster = unit(owner);
        caster.channel = 689;
        caster.channel_object = Some(target);
        r.chains.plays.push((owner, 689, proc, 0.));
        r.chain_frame(
            &BTreeMap::new(),
            &[caster.clone(), unit(target)],
            0.,
            &effects,
            Vec3::Z,
            Vec3::ZERO,
            &mut Vec::new(),
        );
        assert_eq!(r.chains.waiting[0].targets, vec![target]);
        let cast = ChainProc {
            flag: false,
            ty: 12,
            ..proc
        };
        r.configure_chain(421, cast, row(), None);
        r.chains.hops.insert(owner, vec![target]);
        r.chains.plays.push((owner, 421, cast, 0.));
        r.chain_frame(
            &BTreeMap::new(),
            &[caster, unit(target)],
            0.,
            &effects,
            Vec3::Z,
            Vec3::ZERO,
            &mut Vec::new(),
        );
        r.chains.reap(owner, None);
        assert_eq!(r.chains.waiting.len(), 1);
        assert_eq!(
            r.chains.waiting[0].spell, 421,
            "hold reap takes flagged channels, not ordinary cast-beam life"
        );
    }
}
