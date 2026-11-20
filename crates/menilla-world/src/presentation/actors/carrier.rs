//! Transport WMO phase animations. See pinned transport.rs and doodad_anim/mod.rs.
use anyhow::{Context, Result};
use benilla_formats::{Chain, WmoDoodad};
use menilla_assets::{
    material_animation::ModelAnimationKind, source_creature_animation::AnimRng, DecodedModel,
    PublishedModel,
};
use myth::{
    animation::{ActionHandle, AnimationAction, AnimationMixer, LoopMode},
    prelude::*,
};
use std::{collections::BTreeMap, sync::Arc};

use crate::{ModelEntry, WorldView};

const STAND: u16 = 0;
const ACCELERATE: u16 = 0xa2;
const CRUISE: u16 = 0xa3;
const DECELERATE: u16 = 0xa4;

pub(super) struct PreparedProp {
    placement: WmoDoodad,
    model: Arc<DecodedModel>,
}

/// Only the phase-animated children of a ship's default WMO set use this lane.
/// Decode each candidate source once on the actor preparation worker.
pub(super) fn prepare_props(
    chain: &Chain,
    wmo: &menilla_assets::scene::PreparedWmo,
) -> Vec<PreparedProp> {
    let Some(set) = wmo.root.doodad_sets().first() else {
        return vec![];
    };
    let mut prepared = BTreeMap::<String, Option<Arc<DecodedModel>>>::new();
    wmo.root
        .doodads()
        .iter()
        .skip(set.start as usize)
        .take(set.count as usize)
        .filter_map(|doodad| {
            let path = benilla_formats::m2_file_name(&doodad.model)?;
            let model = prepared
                .entry(path.to_ascii_lowercase())
                .or_insert_with(|| {
                    let bytes = chain.read(&path).ok()?;
                    let has_phase = benilla_formats::parse_m2_animations(&bytes)
                        .iter()
                        .any(|clip| matches!(clip.anim_id, ACCELERATE | CRUISE | DECELERATE));
                    has_phase
                        .then(|| {
                            menilla_assets::decode_model(chain, &path, &[], false)
                                .ok()
                                .map(Arc::new)
                        })
                        .flatten()
                })
                .as_ref()?
                .clone();
            Some(PreparedProp {
                placement: doodad.clone(),
                model,
            })
        })
        .collect()
}

#[derive(Default)]
pub(super) struct Carrier {
    phase: Option<u16>,
    played: Option<u16>,
    hosts: Vec<Host>,
}

#[derive(Clone, Copy)]
struct Clip {
    id: u16,
    base: ActionHandle,
    twin: ActionHandle,
    duration: f32,
    blend: f32,
    frequency: u16,
    replay: (u32, u32),
}

#[derive(Clone, Copy)]
struct Arm {
    clip: Clip,
    action: ActionHandle,
    until: f32,
}

#[derive(Clone, Copy)]
struct Fade {
    action: ActionHandle,
    until: f32,
    span: f32,
}

impl Fade {
    fn weight(self, now: f32) -> f32 {
        let t = ((self.until - now) / self.span).clamp(0., 1.);
        (3. - 2. * t) * t * t
    }
}

struct Host {
    node: NodeHandle,
    clips: Vec<Clip>,
    active: Option<Arm>,
    fade: Option<Fade>,
    // Mesh/runtime ownership follows the actual child. Residency can evict the
    // source lookup while a moving or fading carrier still shares these assets.
    _lease: PublishedModel,
}

