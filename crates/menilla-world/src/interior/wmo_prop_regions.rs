use super::{Aabb, CameraQuery, Vec3};
use super::{NodeHandle, PlacementId};
use menilla_assets::source_wmo_portal::visibility::{PieceLane, VisibilityFrame};
use myth::math::Affine3A;
use myth::scene::camera::Frustum;
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct RoomSet {
    placement: PlacementId,
    rooms: Arc<[u16]>,
    has_draw_bounds: bool,
}
type Member = (usize, NodeHandle);

struct PropRegion {
    bound: Option<Aabb>,
    members: Vec<Member>,
    hidden: bool,
    // Prefix that already received the transition to hidden. Streaming can append
    // members to a sleeping group without republishing the existing furniture.
    sleeping: usize,
}

/// A scheduling index over the original bindings. Materials, probe leases, picks
/// and visible-room publication keep their original owners and source order.
#[derive(Default)]
pub(super) struct WmoPropRegions {
    ordinary: Vec<Member>,
    groups: BTreeMap<RoomSet, PropRegion>,
    membership: HashMap<usize, RoomSet>,
    work: Vec<(usize, bool)>,
    dirty: bool,
    unfinished: bool,
}

impl WmoPropRegions {
    pub(super) fn register(&mut self, index: usize, root: NodeHandle) {
        self.ordinary.push((index, root));
        self.dirty = true;
    }

    pub(super) fn adopt(
        &mut self,
        index: usize,
        root: NodeHandle,
        placement: PlacementId,
        groups: Arc<[u16]>,
        bound: Option<Aabb>,
    ) {
        let key = RoomSet { placement, rooms: groups, has_draw_bounds: bound.is_some() };
        if self.ordinary.last() == Some(&(index, root)) {
            self.ordinary.pop();
        } else if let Some(i) = self
            .ordinary
            .iter()
            .position(|&member| member == (index, root))
        {
            self.ordinary.swap_remove(i);
        } else {
            return;
        }
        let region = self
            .groups
            .entry(key.clone())
            .or_insert_with(|| PropRegion {
                bound,
                members: Vec::new(),
                hidden: false,
                sleeping: 0,
            });
        if let (Some(set), Some(part)) = (&mut region.bound, bound) {
            let lo = (set.center - set.half_extents).min(part.center - part.half_extents);
            let hi = (set.center + set.half_extents).max(part.center + part.half_extents);
            *set = Aabb::from_min_max(lo.into(), hi.into());
        }
        region.members.push((index, root));
        self.membership.insert(index, key);
        self.dirty = true;
    }

    pub(super) fn demote(&mut self, index: usize) {
        let Some(key) = self.membership.remove(&index) else {
            return;
        };
        let region = self.groups.get_mut(&key).unwrap();
        let position = region
            .members
            .iter()
            .position(|member| member.0 == index)
            .unwrap();
        self.ordinary.push(region.members.remove(position));
        if position < region.sleeping {
            region.sleeping -= 1;
        }
        if region.members.is_empty() {
            self.groups.remove(&key);
        }
        // A surviving set may retain a conservatively oversized bound.
        self.dirty = true;
    }

    pub(super) fn remove_placement(&mut self, placement: PlacementId) {
        self.groups.retain(|key, region| {
            if key.placement != placement {
                return true;
            }
            for member in region.members.drain(..) {
                self.membership.remove(&member.0);
                self.ordinary.push(member);
            }
            self.dirty = true;
            false
        });
    }

    pub(super) fn compact(&mut self, indices: &BTreeMap<NodeHandle, usize>) {
        let remap = |member: &mut Member| {
            let Some(&index) = indices.get(&member.1) else {
                return false;
            };
            member.0 = index;
            true
        };
        self.ordinary.retain_mut(remap);
        self.membership.clear();
        self.groups.retain(|key, region| {
            region.members.retain_mut(remap);
            for &(index, _) in &region.members {
                self.membership.insert(index, key.clone());
            }
            region.sleeping = 0;
            !region.members.is_empty()
        });
        self.dirty = true;
    }

    pub(super) fn counts(&self) -> (usize, usize) {
        (self.membership.len(), self.groups.len())
    }

    pub(super) fn resync(&mut self) {
        for group in self.groups.values_mut() {
            group.sleeping = 0;
        }
        self.dirty = true;
    }

    pub(super) fn recheck(&mut self, index: usize) {
        if let Some(group) = self
            .membership
            .get(&index)
            .and_then(|key| self.groups.get_mut(key))
        {
            if group.sleeping > 0 {
                group.sleeping = 0;
                self.dirty = true;
            }
        }
    }

