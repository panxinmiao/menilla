//! Pure light-node state from pinned benilla 7a403d0506fc4958f9aedb1f358d8032e3720240
//! entity_shade.rs and interior.rs. Copyright (c) 2026 Sam.
//! SPDX-License-Identifier: MIT OR Apache-2.0.
//!
//! The host owns one state per generational entity root, calls `classify` before
//! `GroundShade::advance`, and releases it on replacement/despawn/map teardown.
//! Parts (including gear) read this root's law; their cached slots never own it.
//! No material, GPU upload, ECS walk, particle or billboard write occurs here.
//! GroundShade's birth/target/chase law follows benilla `63167449d89a65dfc4f62400cacb1bbf54d9f1ff`.
use crate::source_prop_light::{fold_interior_probe, interior_light_up, PropLobeLight, PropProbes};
use crate::source_wmo_portal::lighting::{IndoorVerdict, LightAttach};
use crate::source_wmo_portal::{CameraVerdict, PreparedEnvironment, WmoRoom};
use crate::source_world_lights::cap96;
use glam::{Affine3A, Vec3};

// 63167449 entity_shade: `[0x810808]` is 0x40555555 intensity units/s.
const SHADE_RAMP_PER_SEC: f32 = 3.333_333_3 / 2.0;
const SHADE_RESAMPLE_DIST_SQ: f32 = 0.25;
const AMBIENT_RAMP_PER_SEC: f32 = 2.0;
const DAYNIGHT_T: f32 = 0.75;
const LIT_T: f32 = 0.0;
const RAMP_EPS: f32 = 1.0 / 640.0;
const INTERIOR_RESAMPLE_DIST_SQ: f32 = 1e-4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShadeResolve {
    Ready(bool),
    Pending,
}

pub struct GroundShade {
    t: f32,
    target: f32,
    last_pos: Vec3,
    sampled: bool,
    indoor: bool,
    on_wmo: bool,
    ambient: Vec3,
    ambient_target: Vec3,
    asserted: Option<u8>,
}
impl Default for GroundShade {
    fn default() -> Self {
        Self {
            t: DAYNIGHT_T,
            target: DAYNIGHT_T,
            last_pos: Vec3::ZERO,
            sampled: false,
            indoor: false,
            on_wmo: false,
            ambient: Vec3::ZERO,
            ambient_target: Vec3::ZERO,
            asserted: None,
        }
    }
}
impl GroundShade {
    pub fn intensity(&self) -> f32 {
        2.5 - 2.0 * self.t
    }
    pub fn byte(&self) -> u8 {
        (self.t * 255.0).round().clamp(0., 255.) as u8
    }
    pub fn ambient(&self) -> [f32; 3] {
        self.ambient.to_array()
    }
    pub fn indoor(&self) -> bool {
        self.indoor
    }
    pub fn on_wmo(&self) -> bool {
        self.on_wmo
    }
    fn effective_target(&self) -> f32 {
        if self.indoor {
            DAYNIGHT_T
        } else if self.on_wmo {
            LIT_T
        } else {
            self.target
        }
    }
    pub fn ramps_settled(&self) -> bool {
        (self.t - self.effective_target()).abs() < RAMP_EPS
            && (self.ambient - self.ambient_target).abs().max_element() < RAMP_EPS
    }
    fn seed_ambient(&mut self, from: Vec3, target: Vec3) {
        self.ambient = from;
        self.ambient_target = target;
    }

    /// Run after classification, even for hidden roots. Pending terrain leaves
    /// the first-sample latch and last position untouched and retries next frame.
    pub fn advance(
        &mut self,
        pos: Vec3,
        delta_secs: f32,
        sample: impl FnOnce() -> ShadeResolve,
    ) -> u8 {
        if !self.sampled || pos.distance_squared(self.last_pos) >= SHADE_RESAMPLE_DIST_SQ {
            if let ShadeResolve::Ready(shadowed) = sample() {
                self.target = if shadowed { 1.0 } else { LIT_T };
                self.last_pos = pos;
                self.sampled = true;
            }
        }
        let target = self.effective_target();
        self.t = ramp_toward(self.t, target, SHADE_RAMP_PER_SEC * delta_secs);
        let a = self.ambient;
        let at = self.ambient_target;
        let step = AMBIENT_RAMP_PER_SEC * delta_secs;
        self.ambient = Vec3::new(
            ramp_toward(a.x, at.x, step),
            ramp_toward(a.y, at.y, step),
            ramp_toward(a.z, at.z, step),
        );
        self.byte()
    }

