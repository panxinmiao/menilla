//! Pinned631 cast-target launcher and arrival routing; the shared flight owns movement.
use super::*;
#[derive(Clone)]
pub(super) enum Aim {
    Unit {
        owner: RenderOwner,
        miss: Option<u8>,
        reflect: u8,
        outcome: u32,
    },
    Ground {
        at: Vec3,
        hits: Vec<RenderOwner>,
        misses: Vec<(RenderOwner, u8)>,
    },
}
#[derive(Clone)]
pub(super) struct Volley {
    go: Go,
    queued: f64,
    shots: Vec<Aim>,
    path: Option<String>,
}
impl Volley {
    pub(super) fn unit_targets(&self) -> impl Iterator<Item = RenderOwner> + '_ {
        self.shots.iter().filter_map(|aim| match aim {
            Aim::Unit { owner, .. } => Some(*owner),
            Aim::Ground { .. } => None,
        })
    }

    pub(super) fn missile_attach(&self) -> Option<u16> {
        self.go.definition.missile_attach
    }
}
#[derive(Clone)]
pub(super) struct Impact {
    caster: RenderOwner,
    definition: Arc<SpellVisualDefinition>,
    aim: Aim,
    fitted_speed: f32,
    queued: f64,
}
/// The source move_missiles writer runs after route_cast_visuals' reader.
/// These are immutable presentation messages, not another hit/object owner.
#[derive(Clone)]
pub(super) enum Arrival {
    Unit {
        owner: RenderOwner,
        definition: Arc<SpellVisualDefinition>,
        wound: bool,
    },
    Ground {
        owner: RenderOwner,
        definition: Arc<SpellVisualDefinition>,
        position: Vec3,
    },
}
impl Arrival {
    pub(super) fn owner(&self) -> RenderOwner {
        match self {
            Self::Unit { owner, .. } | Self::Ground { owner, .. } => *owner,
        }
    }
    pub(super) fn definition(&self) -> &SpellVisualDefinition {
        match self {
            Self::Unit { definition, .. } | Self::Ground { definition, .. } => definition,
        }
    }
}
impl ClientSpellEffects {
    pub(super) fn prepare_arrivals(&mut self, units: &[Unit], now: f64) {
        if self.arrivals.is_empty() {
            return;
        }
        let live: BTreeSet<_> = units.iter().map(|u| u.owner).collect();
        let arrivals = std::mem::take(&mut self.arrivals);
        for arrival in arrivals {
            let owner = arrival.owner();
            if !live.contains(&owner)
                || self.pending.iter().any(|c| match c {
                    Command::Release(o) => *o == owner,
                    Command::ReleaseGuid {
                        guid, allocation, ..
                    } => *guid == owner.guid && allocation.is_none_or(|a| a == owner.allocation),
                    _ => false,
                })
            {
                continue;
            }
            match &arrival {
                Arrival::Unit {
                    definition: d,
                    wound,
                    ..
                } => {
                    if *wound {
                        self.consequences.push(Consequence::PriorAnimation {
                            owner,
                            intent: menilla_assets::spell_visual::AnimationIntent::Wound,
                        });
                    }
                    for stage in [Stage::Impact, Stage::State] {
                        if let Some(kit) = d.kit(stage) {
                            if let Some(intent) = kit.animation_intent() {
                                self.consequences
                                    .push(Consequence::PriorAnimation { owner, intent });
                            }
                            if let Some(kit) = kit.sound {
                                self.consequences.push(Consequence::ArrivalSound {
                                    owner,
                                    spell: d.spell_id,
                                    kit,
                                });
                            }
                            if let Some(group) = kit.shake {
                                self.consequences.push(Consequence::Shake {
                                    owner: Some(owner),
                                    position: None,
                                    group,
                                });
                            }
                            if let Some(proc) = kit.chain_proc() {
                                self.chains.plays.push((owner, d.spell_id, proc, now));
                            }
                            if let Some(trail) = kit.trail_proc() {
                                self.trails.arm(owner, trail);
                            }
                            for proc in kit.char_procs().filter(|p| {
                                p.as_chain().is_none()
                                    && p.as_weapon_trail().is_none()
                                    && !matches!(p.ty, 1 | 11 | 14)
                            }) {
                                self.consequences.push(Consequence::UnboundCharProc {
                                    owner,
                                    spell: d.spell_id,
                                    kind: proc.ty,
                                });
                            }
                        }
                    }
                }
                Arrival::Ground {
                    definition,
                    position,
                    ..
                } => {
                    if let Some(kit) = definition.kit(Stage::Area) {
                        if let Some(group) = kit.shake {
                            self.consequences.push(Consequence::Shake {
                                owner: None,
                                position: Some(*position),
                                group,
                            });
                        }
                        if let Some(kit) = kit.sound {
                            self.consequences.push(Consequence::ArrivalSoundAt {
                                position: *position,
                                kit,
                            });
                        }
                    }
                }
            }
            self.arrival_tail.push(arrival);
        }
    }
    /// Only the model leg is at the packet/cut tail. Every other arrival leg
    /// was routed once before the actor's one driver pass in prepare_at.
    pub(super) fn resolve_arrivals(&mut self, now: f64, effects: &super::super::EffectsRuntime) {
        for arrival in std::mem::take(&mut self.arrival_tail) {
            if let Arrival::Unit {
                owner, definition, ..
            } = arrival
            {
                if let Some(kit) = definition.kit(Stage::Impact) {
                    let mut kit = kit.clone();
                    kit.sound = None;
                    kit.shake = None;
                    kit.animation_id = None;
                    kit.char_proc_slots = [None; 4];
                    self.play(
                        owner,
                        definition.spell_id,
                        kit,
                        false,
                        Class::Hold,
                        false,
                        now,
                        effects,
                        None,
                    );
                }
            }
        }
    }
    pub(super) fn go(
        &mut self,
        go: Go,
        actors: &BTreeMap<RenderOwner, ActorFrame>,
        units: &[Unit],
        now: f64,
        effects: &super::super::EffectsRuntime,
        animation_prepared: bool,
    ) {
        let d = &go.definition;
        if go.caster.is_some() && d.missile_gate == 0 && d.area_effect_id != 0 {
            if let (Some(dest), Some(binding)) =
                (go.dest, d.bindings.iter().find(|e| e.stage == Stage::Area))
            {
                let at = menilla_assets::wow_to_myth(dest) - self.origin;
                self.spawn(
                    None,
                    d.spell_id,
                    binding.clone(),
                    false,
                    Class::Hold,
                    false,
                    now,
                    effects,
                    Some(Mat4::from_translation(at)),
                );
            }
        }
        if d.speed <= 0. {
            for target in &go.hits {
                if units.iter().any(|u| u.owner == *target) {
                    self.impact(
                        *target,
                        d.clone(),
                        go.harmful,
                        now,
                        effects,
                        animation_prepared,
                        false,
                        go.at,
                    );
                }
            }
            return;
        }
        let Some(caster) = go.caster.filter(|c| actors.contains_key(c)) else {
            return;
        };
        if !d.has_visual || (d.missile_gate == 0 && !go.ammo_present) {
            return;
        }
        let path = if d.missile_effect_id >= 1 {
            Some(
                d.missile_path
                    .clone()
                    .unwrap_or_else(|| "Spells\\ErrorCube.mdx".into()),
            )
        } else {
            go.ammo_path.clone()
        };
        if let Some(path) = &path {
            self.request(path);
        }
        let points = go.target_mask & 0x60 != 0;
        let at = if go.target_mask & 0x40 != 0 {
            go.dest
        } else {
            go.source
        };
        let per_unit = go.target_mask & 0x802 != 0 && (!points || d.flags & 1 != 0);
        let dead = |owner: RenderOwner| {
            units
                .iter()
                .find(|u| u.owner == owner)
                .is_none_or(|u| u.dead)
        };
        let mut shots = Vec::new();
        if per_unit && !go.hits.is_empty() {
            shots.extend(
                go.hits
                    .iter()
                    .filter(|&&o| !dead(o))
                    .map(|&owner| Aim::Unit {
                        owner,
                        miss: None,
                        reflect: 0,
                        outcome: 0,
                    }),
            );
        } else if let (true, Some(at)) = (points, at) {
            shots.push(Aim::Ground {
                at: menilla_assets::wow_to_myth(at) - self.origin,
                hits: go.hits.clone(),
                misses: vec![],
            });
        }
        if !go.misses.is_empty() {
            if per_unit {
                shots.extend(go.misses.iter().filter(|&&(o, _, _)| !dead(o)).map(
                    |&(owner, code, reflect)| Aim::Unit {
                        owner,
                        miss: Some(classify(code).0),
                        reflect,
                        outcome: classify(code).1,
                    },
                ));
            } else if let (true, Some(at)) = (points, at) {
                shots.push(Aim::Ground {
                    at: menilla_assets::wow_to_myth(at) - self.origin,
                    hits: vec![],
                    misses: go.misses.iter().map(|&(o, c, _)| (o, c)).collect(),
                });
            }
        }
        let awaits = d
            .kit(Stage::Cast)
            .is_some_and(|k| k.positive_anim().is_some());
        let volley = Volley {
            go,
            queued: now,
            shots,
            path,
        };
        if awaits {
            let q = self.release.entry(caster).or_default();
            q.frame = actors[&caster].release.clone();
            q.frame.has_animation = true;
            q.prepare(None, true);
            q.push(volley, actors[&caster].launch, now as f32);
        } else {
            self.launch(volley, actors[&caster].launch, actors, now, effects);
        }
    }
    fn impact(
        &mut self,
        target: RenderOwner,
        d: Arc<SpellVisualDefinition>,
        wound: bool,
        now: f64,
        effects: &super::super::EffectsRuntime,
        animation_prepared: bool,
        flinch_first: bool,
        at: Option<u64>,
    ) {
        if wound && !animation_prepared && flinch_first {
            self.consequences.push(Consequence::Wound(target));
        }
        if let Some(kit) = d.kit(Stage::Impact) {
            let mut kit = kit.clone();
            if animation_prepared {
                kit.animation_id = None;
                kit.char_proc_slots = kit.char_proc_slots.map(|p| p.filter(|p| p.ty != 8));
            }
            self.play(
                target,
                d.spell_id,
                kit,
                false,
                Class::Hold,
                false,
                now,
                effects,
                at,
            );
        }
        if let Some(kit) = d.kit(Stage::State) {
            let mut kit = kit.clone();
            kit.effects.clear();
            if animation_prepared {
                kit.animation_id = None;
                kit.char_proc_slots = kit.char_proc_slots.map(|p| p.filter(|p| p.ty != 8));
            }
            self.play(
                target,
                d.spell_id,
                kit,
                false,
                Class::Aura,
                false,
                now,
                effects,
                at,
            );
        }
        if wound && !animation_prepared && !flinch_first {
            self.consequences.push(Consequence::Wound(target));
        }
    }
    fn launch(
        &mut self,
        volley: Volley,
        from: Vec3,
        actors: &BTreeMap<RenderOwner, ActorFrame>,
        now: f64,
        effects: &super::super::EffectsRuntime,
    ) {
        let Some(caster) = volley.go.caster else {
            return;
        };
        for aim in volley.shots {
            let to = match &aim {
                Aim::Unit { owner, .. } => {
                    endpoint(actors, *owner, volley.go.definition.missile_attach)
                }
                Aim::Ground { at, .. } => Some(*at),
            };
            let Some(to) = to else { continue };
            let remaining = from.distance(to) / volley.go.definition.speed.max(f32::EPSILON)
                - (now - volley.queued) as f32;
            let duration = super::super::release::catchup_duration(from.distance(to), remaining);
            let id = self.flight_serial.wrapping_add(1);
            self.flight_serial = id;
            self.arm_reaction(id, &aim, remaining, actors);
            let payload = Impact {
                caster,
                definition: volley.go.definition.clone(),
                aim: aim.clone(),
                fitted_speed: from.distance(to) / duration.max(f32::EPSILON),
                queued: volley.queued,
            };
            let source = super::super::missile::Flight {
                launch: from,
                origin: [from.x, from.z],
                initial_remaining: duration,
                target_actor: match aim {
                    Aim::Unit { owner, .. } => Some(owner.allocation),
                    _ => None,
                },
                target_tag: volley.go.definition.missile_attach,
                last_target: to,
            };
            self.flight_inputs.insert(
                id,
                (
                    caster,
                    match aim {
                        Aim::Unit { owner, .. } => Some(owner),
                        _ => None,
                    },
                ),
            );
            if let Some(kit) = volley.go.definition.sounds.missile {
                self.consequences.push(Consequence::MissileSound {
                    id,
                    kit,
                    position: from,
                });
            }
            self.flights.start_visual(
                id,
                source,
                [to.x, to.z],
                duration,
                false,
                None,
                Some(payload),
                None,
            );
            if let Some(path) = &volley.path {
                let binding = EffectBinding {
                    stage: Stage::Missile,
                    attachment: benilla_formats::WORLD_EFFECT_TAG,
                    effect_id: volley.go.definition.missile_effect_id,
                    path: path.clone(),
                };
                let serial = self.spawn(
                    None,
                    volley.go.definition.spell_id,
                    binding,
                    true,
                    Class::Hold,
                    false,
                    now,
                    effects,
                    Some(source.place(source.origin, [to.x, to.z], duration, to)),
                );
                self.flight_models.insert(id, serial);
            }
        }
    }
    fn arm_reaction(
        &mut self,
        id: u64,
        aim: &Aim,
        remaining: f32,
        actors: &BTreeMap<RenderOwner, ActorFrame>,
    ) {
        if let Aim::Unit { owner, outcome, .. } = aim {
            if outcome & (0x10 | 0x40) != 0 {
                let (slot, state) = if outcome & 0x10 != 0 { (1, 5) } else { (0, 2) };
                let span = actors
                    .get(owner)
                    .and_then(|a| a.defense_spans[slot])
                    .unwrap_or(0.);
                let lead = remaining - span * 0.5;
                if lead > 0. {
                    self.reactions.insert(id, (*owner, lead, state));
                } else {
                    self.consequences.push(Consequence::Defense {
                        owner: *owner,
                        victim_state: state,
                    });
                }
            }
        }
    }
    pub(super) fn advance_flights(
        &mut self,
        actors: &BTreeMap<RenderOwner, ActorFrame>,
        units: &[Unit],
        now: f64,
        dt: f32,
        effects: &super::super::EffectsRuntime,
    ) {
        let mut launches = vec![];
        self.reactions.retain(|_, (owner, left, state)| {
            *left -= dt;
            if *left <= 0. {
                if actors.contains_key(owner) {
                    self.consequences.push(Consequence::Defense {
                        owner: *owner,
                        victim_state: *state,
                    });
                }
                false
            } else {
                true
            }
        });
        for (owner, q) in &mut self.release {
            if let Some(a) = actors.get(owner) {
                q.frame = a.release.clone();
                q.frame.has_animation = true;
                launches.extend(q.release(now as f32, dt > 0.));
            }
        }
        for (v, from) in launches {
            self.launch(v, from, actors, now, effects);
        }
        for (id, (_, target)) in &mut self.flight_inputs {
            if target.is_some_and(|owner| !units.iter().any(|u| u.owner == owner)) {
                if let Some((at, payload)) = self.flights.detach_target(id) {
                    payload.aim = Aim::Ground {
                        at,
                        hits: vec![],
                        misses: vec![],
                    };
                }
                *target = None;
            }
        }
        let base_position = |owner: RenderOwner| {
            units
                .iter()
                .find(|u| u.owner == owner)
                .map(|u| menilla_assets::wow_to_myth(u.position_wow) - self.origin)
        };
        let inputs = &self.flight_inputs;
        let arrivals = self.flights.advance_bound(
            dt,
            &|_| None,
            &|id, _| {
                let owner = inputs.get(&id)?.1?;
                actors
                    .get(&owner)
                    .map(|a| [a.world.w_axis.x, a.world.w_axis.z])
                    .or_else(|| base_position(owner).map(|p| [p.x, p.z]))
            },
            &|id, _, tag| {
                let owner = inputs.get(&id)?.1?;
                endpoint(actors, owner, tag).or_else(|| base_position(owner))
            },
        );
        for id in self.flight_inputs.keys() {
            if let Some(flight) = self.flights.get(id) {
                self.consequences.push(Consequence::MissileMove {
                    id: *id,
                    position: flight.transform.w_axis.truncate(),
                });
            }
        }
        for (id, serial) in &self.flight_models {
            if let Some(flight) = self.flights.get(id) {
                if let Some(inst) = self.instances.iter_mut().find(|i| i.serial == *serial) {
                    inst.placement = flight.transform;
                }
            }
        }
        for arrival in arrivals {
            let impact = arrival.payload;
            self.consequences
                .push(Consequence::MissileStop { id: arrival.id });
            self.flights.remove(&arrival.id);
            let serial = self.flight_models.remove(&arrival.id);
            let mut reflected = false;
            match impact.aim.clone() {
                Aim::Unit {
                    owner, miss: None, ..
                } => {
                    self.arrivals.push(Arrival::Unit {
                        owner,
                        definition: impact.definition.clone(),
                        wound: true,
                    });
                }
                Aim::Unit {
                    owner,
                    miss: Some(code),
                    reflect,
                    outcome,
                } => {
                    if outcome & (0x8 | 0x10 | 0x40) == 0 {
                        self.consequences.push(Consequence::Defense {
                            owner,
                            victim_state: 2,
                        });
                    }
                    self.consequences.push(Consequence::Miss {
                        caster: impact.caster,
                        target: owner,
                        spell: impact.definition.spell_id,
                        code,
                    });
                    if code == 11 && units.iter().any(|u| u.owner == impact.caster) {
                        let destination = impact.caster;
                        let aim = Aim::Unit {
                            owner: destination,
                            miss: (reflect != 0).then_some(classify(reflect).0),
                            reflect: 0,
                            outcome: classify(reflect).1,
                        };
                        if let Some(to) =
                            endpoint(actors, destination, impact.definition.missile_attach).or_else(
                                || {
                                    units.iter().find(|u| u.owner == destination).map(|u| {
                                        menilla_assets::wow_to_myth(u.position_wow) - self.origin
                                    })
                                },
                            )
                        {
                            let from = arrival.position;
                            let remaining = from.distance(to)
                                / impact.fitted_speed.max(f32::EPSILON)
                                - (now - impact.queued) as f32;
                            let duration = super::super::release::catchup_duration(
                                from.distance(to),
                                remaining,
                            );
                            let source = super::super::missile::Flight {
                                launch: from,
                                origin: [from.x, from.z],
                                initial_remaining: duration,
                                target_actor: Some(destination.allocation),
                                target_tag: impact.definition.missile_attach,
                                last_target: to,
                            };
                            self.arm_reaction(arrival.id, &aim, remaining, actors);
                            let mut payload = impact.clone();
                            payload.aim = aim;
                            payload.fitted_speed = from.distance(to) / duration.max(f32::EPSILON);
                            self.flights.start_visual(
                                arrival.id,
                                source,
                                [to.x, to.z],
                                duration,
                                false,
                                None,
                                Some(payload),
                                None,
                            );
                            self.flight_inputs
                                .insert(arrival.id, (impact.caster, Some(destination)));
                            if let Some(serial) = serial {
                                self.flight_models.insert(arrival.id, serial);
                                if let Some(inst) =
                                    self.instances.iter_mut().find(|i| i.serial == serial)
                                {
                                    inst.placement =
                                        source.place(source.origin, [to.x, to.z], duration, to);
                                }
                            }
                            if let Some(kit) = impact.definition.sounds.missile {
                                self.consequences.push(Consequence::MissileSound {
                                    id: arrival.id,
                                    kit,
                                    position: from,
                                });
                            }
                            reflected = true;
                        }
                    }
                }
                Aim::Ground { hits, misses, .. } => {
                    self.arrivals.push(Arrival::Ground {
                        owner: impact.caster,
                        definition: impact.definition.clone(),
                        position: arrival.position,
                    });
                    for owner in hits {
                        if units.iter().any(|u| u.owner == owner) {
                            self.arrivals.push(Arrival::Unit {
                                owner,
                                definition: impact.definition.clone(),
                                wound: false,
                            });
                        }
                    }
                    for (owner, code) in misses {
                        if code != 0 && units.iter().any(|u| u.owner == owner) {
                            self.consequences.push(Consequence::Miss {
                                caster: impact.caster,
                                target: owner,
                                spell: impact.definition.spell_id,
                                code,
                            });
                        }
                    }
                }
            }
            if !reflected {
                if let Some(serial) = serial {
                    if let Some(inst) = self.instances.iter_mut().find(|i| i.serial == serial) {
                        inst.retire();
                    }
                }
            }
        }
        self.flight_models
            .retain(|id, _| self.flights.get(id).is_some());
        self.flight_inputs
            .retain(|id, _| self.flights.get(id).is_some());
    }
}
fn endpoint(
    actors: &BTreeMap<RenderOwner, ActorFrame>,
    owner: RenderOwner,
    tag: Option<u16>,
) -> Option<Vec3> {
    let a = actors.get(&owner)?;
    Some(
        tag.and_then(|tag| a.attachments.get(&tag))
            .map_or(a.world.w_axis.truncate(), |m| m.w_axis.truncate()),
    )
}

fn classify(code: u8) -> (u8, u32) {
    match code {
        1 | 3 | 6 => (code, 0x8),
        2 | 7 | 8 => (code, 0x20),
        4 => (9, 0x40),
        5 => (code, 0x10),
        11 => (code, 0x80),
        _ => (code, 0),
    }
}