    pub(super) fn schedule(
        &mut self,
        view: Option<&WmoPropView>,
        visibility: &VisibilityFrame<'_>,
    ) -> &[(usize, bool)] {
        for (key, group) in &mut self.groups {
            // Every member uses this exact set of referring rooms. An open portal
            // still leaves per-leaf window, light and fade decisions to the writer.
            let hidden = view.zip(group.bound.as_ref()).is_some_and(|(view, bound)| !view.may_see(bound))
                || !visibility
                    .piece(Some((key.placement, &key.rooms)), PieceLane::Model, false, &Affine3A::IDENTITY, None)
                    .portal_visible;
            if self.unfinished || !hidden {
                group.sleeping = 0;
            }
            self.dirty |= self.unfinished || hidden != group.hidden;
            group.hidden = hidden;
        }
        // If ordinary publication returns an error, retry group transitions on the next pass.
        self.unfinished = true;
        if self.dirty {
            self.work.clear();
            self.work
                .extend(self.ordinary.iter().map(|member| (member.0, false)));
            self.dirty = false;
            for group in self.groups.values_mut() {
                self.work.extend(
                    group.members[group.sleeping..]
                        .iter()
                        .map(|m| (m.0, group.hidden)),
                );
                if group.hidden && group.sleeping != group.members.len() {
                    group.sleeping = group.members.len();
                    self.dirty = true;
                }
            }
            self.work.sort_unstable_by_key(|entry| entry.0);
        }
        &self.work
    }

    pub(super) fn finish(&mut self, unsettled: Vec<usize>) {
        self.unfinished = false;
        for index in unsettled {
            self.recheck(index);
        }
    }
    #[cfg(test)]
    pub(super) fn visited(&self) -> usize {
        self.work.len()
    }
    #[cfg(test)]
    pub(super) fn contains(&self, index: usize) -> bool {
        self.membership.contains_key(&index)
    }
}

/// One camera query for all stationary WMO prop sets, in absolute render space.
pub(super) struct WmoPropView {
    eye: Vec3,
    forward: Vec3,
    farclip: f32,
    frustum: Option<Frustum>,
}

impl WmoPropView {
    pub(super) fn new(query: CameraQuery, farclip: f32, allow_frustum: bool) -> Self {
        let eye = menilla_assets::wow_to_myth(query.eye_wow);
        let valid = eye.is_finite()
            && query.rotation.is_normalized()
            && query.clip_from_world.is_finite()
            && query.clip_from_world.determinant().is_normal();
        let forward = if valid {
            query.rotation * Vec3::NEG_Z
        } else {
            Vec3::ZERO
        };
        let frustum = (valid && allow_frustum).then(|| Frustum::from_matrix(query.clip_from_world));
        // wow_model_surface enables its planar eye-Z wall only for positive farclip.
        let farclip = if valid && farclip > 0. {
            farclip
        } else {
            f32::INFINITY
        };
        Self {
            eye,
            forward,
            farclip,
            frustum,
        }
    }