impl Host {
    fn tick(
        &mut self,
        mixer: &mut AnimationMixer,
        request: Option<u16>,
        now: f32,
        rng: &mut AnimRng,
    ) {
        let mut completed = false;
        let want = match (request, self.active) {
            (Some(id), _) => Some(id),
            (None, None) => Some(STAND),
            (None, Some(arm)) if now >= arm.until => {
                completed = true;
                match arm.clip.id {
                    ACCELERATE => Some(CRUISE),
                    DECELERATE => Some(STAND),
                    STAND | CRUISE => None,
                    other => Some(other),
                }
            }
            _ => None,
        };
        if let Some(clip) = want.and_then(|id| self.variation(id, rng)) {
            self.arm(mixer, clip, completed, now, rng);
        } else if completed {
            if let Some(arm) = &mut self.active {
                arm.until = f32::INFINITY;
            }
        }
        if let Some(fade) = self.fade {
            let weight = fade.weight(now);
            if let Some(mut control) = mixer.get_control(fade.action) {
                if weight == 0. {
                    control = control.stop();
                    self.fade = None;
                }
                control.set_weight(weight);
            }
            if let Some(control) = self.active.and_then(|arm| mixer.get_control(arm.action)) {
                control.set_weight(1. - weight);
            }
        }
    }

    fn variation(&self, id: u16, rng: &mut AnimRng) -> Option<Clip> {
        let mut clips = self.clips.iter().copied().filter(|clip| clip.id == id);
        let first = clips.next()?;
        let mut roll = i32::from(rng.draw());
        for clip in std::iter::once(first).chain(clips) {
            if roll < i32::from(clip.frequency) {
                return Some(clip);
            }
            roll -= i32::from(clip.frequency);
        }
        Some(first)
    }

    fn arm(
        &mut self,
        mixer: &mut AnimationMixer,
        clip: Clip,
        completed: bool,
        now: f32,
        rng: &mut AnimRng,
    ) {
        let outgoing = self.active.map(|arm| arm.action);
        let same = self.active.is_some_and(|arm| arm.clip.base == clip.base);
        let mut displaced = None;
        if !(same && completed) && self.fade.is_none_or(|fade| fade.weight(now) <= 0.5) {
            displaced = self.fade.take().map(|fade| fade.action);
            if let Some(action) = outgoing.filter(|_| clip.blend > 0.) {
                self.fade = Some(Fade {
                    action,
                    until: now + clip.blend,
                    span: clip.blend,
                });
            }
        }
        let blend_action = self.fade.map(|fade| fade.action);
        let action = if blend_action == Some(clip.base) {
            clip.twin
        } else {
            clip.base
        };
        for replaced in displaced.into_iter().chain(outgoing) {
            if replaced != action && blend_action != Some(replaced) {
                if let Some(control) = mixer.get_control(replaced) {
                    control.stop();
                }
            }
        }
        if let Some(control) = mixer.get_control(action) {
            control.set_loop_mode(LoopMode::Loop).play();
        }
        let repeats = rng.replay_count(clip.replay);
        self.active = Some(Arm {
            clip,
            action,
            until: now + (clip.duration * repeats as f32).max(f32::EPSILON),
        });
    }
}

impl WorldView {
    /// Latch the timetable's phase for the current loaded WMO model. A model
    /// still on the actor worker returns false, so the current phase can be
    /// projected again once it arrives. The animation runs before Engine update.
    pub fn update_client_transport_animation(
        &mut self,
        engine: &mut Engine,
        guid: u64,
        animation_id: u16,
        fresh_clock: bool,
    ) -> Result<bool> {
        let Some(root) = self
            .client_actors
            .actors
            .get(&guid)
            .and_then(|actor| actor.root)
        else {
            return Ok(false);
        };
        let Some(carrier) = self.client_actors.carriers.get_mut(&root) else {
            return Ok(false);
        };
        let scene = engine
            .scene_manager
            .get_scene(self.scene_handle)
            .context("client carrier scene removed")?;
        if scene.node(root).is_none() {
            return Ok(false);
        }
        if fresh_clock {
            carrier.played = None;
        }
        carrier.phase = Some(animation_id);
        Ok(true)
    }

