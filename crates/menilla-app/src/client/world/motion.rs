//! Source remote-mover collision, creature settling and body-room liquid binding.
//! Geometry is the actual resident ADT/WMO/M2 publication, never a fallback floor.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
pub mod control;
pub mod wire;
use super::super::ClientCatalogs;
use menilla_assets::source_wmo_portal::SourceGroundQuery;
use menilla_movement::{
    liquid_world::LiquidSubject, mover, BodyGeometry, BodyWorld, Capsule, Vec3,
};
use menilla_session::world::{
    motion::{move_flags as f, GroundRequest, MotionStep, MotionWorld},
    ObjectNotice, ObjectRecord,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
struct GroundMemo {
    xz: [f32; 2],
    seat: f32,
    written: f32,
    hit: bool,
    flags: u32,
    path: Option<(u32, Instant)>,
}

/// One real collision publication and its per-unit source caches. Reuse this
/// owner while its revision is current; replace it when the resident geometry
/// changes, which invalidates the source collider-epoch and room questions.
pub struct BodyMotionWorld {
    geometry: Arc<BodyGeometry>,
    body: Arc<BodyWorld>,
    ground: Option<Arc<SourceGroundQuery>>,
    catalogs: Option<Rc<ClientCatalogs>>,
    capsule: Capsule,
    revision: u64,
    subjects: RefCell<HashMap<u64, LiquidSubject>>,
    grounded: RefCell<HashMap<u64, GroundMemo>>,
}
impl BodyMotionWorld {
    /// Consume only a detached query. Rc catalogs and per-unit RefCell caches
    /// are dropped here on the main thread; the three immutable data Arcs move.
    pub(crate) fn into_retired_query_data(self) -> menilla_world::loading::RetiredBodyQueryData {
        let Self {
            geometry,
            body,
            ground,
            ..
        } = self;
        menilla_world::loading::RetiredBodyQueryData {
            geometry,
            body,
            ground,
        }
    }
    /// Source per-Entity query caches leave the GUID index with their real
    /// model. Geometry/BVH stay shared; a reactivated same GUID gets fresh cells.
    pub(crate) fn detached_queries(&self, guid: u64) -> Self {
        let mut queries = self.fresh_queries();
        if let Some(subject) = self.subjects.borrow_mut().remove(&guid) {
            queries.subjects.get_mut().insert(guid, subject);
        }
        if let Some(ground) = self.grounded.borrow_mut().remove(&guid) {
            queries.grounded.get_mut().insert(guid, ground);
        }
        queries
    }
    pub(crate) fn fresh_queries(&self) -> Self {
        Self {
            geometry: self.geometry.clone(),
            body: self.body.clone(),
            ground: self.ground.clone(),
            catalogs: self.catalogs.clone(),
            capsule: Capsule::player(),
            revision: self.revision,
            subjects: RefCell::default(),
            grounded: RefCell::default(),
        }
    }
    pub fn new(
        geometry: Arc<BodyGeometry>,
        ground: Arc<SourceGroundQuery>,
        catalogs: Rc<ClientCatalogs>,
        revision: u64,
    ) -> anyhow::Result<Self> {
        let body = BodyWorld::shared(&geometry)?;
        Self::new_with_prepared(geometry, ground, catalogs, revision, body)
    }
    /// The resident world already prepared its immutable colliders and GO overlay.
    pub fn new_with_prepared(
        geometry: Arc<BodyGeometry>,
        ground: Arc<SourceGroundQuery>,
        catalogs: Rc<ClientCatalogs>,
        revision: u64,
        body: Arc<BodyWorld>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            geometry,
            body,
            ground: Some(ground),
            catalogs: Some(catalogs),
            capsule: Capsule::player(),
            revision,
            subjects: Default::default(),
            grounded: Default::default(),
        })
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    #[cfg(test)]
    pub(crate) fn test_geometry(geometry: BodyGeometry) -> Self {
        let geometry = Arc::new(geometry);
        let body = BodyWorld::shared(&geometry).unwrap();
        Self {
            geometry,
            body,
            ground: None,
            catalogs: None,
            capsule: Capsule::player(),
            revision: 1,
            subjects: Default::default(),
            grounded: Default::default(),
        }
    }
    pub fn geometry(&self) -> &Arc<BodyGeometry> {
        &self.geometry
    }
    pub fn body_world(&self) -> &BodyWorld {
        &self.body
    }
    pub fn local_position(&self, position: [f32; 3]) -> Vec3 {
        self.local(position)
    }
    pub fn wow_position(&self, position: Vec3) -> [f32; 3] {
        self.wow(position)
    }
    /// The body's own room/liquid claim, shared by its mover and camera water
    /// corridor. Returns local Myth Y, never a camera-eye or terrain-only claim.
    pub fn camera_surface(&self, guid: u64, record: &ObjectRecord) -> Option<f32> {
        let pose = record.pose()?;
        let request = self.request(guid, record, pose.position);
        self.surface(guid, self.local(pose.position), self.height(&request))
    }
    /// The caster's own world-position query, never the render camera's room.
    /// Canonical pose already includes any retained transport composition.
    pub fn caster_outdoors(&self, _guid: u64, record: &ObjectRecord) -> Option<bool> {
        let feet = record.pose()?.position;
        Some(
            self.ground
                .as_ref()?
                .entity_outdoors(menilla_assets::wow_to_myth(feet)),
        )
    }
    pub fn collision_height(&self, guid: u64, record: &ObjectRecord) -> f32 {
        let position = record.pose().map_or([0.; 3], |p| p.position);
        self.height(&self.request(guid, record, position))
    }
    /// player/server_ride.rs: the self path's actual body-ray correction. A
    /// flying path or swimming mover keeps wire Z; a missing ray keeps its seat.
    pub(super) fn ride_height(
        &self,
        guid: u64,
        record: &ObjectRecord,
        grounded: bool,
        swimming: bool,
        modes: mover::MoveModes,
        pitch: f32,
    ) -> f32 {
        let Some(pose) = record.pose() else {
            return 0.;
        };
        if !grounded || swimming {
            return pose.position[2];
        }
        let p = self.local(pose.position);
        let origin = self.geometry.liquids.origin();
        let from =
            myth::prelude::Vec3::new(p.x + origin[0], p.y + origin[1] + 2.5, p.z + origin[2]);
        let floor = self
            .ground
            .as_ref()
            .and_then(|q| q.cast_down(from, 6.5))
            .map(|z| z - origin[1]);
        let water = mover::water_floor(
            modes.water_walking,
            swimming,
            pitch,
            self.surface(guid, p, self.collision_height(guid, record)),
        );
        let mut y = floor.unwrap_or(p.y);
        if let Some(w) = water {
            y = y.max(w);
        }
        if modes.hover {
            y = (y + mover::HOVER_HEIGHT).min(p.y);
        }
        y + origin[1]
    }
    fn request(&self, guid: u64, r: &ObjectRecord, position: [f32; 3]) -> GroundRequest {
        let display = |v: Option<i32>| v.and_then(|v| u32::try_from(v).ok()).filter(|v| *v != 0);
        GroundRequest {
            guid,
            position,
            flags: r.motion.flags(),
            spline: r.motion.spline().map(|s| (s.id, s.start)),
            unit_flags: r.fields.unit_flags(),
            native_display: display(r.fields.unit_native_displayid()),
            rendered_display: display(r.fields.unit_displayid()),
            scale: r.motion.scale(),
        }
    }
    pub fn observe(&self, notice: &ObjectNotice) {
        match notice {
            ObjectNotice::Released(g)
            | ObjectNotice::Destroyed(g)
            | ObjectNotice::Allocated(g)
            | ObjectNotice::Reactivated(g) => self.forget(*g),
            _ => {}
        }
    }
    pub fn forget(&self, guid: u64) {
        self.subjects.borrow_mut().remove(&guid);
        self.grounded.borrow_mut().remove(&guid);
    }
    fn local(&self, p: [f32; 3]) -> Vec3 {
        let origin = self.geometry.liquids.origin();
        Vec3::new(-p[1] - origin[0], p[2] - origin[1], -p[0] - origin[2])
    }
    fn wow(&self, p: Vec3) -> [f32; 3] {
        let o = self.geometry.liquids.origin();
        [-p.z - o[2], -p.x - o[0], p.y + o[1]]
    }
    fn surface(&self, guid: u64, local: Vec3, reach: f32) -> Option<f32> {
        self.geometry.liquids.surface_at(
            local.to_array(),
            self.subjects.borrow_mut().entry(guid).or_default(),
            reach,
        )
    }
    fn height(&self, r: &GroundRequest) -> f32 {
        let display = r.native_display.or(r.rendered_display);
        let c = self.catalogs.as_ref().map(|c| &c.creatures);
        menilla_world::runtime::source_footfall::Display {
            collision_height: display.and_then(|id| c.and_then(|c| c.collision_height(id))),
            display_scale: display.and_then(|id| c.and_then(|c| c.display_scale(id))),
            ..Default::default()
        }
        .collision_height(r.scale)
    }
}
impl MotionWorld for BodyMotionWorld {
    fn resolve(&self, s: &MotionStep) -> [f32; 3] {
        let half = Vec3::Y * (mover::CAPSULE_HEIGHT * 0.5);
        let from = self.local(s.from) + half;
        let dt = s.dt.as_secs_f32();
        let velocity = if dt > 1.0e-6 {
            (self.local(s.proposed) + half - from) / dt
        } else {
            Vec3::ZERO
        };
        let center = if s.airborne {
            mover::airborne_step(&self.body, &self.capsule, from, velocity, s.dt)
        } else {
            let water = (s.flags & f::WATER_WALKING != 0 && s.flags & f::SWIMMING == 0)
                .then(|| self.surface(s.guid, self.local(s.proposed), 2.))
                .flatten();
            let g = mover::grounded_step(
                &self.body,
                &self.capsule,
                from,
                velocity,
                s.dt,
                mover::Support {
                    rise: mover::STEP_UP_HEIGHT,
                    offset: if s.flags & f::HOVER != 0 {
                        mover::HOVER_HEIGHT
                    } else {
                        0.
                    },
                    water,
                    steep: false,
                },
            );
            // Source remote movers elect no fall: a missing floor keeps packet
            // height while taking the horizontal result of the world query.
            if g.unsupported.is_some() {
                Vec3::new(g.center.x, from.y, g.center.z)
            } else {
                g.center
            }
        };
        self.wow(center - half)
    }
    fn swimming(&self, r: &GroundRequest, was: bool) -> Option<bool> {
        if !self.body.resident() {
            return None;
        }
        if r.unit_flags & (0x8 | 0x800 | 0x8000) == 0 {
            return Some(false);
        }
        let p = self.local(r.position);
        let depth = self
            .surface(r.guid, p, self.height(r))
            .map_or(f32::MIN, |surface| surface - p.y);
        let boundary = 0.75 * self.height(r);
        Some(if was {
            depth >= boundary - 1. / 36.
        } else {
            depth > boundary
        })
    }
    fn deck_ground(&self, position: [f32; 3]) -> Option<f32> {
        // Pinned transport::ground_deck_riders uses the body mask, including
        // the current GO overlay, from 2.5 yd above to 4 yd below the seat.
        let origin = menilla_assets::wow_to_myth(position) + myth::prelude::Vec3::Y * 2.5;
        self.ground.as_ref()?.cast_down(origin, 6.5)
    }
    fn ground(&self, r: &GroundRequest) -> Option<f32> {
        let p = self.local(r.position);
        let xz = [p.x, p.z];
        let previous = self.grounded.borrow().get(&r.guid).copied();
        let seat = previous
            .filter(|c| c.written == p.y)
            .map_or(p.y, |c| c.seat);
        let flags = r.flags
            & (f::HOVER | f::WATER_WALKING | f::ROOT | f::SAFE_FALL | f::WALK_MODE | f::SWIMMING);
        if let Some(c) =
            previous.filter(|c| c.hit && c.xz == xz && c.written == p.y && c.flags == flags)
        {
            return Some(c.written + self.geometry.liquids.origin()[1]);
        }
        let water = (flags & f::WATER_WALKING != 0)
            .then(|| self.surface(r.guid, p, self.height(r)))
            .flatten();
        let hover = flags & f::HOVER != 0;
        let continuing = previous.filter(|c| r.spline.is_some() && c.path == r.spline);
        let (written, hit) = if let Some(c) = continuing {
            let half = Vec3::Y * (mover::CAPSULE_HEIGHT * 0.5);
            let from = Vec3::new(c.xz[0], c.written, c.xz[1]) + half;
            let velocity = Vec3::new(xz[0] - c.xz[0], 0., xz[1] - c.xz[1]);
            let g = mover::grounded_step(
                &self.body,
                &self.capsule,
                from,
                velocity,
                Duration::from_secs(1),
                mover::Support {
                    rise: 2.,
                    offset: if hover { mover::HOVER_HEIGHT } else { 0. },
                    water,
                    steep: false,
                },
            );
            (
                if g.unsupported.is_some() {
                    seat
                } else {
                    g.center.y - half.y
                },
                g.ground.is_some(),
            )
        } else {
            // Exact source body-ray audience, 1/36 yd up and four yards down.
            // SourceGroundQuery includes authored M2 physical hulls supplied by
            // WorldView, not camera faces or opaque render triangles.
            let origin = self.geometry.liquids.origin();
            let at = myth::prelude::Vec3::new(
                p.x + origin[0],
                seat + origin[1] + 1. / 36.,
                p.z + origin[2],
            );
            let floor = self
                .ground
                .as_ref()
                .and_then(|ground| ground.cast_down(at, 4. + 1. / 36.))
                .map(|z| z - origin[1]);
            let mut y = floor.unwrap_or(seat);
            if let Some(w) = water {
                y = y.max(w);
            }
            if hover {
                y = (y + mover::HOVER_HEIGHT).min(seat);
            }
            (y, floor.is_some())
        };
        self.grounded.borrow_mut().insert(
            r.guid,
            GroundMemo {
                xz,
                seat,
                written,
                hit,
                flags,
                path: r.spline,
            },
        );
        Some(written + self.geometry.liquids.origin()[1])
    }
}