    pub(super) fn may_see(&self, bound: &Aabb) -> bool {
        let center = Vec3::from(bound.center);
        let half = Vec3::from(bound.half_extents);
        if !center.is_finite() || !half.is_finite() || half.min_element() < 0. {
            return true;
        }
        // The GPU uses rebased positions. Keep boundary contacts in spite of rounding
        // the absolute world box, camera matrix, and plane dot products on the CPU.
        let scale = self.eye.abs().max(center.abs()).max_element() + half.max_element() + 1.;
        let margin = 16. * f32::EPSILON * scale;
        let nearest_depth = self.forward.dot(center - self.eye) - self.forward.abs().dot(half);
        if nearest_depth > self.farclip + margin {
            return false;
        }
        // Match the source's lateral frustum gate. Test the entire set against each
        // side plane. Leave near clipping to the material projection.
        self.frustum.as_ref().is_none_or(|frustum| {
            !frustum.planes()[..4].iter().any(|plane| {
                plane.dot(center.extend(1.)) + plane.truncate().abs().dot(half) < -margin
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use menilla_assets::source_liquid::{CameraProjection, EyeLiquid};
    use menilla_assets::source_wmo_portal::{CameraVerdict, ExteriorWindows, PlacementPvs};
    use myth::prelude::{Mat4, Node, Quat, Scene};

    #[test]
    fn a_portal_closed_room_set_sleeps_and_wakes_when_any_referrer_opens() {
        let mut scene = Scene::new();
        let prop = scene.add_node(Node::new());
        let other = scene.add_node(Node::new());
        let mut regions = WmoPropRegions::default();
        let id = PlacementId(1);
        let bound = Aabb::from_min_max(Vec3::NEG_ONE, Vec3::ONE);
        regions.register(0, prop);
        regions.adopt(0, prop, id, Arc::from([0, 1]), Some(bound));
        regions.register(1, other);
        let mut camera = CameraVerdict {
            claim: None, fog: None, terrain_z: None, windows: ExteriorWindows::Unrestricted,
            liquid: EyeLiquid { submersion: Default::default(), depth: 0., eye_z: 0., probe_z: 0. },
            placements: vec![PlacementPvs { id, visible: vec![false, false],
                interior_fog: vec![false, false], liquid_visited: vec![true, true], iters: 1 }],
        };
        let step = |regions: &mut WmoPropRegions, camera: &CameraVerdict, expected: &[(usize, bool)]| {
            let visibility = VisibilityFrame::new(camera, Mat4::IDENTITY);
            assert_eq!(regions.schedule(None, &visibility), expected);
            regions.finish(Vec::new());
        };
        step(&mut regions, &camera, &[(0, true), (1, false)]);
        step(&mut regions, &camera, &[(1, false)]);
        regions.recheck(0);
        step(&mut regions, &camera, &[(0, true), (1, false)]);
        camera.placements[0].visible[1] = true;
        step(&mut regions, &camera, &[(0, false), (1, false)]);
        camera.placements[0].visible[1] = false;
        step(&mut regions, &camera, &[(0, true), (1, false)]);
        camera.placements[0].visible.truncate(1);
        step(&mut regions, &camera, &[(0, false), (1, false)]);
        camera.placements.clear();
        step(&mut regions, &camera, &[(0, false), (1, false)]);

        // An animated or effect host in the very same rooms has no fixed mesh
        // bound. Facing away may hide the rigid prop, but never that other host.
        regions.adopt(1, other, id, Arc::from([0, 1]), None);
        let away = view(Vec3::new(50., 0., 0.), Quat::IDENTITY, 0., true);
        let visibility = VisibilityFrame::new(&camera, Mat4::IDENTITY);
        assert_eq!(regions.schedule(Some(&away), &visibility), &[(0, true), (1, false)]);
        regions.finish(Vec::new());
        assert_eq!(regions.schedule(Some(&away), &visibility), &[(1, false)]);
    }

    fn view(eye: Vec3, rotation: Quat, farclip: f32, frustum: bool) -> WmoPropView {
        let fov_y = std::f32::consts::FRAC_PI_2;
        let projection = Mat4::perspective_infinite_reverse_rh(fov_y, 1., 0.1);
        WmoPropView::new(
            CameraQuery {
                eye_wow: menilla_assets::myth_to_wow(eye),
                rotation,
                clip_from_world: projection
                    * Mat4::from_rotation_translation(rotation, eye).inverse(),
                projection: CameraProjection::Perspective {
                    fov_y,
                    aspect: 1.,
                    near: 0.1,
                },
            },
            farclip,
            frustum,
        )
    }

    #[test]
    fn source_wall_keeps_the_view_corner_and_the_nearest_face() {
        let eye = Vec3::new(1300., 80., -9100.);
        let rotation = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let camera = view(eye, rotation, 10., true);
        let at = |offset: Vec3, half: f32| {
            let center = eye + rotation * offset;
            Aabb::from_min_max(center - Vec3::splat(half), center + Vec3::splat(half))
        };
        assert!(camera.may_see(&at(Vec3::new(8., 0., -9.), 0.1)));
        assert!(camera.may_see(&at(Vec3::new(0., 0., -12.), 2.)));
        assert!(!camera.may_see(&at(Vec3::new(0., 0., -13.), 2.)));
    }

    #[test]
    fn side_gate_keeps_straddlers_and_can_be_disabled_independently() {
        let at = |x, z| {
            let center = Vec3::new(x, 0., z);
            Aabb::from_min_max(center - Vec3::ONE, center + Vec3::ONE)
        };
        let camera = view(Vec3::ZERO, Quat::IDENTITY, 0., true);
        assert!(camera.may_see(&at(11., -10.)));
        assert!(!camera.may_see(&at(15., -10.)));
        assert!(camera.may_see(&at(0., -500.)));
        let only_wall = view(Vec3::ZERO, Quat::IDENTITY, 20., false);
        assert!(only_wall.may_see(&at(15., -10.)));
        assert!(!only_wall.may_see(&at(0., -500.)));
    }
}
