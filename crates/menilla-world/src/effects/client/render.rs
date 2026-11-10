//! Source model clocks, authored meshes, pools, ribbons and shared room/draw routing.
use super::*;

/// Room queries and their frusta use absolute source-render coordinates, while
/// the scene camera and submitted effect vertices use the rebased world view.
/// Keep this camera construction identical to WorldView::publish_light.
pub(super) fn routing_frame<'a>(
    environment: &'a menilla_assets::source_wmo_portal::PreparedEnvironment,
    verdict: &'a menilla_assets::source_wmo_portal::CameraVerdict,
    camera: &Camera,
    rotation: Quat,
    eye: Vec3,
    origin: Vec3,
) -> Option<kernel::routing::RoutingFrame<'a>> {
    let clip = camera.unjittered_view_projection_for_world(
        &Affine3A::from_rotation_translation(rotation, eye + origin),
    )?;
    Some(kernel::routing::RoutingFrame::from_parts(
        environment,
        verdict,
        clip,
        origin,
    ))
}

#[cfg(test)]
#[path = "routing_tests.rs"]
mod routing_tests;

impl ClientSpellEffects {
    pub(super) fn draw(
        &mut self,
        actors: &BTreeMap<RenderOwner, ActorFrame>,
        now: f64,
        dt: f32,
        routing: Option<&kernel::routing::RoutingFrame<'_>>,
        eye: Vec3,
        target: Vec3,
        light: Option<&super::super::SourceEffectFrame>,
        ground: &dyn Fn(Vec3) -> Option<f32>,
    ) -> Result<Vec<DrawGroup>> {
        let forward = (target - eye).normalize_or(Vec3::NEG_Z);
        let right = forward.cross(Vec3::Y).normalize_or(Vec3::X);
        let up = right.cross(forward).normalize_or(Vec3::Y);
        let mut groups = Vec::new();
        for inst in &mut self.instances {
            let Some(model) = self.models.get(&key(&inst.binding.path)) else {
                continue;
            };
            let actor = inst.owner.and_then(|o| actors.get(&o));
            if inst.owner.is_some() && actor.is_none() {
                continue;
            }
            let mut structural_visible = true;
            if let Some(actor) = actor {
                if !actor.has_body {
                    continue;
                }
                let Some(parent) = actor.parent else { continue };
                inst.alpha = parent.alpha;
                structural_visible =
                    parent.visible || inst.binding.attachment == benilla_formats::WORLD_EFFECT_TAG;
                if !inst.retiring {
                    if inst.binding.attachment == benilla_formats::WORLD_EFFECT_TAG {
                        if !inst.attached
                            || (inst.follow_root
                                && inst
                                    .placement
                                    .w_axis
                                    .truncate()
                                    .distance_squared(actor.world.w_axis.truncate())
                                    > 1e-3)
                        {
                            let (scale, rotation, translation) =
                                actor.world.to_scale_rotation_translation();
                            let (yaw, _, _) = rotation.to_euler(EulerRot::YXZ);
                            inst.placement = Mat4::from_scale_rotation_translation(
                                scale,
                                Quat::from_rotation_y(yaw),
                                translation,
                            );
                        }
                    } else if let Some(frame) = actor.attachments.get(&inst.binding.attachment) {
                        inst.placement = *frame;
                    }
                    inst.body_root = Some(actor.root);
                }
            }
            let (mut policy, material) = if let Some(routing) = routing {
                let (policy, room, material) =
                    routing.policy(inst.placement, model.bounds.as_ref(), inst.room.as_ref(), 1)?;
                inst.room = Some(room);
                (policy, material)
            } else {
                (super::super::EffectPolicy::default(), None)
            };
            // Lifetimes keep running off the source host clock while culled; pools freeze without debt.
            let was_attached = inst.attached;
            if !inst.attached {
                inst.pools = model
                    .emitters
                    .iter()
                    .map(|_| kernel::Pool::default())
                    .collect();
                inst.trails = model
                    .ribbons
                    .iter()
                    .map(|_| kernel::Trail::default())
                    .collect();
                let at = inst.placement.w_axis.truncate();
                let seed = (at.x.to_bits()
                    ^ at.y.to_bits().rotate_left(11)
                    ^ at.z.to_bits().rotate_left(22))
                .wrapping_mul(0x9e3779b9)
                    | 1;
                inst.rng = vec![seed; model.emitters.len()];
                inst.attached = true;
                inst.queued = now;
            }
            if !inst.persistent
                && inst.stage != Stage::Missile
                && now - inst.queued >= f64::from(model.lifetime_span())
            {
                inst.retire();
            }
            if let Some(age) = &mut inst.decay {
                *age += dt;
                if model.clip(159).is_none_or(|c| *age >= c.duration) {
                    inst.retire();
                }
            }
            // Model sequence/global/tint clocks follow the real owner age even
            // when the scene or room parks its pools. Never accumulate a pool debt.
            inst.age = (now - inst.queued).max(0.) as f32;
            policy.alpha *= inst.alpha;
            // Source particles::sim exempts draining/orphan pools from the
            // owner's draw-set gate: a frozen drained pool could never empty.
            let visible =
                inst.retiring || (structural_visible && policy.visible && policy.alpha > 0.);
            let exposed = visible && !inst.retiring;
            let clock = kernel::InstanceSource {
                object_clock: None,
                age: inst.age,
                duration: model.birth_span(),
                decay_age: inst.decay,
                stage: inst.stage,
                hold_birth: false,
            };
            if !visible {
                if was_attached {
                    inst.events.sample(
                        model,
                        &clock,
                        false,
                        inst.serial,
                        inst.placement,
                        &inst.palette,
                    );
                }
                continue;
            }
            let (clip, time) = model.clock(&clock);
            let seq = clip.map(|c| c.seq_index);
            if !inst.retiring || inst.palette.is_empty() {
                inst.palette = pose::palette(
                    &model.skeleton,
                    &model.globals,
                    clip,
                    time,
                    inst.age,
                    inst.placement,
                    eye,
                    target,
                );
            }
            if was_attached {
                self.consequences.extend(inst.events.sample(
                    model,
                    &clock,
                    exposed,
                    inst.serial,
                    inst.placement,
                    &inst.palette,
                ));
            }
            let mut frame = FxFrame::default();
            if !inst.retiring {
                for mesh in &model.meshes {
                    if let Some(mut batch) =
                        kernel::mesh_batch(mesh, &inst.palette, inst.placement, seq, time, inst.age)
                    {
                        lighting::model_mesh_light(
                            &mut batch,
                            mesh,
                            &inst.palette,
                            inst.placement,
                            seq,
                            time,
                            inst.age,
                            light,
                            material.as_ref(),
                        );
                        frame.batches.push(batch);
                    }
                }
            }
            let mut budget = usize::MAX;
            for ((e, pool), rng) in model
                .emitters
                .iter()
                .zip(&mut inst.pools)
                .zip(&mut inst.rng)
            {
                kernel::recursive::prepare(pool, e, *rng);
                let transform = inst.placement
                    * pose::basis()
                    * inst
                        .palette
                        .get(e.source.bone as usize)
                        .copied()
                        .unwrap_or(Mat4::IDENTITY);
                if dt > 0. {
                    self.births += kernel::simulate_pool(
                        &e.source,
                        pool,
                        transform,
                        seq,
                        time,
                        inst.age,
                        dt,
                        !inst.retiring,
                        rng,
                        &mut budget,
                        ground,
                        1.,
                        Mat4::IDENTITY,
                    )
                    .0 as u64;
                    self.births += kernel::recursive::simulate(
                        e,
                        pool,
                        transform,
                        inst.age,
                        dt,
                        !inst.retiring,
                        &mut budget,
                        1.,
                    )
                    .0 as u64;
                }
                if let Some(geometry) = &e.geometry {
                    kernel::geometry::append(
                        geometry, &e.source, pool, transform, eye, light, &mut frame,
                    );
                } else {
                    let mut batch = kernel::particle_batch(e, pool, transform, right, up, eye);
                    lighting::quad_light(&mut batch, e.source.lit, policy.committed_light);
                    lighting::particle_fog(&mut batch, e.source.flags, e.source.blend);
                    if !batch.vertices.is_empty() {
                        frame.batches.push(batch);
                    }
                }
                kernel::recursive::append(
                    e,
                    pool,
                    transform,
                    right,
                    up,
                    eye,
                    1.,
                    Mat4::IDENTITY,
                    light.is_some(),
                    policy.committed_light,
                    &mut frame,
                );
            }
            for (ribbon, trail) in model.ribbons.iter().zip(&mut inst.trails) {
                let transform = inst.placement
                    * pose::basis()
                    * inst
                        .palette
                        .get(ribbon.source.bone as usize)
                        .copied()
                        .unwrap_or(Mat4::IDENTITY);
                if dt > 0. {
                    kernel::simulate_trail(
                        &ribbon.source,
                        trail,
                        transform,
                        clip.map_or(0, |c| c.anim_id),
                        time,
                        dt,
                        !inst.retiring,
                    );
                }
                let mut batch = kernel::ribbon_batch(ribbon, trail);
                lighting::particle_fog(&mut batch, 0, ribbon.source.blend);
                if !batch.vertices.is_empty() {
                    frame.batches.push(batch);
                }
            }
            for b in &mut frame.batches {
                for v in &mut b.vertices {
                    v.color[3] *= policy.alpha;
                }
            }
            if !frame.batches.is_empty() {
                groups.push(DrawGroup {
                    depth: -(inst.placement.w_axis.truncate() - eye).dot(forward)
                        + benilla_formats::owner_last_rung(
                            model.owner_reach * inst.placement.x_axis.truncate().length(),
                        ),
                    serial: inst.serial,
                    far: policy.far_side_of_water,
                    frame,
                });
            }
        }
        self.instances.retain(|i| {
            !(i.retiring && i.empty()) && (i.persistent || i.attached || now - i.queued < 10.)
        });
        Ok(groups)
    }
}
impl crate::WorldView {
    /// One same-frame sample after Engine::update, sharing world camera, room and effect passes.
    pub fn update_client_spell_effects(
        &mut self,
        engine: &mut Engine,
        runtime: &mut ClientSpellEffects,
        chain: Arc<Chain>,
        units: &[Unit],
        now: f64,
        dt: f32,
    ) -> Result<()> {
        use menilla_assets::source_attachments::Endpoint;
        // Absolute fallback positions also belong to the captured actual Entity,
        // including a retained body whose canonical UnitToken has been removed.
        let sampled_units: Vec<_> = units
            .iter()
            .filter_map(|unit| {
                let entity = unit.owner.entity?;
                let transform = self.client_actor_entity_world(engine, entity)?;
                let mut unit = unit.clone();
                unit.position_wow =
                    menilla_assets::myth_to_wow(Vec3::from(transform.translation) + self.origin);
                Some(unit)
            })
            .collect();
        let units = sampled_units.as_slice();
        runtime.origin = self.origin;
        let mut tags = runtime.requested_tags();
        for u in units {
            for d in &u.auras {
                tags.extend(d.bindings.iter().map(|e| e.attachment));
            }
        }
        let mut actors = BTreeMap::new();
        let wanted = runtime.requested_owners(units);
        // Only these actual bodies consume room policy through attachment
        // queries. Retiring entities use the same current body-root lookup.
        let policies: BTreeMap<_, _> = units
            .iter()
            .filter(|unit| wanted.contains(&unit.owner))
            .filter_map(|unit| {
                let root = self.client_spell_entity_root(unit.owner.entity?)?;
                Some((root, self.rooms.effect_policy(root)?))
            })
            .collect();
        for unit in units.iter().filter(|u| wanted.contains(&u.owner)) {
            let Some(entity) = unit.owner.entity else {
                continue;
            };
            let Some(base) = self.client_spell_entity_frame(
                engine,
                entity,
                &mut runtime.endpoints,
                Endpoint::Base,
                &policies,
            )?
            else {
                let Some(world) = self
                    .client_actor_entity_world(engine, entity)
                    .map(Mat4::from)
                else {
                    continue;
                };
                let point = world.w_axis.truncate();
                // 631 AttachPosQuery requires only GlobalTransform. This base
                // can steer a missile/chain while an actual M2 is pending; it
                // is never advertised as a model attachment for effect draws.
                actors.insert(
                    unit.owner,
                    ActorFrame {
                        has_body: false,
                        root: entity,
                        world,
                        parent: None,
                        attachments: Default::default(),
                        launch: point,
                        chain_caster: point,
                        chain_targets: tags.iter().map(|&tag| (tag, point)).collect(),
                        release: crate::runtime::actor_pose::MissileReleaseFrame {
                            owner: Some(entity),
                            ..Default::default()
                        },
                        defense_spans: [None; 2],
                    },
                );
                continue;
            };
            let mut attachments = BTreeMap::new();
            for tag in &tags {
                if *tag == benilla_formats::WORLD_EFFECT_TAG {
                    continue;
                }
                if let Some(a) = self.client_spell_entity_frame(
                    engine,
                    entity,
                    &mut runtime.endpoints,
                    Endpoint::Spell(*tag),
                    &policies,
                )? {
                    attachments.insert(*tag, a.attachment);
                }
            }
            let launch = self
                .client_spell_entity_frame(
                    engine,
                    entity,
                    &mut runtime.endpoints,
                    Endpoint::MissileLaunch,
                    &policies,
                )?
                .map_or(base.world.w_axis.truncate(), |f| {
                    f.attachment.w_axis.truncate()
                });
            let chain_caster = self
                .client_spell_entity_frame(
                    engine,
                    entity,
                    &mut runtime.endpoints,
                    Endpoint::ChainCaster,
                    &policies,
                )?
                .map_or(base.world.w_axis.truncate(), |f| {
                    f.attachment.w_axis.truncate()
                });
            let mut chain_targets = BTreeMap::new();
            for &tag in &tags {
                if let Some(f) = self.client_spell_entity_frame(
                    engine,
                    entity,
                    &mut runtime.endpoints,
                    Endpoint::ChainTarget(Some(tag)),
                    &policies,
                )? {
                    chain_targets.insert(tag, f.attachment.w_axis.truncate());
                }
            }
            let mut release = self
                .take_client_spell_entity_release(engine, entity)
                .unwrap_or(base.release);
            release.fallback = Some(launch);
            actors.insert(
                unit.owner,
                ActorFrame {
                    has_body: true,
                    root: base.root,
                    world: base.world,
                    parent: base.parent,
                    attachments,
                    launch,
                    chain_caster,
                    chain_targets,
                    release,
                    defense_spans: base.defense_spans,
                },
            );
        }
        let scene = engine
            .scene_manager
            .get_scene(self.scene_handle)
            .expect("spell world scene");
        let (transform, camera) = scene.main_camera_bundle().expect("spell world camera");
        let eye = transform.position;
        let target = eye + transform.rotation * Vec3::NEG_Z;
        let routing = self
            .rooms
            .prepared()
            .zip(self.rooms.verdict())
            .map(|(env, verdict)| {
                routing_frame(env, verdict, camera, transform.rotation, eye, self.origin)
                    .expect("absolute spell world projection")
            });
        let ground = self.rooms.ground_callback();
        let origin = self.origin;
        let light = self.effects.light.clone();
        let trail_needed = units
            .iter()
            .filter(|u| runtime.needs_trail_points(u.owner))
            .map(|u| u.owner)
            .collect();
        // Trail latches still receive every unit's animation serial, including
        // idle units; their ambient lookup only consumes that unit's real root.
        let lights: BTreeMap<_, _> = units
            .iter()
            .filter_map(|unit| {
                let root = self.client_spell_entity_root(unit.owner.entity?)?;
                Some((root, self.rooms.entity_light(root)?))
            })
            .collect();
        // Pinned draw_weapon_trails uses white only before the first source
        // scene-light publication; it never substitutes body alpha or diffuse.
        let ambient = light
            .as_ref()
            .map_or([1.; 3], |l| l.header.ambient().to_array());
        runtime.trail_frames = self.client_spell_trail_frames(
            engine,
            units,
            &trail_needed,
            &mut runtime.equipment,
            &lights,
            ambient,
        );
        runtime.frame(
            chain,
            &mut self.effects,
            units,
            &actors,
            now,
            dt,
            routing.as_ref(),
            eye,
            target,
            light.as_ref(),
            &|point| ground(point + origin).map(|y| y - origin.y),
        )
    }
}