    pub(crate) fn tick_client_carrier_animations(&mut self, engine: &mut Engine) {
        let actors = &mut self.client_actors;
        if actors.carriers.is_empty() {
            return;
        }
        let Some(scene) = engine.scene_manager.get_scene_mut(self.scene_handle) else {
            return;
        };
        let now = self.seconds as f32;
        let rng = &mut actors.rng;
        actors.carriers.retain(|root, carrier| {
            if scene.node(*root).is_none() {
                return false;
            }
            let request = if carrier.phase != carrier.played {
                carrier.phase
            } else {
                None
            };
            carrier.played = carrier.phase;
            for host in &mut carrier.hosts {
                if let Some(mixer) = scene.animation_mixers.get_mut(host.node) {
                    host.tick(mixer, request, now, rng);
                }
            }
            true
        });
    }

    pub(super) fn install_client_carrier(
        &mut self,
        engine: &mut Engine,
        root: NodeHandle,
        props: &[PreparedProp],
    ) {
        let mut carrier = Carrier::default();
        for prop in props {
            match self.install_client_carrier_prop(engine, root, prop) {
                Ok(host) => carrier.hosts.push(host),
                Err(error) => self.record_error(format!(
                    "transport MODD {}: {error:#}",
                    prop.placement.model
                )),
            }
        }
        self.client_actors.carriers.insert(root, carrier);
    }

