//! Pinned631 DeathStamps and arm_loot_fx, keyed by the actual retained Entity.
//! This owns presentation latches only, never health, corpse/loot entitlement,
//! server requests or a replacement death clock.
use crate::client::{
    NativeSession,
    death_loot::{self, Edge, Receipt},
};
use benilla_formats::SpellVisualCatalog;
use benilla_protocol::{
    EntityKind,
    field::{FIELD_CORPSE_DYNAMIC_FLAGS, FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_HEALTH},
};
use menilla_session::world::{ObjectNotice, ObjectWorld};
use menilla_world::{
    WorldView,
    effects::client::{Command, RenderOwner},
    presentation::actors::ActorEntity,
    runtime::actor_pose::CastAnimationEvent,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Art {
    effect: u32,
    path: String,
}
impl Art {
    fn read(visuals: Option<&SpellVisualCatalog>) -> Option<Self> {
        let (effect, path) = visuals?.loot_art_effect()?;
        Some(Self {
            effect,
            path: path.into(),
        })
    }
}
#[derive(Clone, Copy, Debug)]
struct Facts {
    kind: EntityKind,
    dead: bool,
    lootable: bool,
}
impl Facts {
    fn unit(self) -> bool {
        matches!(self.kind, EntityKind::Unit | EntityKind::Player)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum Action {
    Release {
        owner: RenderOwner,
        at: u64,
    },
    Reap {
        owner: RenderOwner,
        at: Option<u64>,
    },
    Sparkle {
        owner: RenderOwner,
        art: Art,
        unit: bool,
        at: Option<u64>,
    },
}
#[derive(Default)]
struct Kernel {
    stamped: BTreeSet<RenderOwner>,
    fresh: BTreeSet<RenderOwner>,
    armed: BTreeSet<RenderOwner>,
    edges: Vec<(RenderOwner, EntityKind, Edge)>,
    stamps: Vec<RenderOwner>,
    thuds: Vec<RenderOwner>,
    art: Option<Art>,
}
impl Kernel {
    fn stamp(&mut self, owner: RenderOwner) {
        self.stamped.insert(owner);
        self.fresh.insert(owner);
    }
    fn add(
        &mut self,
        owner: RenderOwner,
        at: Option<u64>,
        facts: &BTreeMap<RenderOwner, Facts>,
        art: Option<&Art>,
        out: &mut Vec<Action>,
    ) {
        let Some(art) = art else {
            return;
        };
        if facts.get(&owner).is_some_and(|f| f.unit() && f.lootable) && self.armed.insert(owner) {
            out.push(Action::Sparkle {
                owner,
                art: art.clone(),
                unit: true,
                at,
            });
        }
    }
    fn prepare(&mut self, facts: &BTreeMap<RenderOwner, Facts>, art: Option<Art>) -> Vec<Action> {
        // These are last frame's actual driver stamps: they exist before the
        // field watcher and may be cleared by this frame's revive edge.
        for owner in std::mem::take(&mut self.stamps) {
            self.stamp(owner);
        }
        let full_sweep = self.art != art;
        self.art = art.clone();
        let mut out = vec![];
        let mut arrived = BTreeSet::new();
        let mut corpses = BTreeMap::new();
        for (owner, kind, edge) in std::mem::take(&mut self.edges) {
            let Edge::Field {
                index,
                old,
                new,
                at,
            } = edge
            else {
                arrived.insert(owner);
                if kind == EntityKind::Corpse {
                    corpses.insert(owner, None);
                }
                continue;
            };
            if kind == EntityKind::Corpse && index == FIELD_CORPSE_DYNAMIC_FLAGS {
                corpses.insert(owner, Some(at));
                continue;
            }
            if !matches!(kind, EntityKind::Unit | EntityKind::Player) {
                continue;
            }
            if index == FIELD_UNIT_HEALTH {
                if old as i32 > 0 && new as i32 <= 0 {
                    out.push(Action::Release { owner, at });
                    self.armed.remove(&owner);
                }
                if old as i32 <= 0 && new as i32 > 0 {
                    self.stamped.remove(&owner);
                    self.fresh.remove(&owner);
                }
            }
            if index != FIELD_UNIT_DYNAMIC_FLAGS {
                continue;
            }
            if old & 1 != 0 && new & 1 == 0 {
                if self.armed.remove(&owner) {
                    out.push(Action::Reap {
                        owner,
                        at: Some(at),
                    });
                }
            } else if new & 1 != 0 && self.stamped.contains(&owner) {
                out.push(Action::Release { owner, at });
                self.armed.remove(&owner);
                self.add(owner, Some(at), facts, art.as_ref(), &mut out);
            }
        }
        for owner in std::mem::take(&mut self.thuds) {
            self.add(owner, None, facts, art.as_ref(), &mut out);
        }
        for owner in arrived {
            if facts.get(&owner).is_some_and(|f| f.unit() && f.dead) {
                self.stamp(owner);
            }
        }
        let fresh = if full_sweep {
            self.fresh.clear();
            self.stamped.iter().copied().collect::<Vec<_>>()
        } else {
            std::mem::take(&mut self.fresh).into_iter().collect()
        };
        for owner in fresh {
            self.add(owner, None, facts, art.as_ref(), &mut out);
        }
        self.armed.retain(|owner| facts.contains_key(owner));
        self.stamped.retain(|owner| facts.contains_key(owner));
        let Some(art) = art else {
            return out;
        };
        if full_sweep {
            corpses.extend(
                facts
                    .iter()
                    .filter(|(_, f)| f.kind == EntityKind::Corpse)
                    .map(|(&owner, _)| (owner, None)),
            );
        }
        for (owner, at) in corpses {
            let Some(f) = facts.get(&owner) else {
                continue;
            };
            if f.lootable {
                if self.armed.insert(owner) {
                    out.push(Action::Sparkle {
                        owner,
                        art: art.clone(),
                        unit: false,
                        at,
                    });
                }
            } else if self.armed.remove(&owner) {
                out.push(Action::Reap { owner, at });
            }
        }
        out
    }
    fn clear(&mut self) {
        self.stamped.clear();
        self.fresh.clear();
        self.armed.clear();
        self.edges.clear();
        self.stamps.clear();
        self.thuds.clear();
        // SpellVisuals is app-scoped, so a map cut is not a changed-art sweep.
    }
}

#[derive(Default)]
pub(super) struct DeathLoot {
    kernel: Kernel,
    unbound: u64,
    markers: u64,
    driver_stamps: u64,
    commands: u64,
}
impl DeathLoot {
    /// Call at Allocated/Reactivated only after begin_client_actor_entity has
    /// bound its actual incarnation, and at each relevant field notify place.
    pub fn notice(&mut self, world: &WorldView, notice: &ObjectNotice, objects: &ObjectWorld) {
        let Some(Receipt { owner, kind, edge }) = death_loot::read(notice, objects) else {
            return;
        };
        let Some(entity) = world.client_actor_entity_for_owner(owner) else {
            self.unbound += 1;
            return;
        };
        self.kernel
            .edges
            .push((owner.at_entity(entity), kind, edge));
    }
    fn facts(world: Option<&WorldView>, session: &NativeSession) -> BTreeMap<RenderOwner, Facts> {
        let Some(world) = world else {
            return BTreeMap::new();
        };
        let objects = session.objects();
        world
            .client_actor_entities()
            .into_iter()
            .filter_map(|actor| {
                let owner = actor.owner?;
                let fields = if actor.retiring {
                    world.client_actor_retired_store(actor.entity)?
                } else {
                    &objects
                        .object(owner.guid)
                        .filter(|record| record.allocation == owner.allocation)?
                        .fields
                };
                Some((
                    owner.at_entity(actor.entity),
                    Facts {
                        kind: actor.kind,
                        dead: fields.unit_is_dead(),
                        lootable: if actor.kind == EntityKind::Corpse {
                            fields.corpse_lootable()
                        } else {
                            fields.unit_lootable()
                        },
                    },
                ))
            })
            .collect()
    }
    /// Before spell_fx.prepare_bound and before this frame's animation driver.
    /// Observe the app's art even without a world; no first-world fake reload.
    pub fn prepare(
        &mut self,
        world: Option<&WorldView>,
        session: &NativeSession,
        fx: &mut super::spell_fx::SpellFxBindings,
    ) {
        let facts = Self::facts(world, session);
        let actions = self
            .kernel
            .prepare(&facts, Art::read(session.catalogs.spell_visuals.as_ref()));
        for action in actions {
            let command = match action {
                Action::Release { owner, at } => Command::EntityRelease {
                    owner,
                    at: Some(at),
                },
                Action::Reap { owner, at } => Command::LootReap { owner, at },
                Action::Sparkle {
                    owner,
                    art,
                    unit,
                    at,
                } => Command::LootSparkle {
                    owner,
                    effect: art.effect,
                    path: art.path,
                    unit,
                    at,
                },
            };
            fx.queue(command);
            self.commands += 1;
        }
    }
    /// After the actual live+retired driver loop, before physical display flush.
    /// Stamps belong to next prepare, exactly like the source DeathStamps reader.
    pub fn after_drivers(&mut self, world: &mut WorldView, actors: &[ActorEntity]) {
        for actor in actors {
            if let Some(owner) = actor.owner {
                if world
                    .take_client_actor_entity_death_stamp(actor.entity)
                    .is_some()
                {
                    self.kernel.stamps.push(owner.at_entity(actor.entity));
                    self.driver_stamps += 1;
                }
            }
        }
    }
    /// One independent actual model-marker drain, including retained bodies.
    /// Other marker readers keep their own audio/impact/shake/missile lanes.
    pub fn marker(&mut self, owner: RenderOwner, event: &CastAnimationEvent) {
        if event.ident == *b"$DTH" {
            self.kernel.thuds.push(owner);
            self.markers += 1;
        }
    }
    pub fn clear(&mut self) {
        self.kernel.clear();
    }
    pub fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"settled":self.kernel.stamped.len(),"armed":self.kernel.armed.len(),"queued_fields":self.kernel.edges.len(),"next_prepare_stamps":self.kernel.stamps.len(),"next_prepare_thuds":self.kernel.thuds.len(),"driver_stamps":self.driver_stamps,"model_thuds":self.markers,"commands":self.commands,"unbound_entities":self.unbound})
    }
}
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(super) mod installed_world;
#[cfg(test)]
mod tests;