impl crate::WorldView {
    /// Final camera presentation only. The follow/collision base remains intact
    /// and re-seats the unshaken pose on the next frame.
    pub fn apply_client_spell_shake(&mut self, engine: &mut Engine, offset: Vec3) -> Result<()> {
        let desired = self.camera.position + offset;
        let scene = engine
            .scene_manager
            .get_scene_mut(self.scene_handle)
            .expect("spell camera scene");
        if scene
            .world_transform(self.camera.node)
            .is_some_and(|t| Vec3::from(t.translation) == desired)
        {
            return Ok(());
        }
        scene.edit_node(self.camera.node).set_position_vec(desired);
        scene.flush_dirty_world_matrices();
        let (transform, camera) = scene.main_camera_bundle().expect("spell camera");
        let vp = camera
            .unjittered_view_projection_for_world(&Affine3A::from_rotation_translation(
                transform.rotation,
                transform.position,
            ))
            .expect("spell camera projection");
        self.effects.view_projection = vp;
        self.effects.publish_or_defer();
        Ok(())
    }
}

impl crate::WorldView {
    pub fn model_sound_owner_alive(&self, root: NodeHandle) -> bool {
        self.effects.has_owner(root)
    }
}

impl crate::WorldView {
    pub fn begin_client_spell_frame(&mut self) {
        self.effects.begin_deferred_frame();
    }
    pub fn finish_client_spell_frame(&mut self) {
        self.effects.finish_deferred_frame();
    }
}