    /// Source walk gate only. The caller still excludes own MODD-def/probe
    /// parts and follows real ancestry for cards; never writes a shade byte on
    /// top of an interior probe slot. Hidden roots reset the wake assertion.
    pub fn should_assert_parts(&mut self, hidden: bool, dirty: bool) -> bool {
        if hidden {
            self.asserted = None;
            return false;
        }
        let byte = self.byte();
        if self.asserted == Some(byte) && !dirty {
            return false;
        }
        self.asserted = Some(byte);
        true
    }
}
fn ramp_toward(v: f32, target: f32, step: f32) -> f32 {
    if v < target {
        (v + step).min(target)
    } else {
        (v - step).max(target)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppliedLaw {
    Exterior,
    Matte,
    Bake(u16),
}

/// The first *accessible* mesh part in source LitParts order. None means no
/// accessible part, not a matte part. Emitters only supply a fallback for None.
#[derive(Clone, Copy, Debug)]
pub enum FirstPart {
    None,
    Matte,
    Bake { center: Vec3 },
}

pub struct EntityLightFrame<'a> {
    pub world_from_local: Affine3A,
    pub containment: bool,
    pub body_center: Option<Vec3>,
    pub first_part: FirstPart,
    pub has_lit_emitters: bool,
    pub residency_generation: u32,
    pub scene_ambient: [f32; 3],
    pub camera: &'a CameraVerdict,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityLightOutput {
    pub law: AppliedLaw,
    pub room: Option<WmoRoom>,
    pub interior_fog: bool,
    pub particle_light: Option<[f32; 3]>,
    pub node_ambient: Option<[f32; 3]>,
}
struct AnchorRecord {
    law: AppliedLaw,
    room: Option<WmoRoom>,
    fog: bool,
    last_pos: Vec3,
    generation: u32,
    kind_bake: bool,
}
struct BakeState {
    word: Vec3,
    lobes: Vec<PropLobeLight>,
    ref_point: Vec3,
}

/// Non-cloneable owner of a source owned probe. `seated`, never a part's cached
/// AppliedLaw, is the slot authority. Explicit release mirrors the source
/// component replace/despawn hook and the failed deferred-seat cleanup.
#[derive(Default)]
pub struct EntityLightState {
    record: Option<AnchorRecord>,
    bake: Option<BakeState>,
    seated: Option<u16>,
    particle_light: Option<[f32; 3]>,
    node_ambient: Option<[f32; 3]>,
}
impl EntityLightState {
    pub fn output(&self) -> Option<EntityLightOutput> {
        self.record.as_ref().map(|r| EntityLightOutput {
            law: r.law,
            room: r.room,
            interior_fog: r.fog,
            particle_light: self.particle_light,
            node_ambient: self.node_ambient,
        })
    }
    pub fn owned_slot(&self) -> Option<u16> {
        self.seated
    }
    /// Called when a new bake-capable part joins a matte-resolved anchor. The
    /// already seated slot (if any) stays live; the next classify re-rays.
    pub fn on_bake_part_added(&mut self) {
        if self.record.as_ref().is_some_and(|r| !r.kind_bake) {
            self.record = None;
        }
    }
    pub fn release(&mut self, probes: &mut PropProbes) {
        if let Some(slot) = self.seated.take() {
            probes.release(slot);
        }
        self.record = None;
        self.bake = None;
        self.particle_light = None;
        self.node_ambient = None;
    }
    pub fn classify(
        &mut self,
        env: &PreparedEnvironment,
        frame: &EntityLightFrame,
        probes: &mut PropProbes,
        mut node: Option<&mut GroundShade>,
    ) -> anyhow::Result<Option<EntityLightOutput>> {
        anyhow::ensure!(
            frame.world_from_local.is_finite()
                && frame.scene_ambient.iter().all(|x| x.is_finite())
                && frame.body_center.is_none_or(|x| x.is_finite()),
            "invalid entity light frame"
        );
        let pos = Vec3::from(frame.world_from_local.translation);
        if let Some(r) = self.record.as_mut() {
            if r.generation == frame.residency_generation
                && pos.distance_squared(r.last_pos) < INTERIOR_RESAMPLE_DIST_SQ
            {
                if let (AppliedLaw::Bake(slot), Some(node), Some(bake)) =
                    (r.law, node.as_deref(), self.bake.as_ref())
                {
                    if !node.ramps_settled() {
                        let words = (
                            node.ambient.to_array(),
                            (bake.word * node.intensity()).to_array(),
                        );
                        probes.update_owned(
                            slot,
                            fold_interior_probe(words.0, words.1, bake.ref_point, &bake.lobes),
                        );
                        self.particle_light = Some(interior_light_up(
                            words.0,
                            words.1,
                            bake.ref_point,
                            &bake.lobes,
                        ));
                        self.node_ambient = Some(words.0);
                    }
                }
                r.fog = anchor_room_fogged(r.room, frame.camera);
                return Ok(self.output());
            }
        }
        let bake_center = match frame.first_part {
            FirstPart::Bake { center } => {
                anyhow::ensure!(center.is_finite(), "invalid bake center");
                Some(center)
            }
            FirstPart::Matte => None,
            FirstPart::None if frame.has_lit_emitters => {
                Some(frame.body_center.unwrap_or(Vec3::ZERO))
            }
            FirstPart::None => return Ok(self.output()),
        };
        let (attach, at) = attach_anchor(
            frame.containment,
            frame.body_center,
            &frame.world_from_local,
        );
        let (verdict, claimed) = env.sample_entity_light(at, attach)?;
        if let Some(n) = node.as_deref_mut() {
            n.on_wmo = matches!(verdict, IndoorVerdict::OutdoorsOnWmo);
        }
        let law = match (bake_center, verdict) {
            (_, IndoorVerdict::Outdoors | IndoorVerdict::OutdoorsOnWmo) => AppliedLaw::Exterior,
            (_, IndoorVerdict::DayNight) | (None, IndoorVerdict::Baked { .. }) => AppliedLaw::Matte,
            (Some(center), IndoorVerdict::Baked { mocv, lobes }) => {
                let ref_point = frame.world_from_local.transform_point3(center);
                let word = Vec3::from_array(floor168(mocv));
                let (ambient, intensity) = match node.as_deref_mut() {
                    Some(n) => {
                        let target = Vec3::from_array(cap96(mocv));
                        if self.seated.is_none() {
                            n.seed_ambient(Vec3::from_array(frame.scene_ambient), target);
                        } else {
                            n.ambient_target = target;
                        }
                        (n.ambient, n.intensity())
                    }
                    None => (Vec3::from_array(cap96(mocv)), 1.0),
                };
                let words = (ambient.to_array(), (word * intensity).to_array());
                let coeffs = fold_interior_probe(words.0, words.1, ref_point, &lobes);
                let slot = match self.seated {
                    Some(s) => {
                        probes.update_owned(s, coeffs);
                        Some(s)
                    }
                    None => probes.alloc_owned(coeffs),
                };
                match slot {
                    Some(s) => {
                        self.bake = Some(BakeState {
                            word,
                            lobes,
                            ref_point,
                        });
                        let bake = self.bake.as_ref().unwrap();
                        self.particle_light =
                            Some(interior_light_up(words.0, words.1, ref_point, &bake.lobes));
                        self.node_ambient = Some(words.0);
                        AppliedLaw::Bake(s)
                    }
                    None => AppliedLaw::Matte,
                }
            }
        };
        if let Some(n) = node {
            n.indoor = law != AppliedLaw::Exterior;
        }
        match (self.seated, law) {
            (Some(old), AppliedLaw::Bake(new)) if old == new => {}
            (old, AppliedLaw::Bake(new)) => {
                if let Some(old) = old {
                    probes.release(old);
                }
                self.seated = Some(new);
            }
            (Some(old), _) => {
                probes.release(old);
                self.seated = None;
                self.bake = None;
                self.particle_light = None;
                self.node_ambient = None;
            }
            _ => {}
        }
        let room = claimed.filter(|_| law != AppliedLaw::Exterior);
        self.record = Some(AnchorRecord {
            law,
            room,
            fog: anchor_room_fogged(room, frame.camera),
            last_pos: pos,
            generation: frame.residency_generation,
            kind_bake: bake_center.is_some(),
        });
        Ok(self.output())
    }
}

pub fn attach_anchor(
    containment: bool,
    body_center: Option<Vec3>,
    t: &Affine3A,
) -> (LightAttach, Vec3) {
    if containment {
        (
            LightAttach::Containment,
            body_center.map_or(Vec3::from(t.translation), |c| t.transform_point3(c)),
        )
    } else {
        (LightAttach::DownRay, Vec3::from(t.translation))
    }
}
fn anchor_room_fogged(room: Option<WmoRoom>, camera: &CameraVerdict) -> bool {
    room.is_some_and(|r| {
        camera
            .placements
            .iter()
            .find(|p| p.id == r.instance)
            .and_then(|p| p.interior_fog.get(r.group as usize))
            .copied()
            .unwrap_or(false)
    })
}
/// Original integer diffuse floor, distinct from MODD's floor112.
fn floor168(c: [u8; 3]) -> [f32; 3] {
    let max = c[0].max(c[1]).max(c[2]);
    if max >= 168 || max == 0 {
        return c.map(|v| f32::from(v) / 255.0);
    }
    c.map(|v| ((u32::from(v) * 168) / u32::from(max)) as f32 / 255.0)
}

#[cfg(test)]
mod ground_shade_tests {
    use super::*;

    #[test]
    fn a_new_light_holds_one_until_sampled_then_chases_without_a_spawn_snap() {
        let mut node = GroundShade::default();
        assert_eq!(node.intensity(), 1.0);
        node.advance(Vec3::ZERO, 0.1, || ShadeResolve::Pending);
        assert_eq!(
            node.intensity(),
            1.0,
            "an unloaded tile is not a lit sample"
        );
        node.advance(Vec3::ZERO, 0.1, || ShadeResolve::Ready(false));
        assert!((node.intensity() - 1.333_333_3).abs() < 1e-6);
        for _ in 0..24 {
            node.advance(Vec3::ZERO, 1.0 / 60.0, || panic!("no movement resample"));
        }
        assert_eq!(node.intensity(), 2.5);
        assert!(node.ramps_settled());

        node.advance(Vec3::X, 0.3, || ShadeResolve::Ready(true));
        assert!((node.intensity() - 1.5).abs() < 1e-6);
        node.advance(Vec3::X, 1.0, || panic!("the previous sample remains valid"));
        assert_eq!(
            node.intensity(),
            0.5,
            "the chase stops on its shadow target"
        );
    }

    #[test]
    fn room_and_wmo_laws_override_the_retained_ground_sample() {
        let mut node = GroundShade::default();
        node.on_wmo = true;
        node.advance(Vec3::ZERO, 1.0, || ShadeResolve::Ready(true));
        assert_eq!(node.intensity(), 2.5, "an exterior WMO skips ground shadow");
        node.indoor = true;
        node.advance(Vec3::ZERO, 0.1, || panic!("no movement resample"));
        assert!((node.intensity() - 2.166_666_7).abs() < 1e-6);
        node.advance(Vec3::ZERO, 1.0, || panic!("no movement resample"));
        assert_eq!(
            node.intensity(),
            1.0,
            "indoor law overrides the exterior WMO"
        );
        node.indoor = false;
        node.on_wmo = false;
        node.advance(Vec3::ZERO, 1.0, || panic!("retain the shadowed sample"));
        assert_eq!(node.intensity(), 0.5);
    }
}