#[cfg(test)]
mod retirement_tests {
    use super::*;

    fn hit(world: &BodyMotionWorld) -> menilla_movement::collision::BodyHit {
        world
            .body_world()
            .cast_mover(
                &Capsule::player(),
                Vec3::new(0., 5., 0.),
                Vec3::NEG_Y * 5.,
                0.02,
            )
            .expect("actual authored floor remains queryable")
    }

    #[test]
    fn deck_ground_uses_one_sided_body_faces_within_the_source_window() {
        use myth::prelude::Vec3;

        let face = |height| {
            [
                Vec3::new(0., height, 0.),
                Vec3::new(0., height, 1.),
                Vec3::new(1., height, 0.),
            ]
        };
        let [a, b, c] = face(6.);
        let mut world = BodyMotionWorld::test_geometry(BodyGeometry::default());
        world.ground = Some(SourceGroundQuery::with_body_overlay(
            Arc::new(SourceGroundQuery::new(Arc::default())),
            &[face(4.), [a, c, b], face(10.)],
        ));
        assert_eq!(world.deck_ground([-0.25, -0.25, 5.]), Some(4.));
        assert_eq!(world.deck_ground([-0.25, -0.25, 12.]), Some(10.));
        assert_eq!(world.deck_ground([-0.25, -0.25, 14.125]), None);
        assert_eq!(world.deck_ground([-2., -2., 5.]), None);
    }