    fn install_client_carrier_prop(
        &mut self,
        engine: &mut Engine,
        root: NodeHandle,
        prop: &PreparedProp,
    ) -> Result<Host> {
        let key = format!(
            "transport-modd:{}",
            prop.placement.model.to_ascii_lowercase()
        );
        if !self.models.contains_key(&key) {
            let model = menilla_assets::publish_decoded_appearance_source(
                &engine.assets,
                &key,
                &prop.model,
                self.lights.bindings(),
            )?;
            model.set_source_origin(&engine.assets, self.origin);
            self.effects.register_model(&self.chain, &model)?;
            self.rooms.register_m2(&self.chain, &model)?;
            self.models.insert(key.clone(), ModelEntry { model });
        }
        let model = self.models[&key].model.clone();
        let scene = engine
            .scene_manager
            .get_scene_mut(self.scene_handle)
            .context("client carrier scene removed")?;
        let (node, parts) = model.instantiate_for_runtime(scene, &engine.assets)?;
        let placed = &prop.placement;
        scene.attach(node, root);
        scene
            .edit_node(node)
            .set_position_vec(menilla_assets::wow_to_myth(placed.position))
            .set_rotation(menilla_assets::coords::wow_rotation(placed.orientation))
            .set_scale(placed.scale);
        let result = (|| {
            self.attach_runtime_with_parts(
                scene,
                &engine.assets,
                node,
                &key,
                ModelAnimationKind::PlacedDoodad,
                parts,
            )?;
            let mixer = scene
                .animation_mixers
                .get_mut(node)
                .context("transport MODD has no animation mixer")?;
            let rig = prop
                .model
                .source_rig
                .as_ref()
                .context("transport MODD is missing its source rig")?;
            let mut clips = vec![];
            for source in rig.animations.iter() {
                let Some(publication) = model.clips.iter().find(|c| c.sequence == source.seq_index)
                else {
                    continue;
                };
                let Some((base, action)) = mixer
                    .actions()
                    .find(|(_, action)| action.clip().name == publication.name)
                else {
                    continue;
                };
                let copy = AnimationAction::new(action.clip().clone());
                let twin =
                    mixer.add_action_named(format!("carrier-blend-{}", source.seq_index), copy);
                clips.push(Clip {
                    id: source.anim_id,
                    base,
                    twin,
                    duration: source.duration,
                    blend: source.blend_time.max(0.),
                    frequency: source.frequency,
                    replay: (source.min_replay, source.max_replay),
                });
            }
            Ok(Host {
                node,
                clips,
                active: None,
                fade: None,
                _lease: model,
            })
        })();
        if result.is_err() {
            scene.remove_node(node);
        }
        result
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::presentation::actors::{ActorChange, ActorInput, ActorStatus};
    use benilla_protocol::{EntityKind, ObjectFields};

    #[test]
    #[ignore = "requires installed read-only WoW MPQs and a headless GPU; stock ship sails"]
    fn installed_ship_sails_follow_phase_and_finish_callbacks() {
        let data = benilla_formats::wow_data().expect("installed read-only WoW Data");
        let mut engine = Engine::default();
        pollster::block_on(engine.init_headless(128, 128, None)).unwrap();
        let mut view = WorldView::load_client_at(
            &mut engine,
            crate::ViewOptions {
                data,
                ..Default::default()
            },
            100.,
        )
        .unwrap();
        let guid = 0xF120_0000_0000_0001;
        assert!(!view
            .update_client_transport_animation(&mut engine, guid, ACCELERATE, true)
            .unwrap());
        let fields = ObjectFields::from_pairs(&[
            (2, 0x21),
            (4, 1f32.to_bits()),
            (8, 3015),
            (13, 1f32.to_bits()),
            (14, 1),
            (21, 15),
        ]);
        let input = ActorInput {
            guid,
            kind: EntityKind::GameObject,
            fields: &fields,
            position_wow: view.options.anchor_wow,
            orientation: 0.,
        };
        let ActorStatus::Ready(root) = view
            .observe_client_actor(&mut engine, input, ActorChange::Create)
            .unwrap()
        else {
            panic!("stock ship WMO should load");
        };
        let host = |view: &WorldView| {
            let hosts = &view.client_actors.carriers[&root].hosts;
            assert_eq!(
                hosts.len(),
                1,
                "the default set contains one phase-animated sail prop"
            );
            (hosts[0].node, hosts[0].active)
        };
        let (sails, _) = host(&view);
        assert_eq!(
            engine
                .scene_manager
                .active_scene()
                .unwrap()
                .node(sails)
                .unwrap()
                .parent(),
            Some(root)
        );
        let step = |view: &mut WorldView, engine: &mut Engine, dt| {
            // load_client_at opts into the native session's external virtual
            // clock. update advances wall time, so publish the virtual sample
            // as NativeClient does before progressing the actual mixer.
            view.set_client_clock(view.seconds + f64::from(dt)).unwrap();
            view.update(engine, dt).unwrap();
            engine.update(dt);
        };
        let playing = |view: &WorldView, engine: &Engine, id| {
            let (node, active) = host(view);
            let arm = active.expect("current sail sequence");
            assert_eq!(arm.clip.id, id);
            let scene = engine.scene_manager.active_scene().unwrap();
            let action = scene
                .animation_mixers
                .get(node)
                .unwrap()
                .get_action_by_handle(arm.action)
                .unwrap();
            assert!(action.enabled);
            (action.time, arm.until)
        };
        assert!(view
            .update_client_transport_animation(&mut engine, guid, ACCELERATE, true)
            .unwrap());
        step(&mut view, &mut engine, 0.05);
        let (first_time, finish) = playing(&view, &engine, ACCELERATE);
        assert!(view
            .update_client_transport_animation(&mut engine, guid, ACCELERATE, false)
            .unwrap());
        step(&mut view, &mut engine, 0.05);
        let (second_time, finish_again) = playing(&view, &engine, ACCELERATE);
        assert!(
            second_time > first_time,
            "an unchanged timetable phase must not re-arm"
        );
        assert_eq!(finish, finish_again);

        assert!(view
            .update_client_transport_animation(&mut engine, guid, ACCELERATE, true)
            .unwrap());
        step(&mut view, &mut engine, 0.05);
        let (_, finish) = playing(&view, &engine, ACCELERATE);
        assert!(finish > finish_again, "a fresh clock reapplies the current phase");

        let remaining = finish - view.seconds as f32 + 0.01;
        step(&mut view, &mut engine, remaining);
        playing(&view, &engine, CRUISE);
        assert!(view
            .update_client_transport_animation(&mut engine, guid, DECELERATE, false)
            .unwrap());
        step(&mut view, &mut engine, 0.05);
        let (_, finish) = playing(&view, &engine, DECELERATE);
        let remaining = finish - view.seconds as f32 + 0.01;
        step(&mut view, &mut engine, remaining);
        playing(&view, &engine, STAND);
    }
}