    #[test]
    fn retiring_old_snapshot_keeps_current_queries_and_releases_shared_data_on_receiver() {
        let mut previous = BodyMotionWorld::test_geometry(BodyGeometry::flat_floor(4.));
        previous.ground = Some(Arc::new(SourceGroundQuery::new(Arc::default())));
        previous.grounded.get_mut().insert(
            17,
            GroundMemo {
                xz: [0.; 2],
                seat: 0.,
                written: 0.,
                hit: true,
                flags: 0,
                path: None,
            },
        );
        let retained = previous.detached_queries(17);
        assert!(previous.grounded.borrow().is_empty());
        assert!(retained.grounded.borrow().contains_key(&17));
        let geometry = Arc::downgrade(&previous.geometry);
        let body = Arc::downgrade(&previous.body);
        let ground = Arc::downgrade(previous.ground.as_ref().unwrap());
        let previous_hit = hit(&previous);

        let mut raised = BodyGeometry::flat_floor(4.);
        for mesh in &mut raised.meshes {
            if let menilla_movement::BodyShape::Triangles(faces) = &mut mesh.shape {
                for point in Arc::make_mut(faces).iter_mut().flatten() {
                    point[1] += 2.;
                }
            }
        }
        let current = BodyMotionWorld::test_geometry(raised);
        let current_hit = hit(&current);
        assert!(current_hit.distance < previous_hit.distance - 1.9);
        assert!(current.grounded.borrow().is_empty());

        // Replacing the foreground owner does not invalidate a still-live
        // retired Entity's old snapshot, nor delay the current floor's effect.
        let data = previous.into_retired_query_data();
        std::thread::spawn(move || drop(data)).join().unwrap();
        assert!(
            geometry.upgrade().is_some() && body.upgrade().is_some() && ground.upgrade().is_some()
        );
        assert_eq!(hit(&retained).distance, previous_hit.distance);
        assert_eq!(hit(&current).distance, current_hit.distance);
        assert!(retained.grounded.borrow().contains_key(&17));

        let data = retained.into_retired_query_data();
        std::thread::spawn(move || drop(data)).join().unwrap();
        assert!(
            geometry.upgrade().is_none() && body.upgrade().is_none() && ground.upgrade().is_none()
        );
        assert_eq!(hit(&current).distance, current_hit.distance);
    }
}
