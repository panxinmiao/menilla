//! Native owner for the live deck rung after packet ingress and before motion.
use super::transport::{TransportCatalog, TransportDrive, pose_on_map};
use benilla_formats::Chain;
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};
use menilla_session::world::{ObjectWorld, motion::ObjectPose};
use myth::math::Quat;
use std::{collections::BTreeMap, time::Instant};

enum Deck {
    Lift(TransportDrive),
    Ship(Option<TransportDrive>),
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::{TransportClock, TransportPose, messages::ObjectType, wire::Vector3d};
    use std::{path::PathBuf, time::Duration};

    #[test]
    #[ignore = "requires the installed TransportAnimation.dbc"]
    fn installed_transport_lift_moves_real_clock_and_remote_rider_together() {
        let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA"));
        let mut chain = Chain::open(&data).unwrap();
        let paths = benilla_formats::load_elevator_paths(&mut chain).unwrap();
        let path = paths.entry(4170).expect("Mesa lift");
        let lowest = path
            .iter()
            .min_by(|a, b| a.pos[2].total_cmp(&b.pos[2]))
            .unwrap();
        let mut transports = Transports::load(&mut chain);
        transports.enter_map(Some(1));
        let at = Instant::now();
        let fields = ObjectFields::from_pairs(&[(2, 0x21), (3, 4170), (9, 8), (21, 11)])
            .into_created(ObjectType::GameObject);
        let lift = SessionEvent::ObjectCreate {
            guid: 9,
            kind: EntityKind::GameObject,
            display_id: None,
            position: [100., 200., 300.],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: Some(TransportClock {
                progress_ms: 0,
                arrived: Some(at),
            }),
            transport: None,
            spline: None,
            fields,
        };
        let passenger = SessionEvent::ObjectCreate {
            guid: 14,
            kind: EntityKind::Unit,
            display_id: None,
            position: [100., 200., 302.],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: Some(TransportPose {
                guid: 9,
                pos: Vector3d {
                    x: 1.,
                    y: 0.,
                    z: 2.,
                },
                orientation: 0.25,
            }),
            spline: None,
            fields: ObjectFields::from_pairs(&[(2, 9)]).into_created(ObjectType::Unit),
        };
        let mut objects = ObjectWorld::default();
        for event in [&lift, &passenger] {
            objects.apply_at(event, at, None).unwrap();
            transports.observe(event);
        }
        let ship_path = |_: &ObjectFields| panic!("lifts do not read a ship template");
        for (clock, z) in [(0, 300.), (lowest.time_ms, 238.756)] {
            let now = at + Duration::from_millis(u64::from(clock));
            let mut projected = None;
            assert!(
                transports
                    .frame(&mut objects, &ship_path, now, |guid, pose, _| {
                        assert_eq!(guid, 9);
                        projected = Some(pose);
                        Ok(true)
                    })
                    .unwrap()
            );
            objects.advance_motion(now, Duration::ZERO, None);
            let deck = objects.object(9).unwrap().pose().unwrap();
            assert_eq!(Some(deck), projected);
            assert!((deck.position[2] - z).abs() < 0.005, "{deck:?}");
            let rider = objects.object(14).unwrap().pose().unwrap();
            assert_eq!(
                rider.position,
                [
                    deck.position[0] + 1.,
                    deck.position[1],
                    deck.position[2] + 2.
                ]
            );
            assert_eq!(rider.orientation, 0.25);
        }
        objects
            .apply_at(&SessionEvent::ObjectDestroyed(9), at, None)
            .unwrap();
        transports.destroyed(9);
        assert!(
            !transports
                .frame(&mut objects, &ship_path, at, |_, _, _| {
                    panic!("destroyed deck must not be projected")
                })
                .unwrap()
        );
    }
}

pub(super) struct Transports {
    catalog: TransportCatalog,
    map: Option<u32>,
    decks: BTreeMap<u64, Deck>,
}

impl Transports {
    pub(super) fn load(chain: &mut Chain) -> Self {
        Self {
            catalog: TransportCatalog::load(chain),
            map: None,
            decks: BTreeMap::new(),
        }
    }

    pub(super) fn enter_map(&mut self, map: Option<u32>) {
        self.map = map;
        self.decks.clear();
    }

    pub(super) fn destroyed(&mut self, guid: u64) {
        self.decks.remove(&guid);
    }

    pub(super) fn observe(&mut self, event: &SessionEvent) {
        let SessionEvent::ObjectCreate {
            guid,
            kind: EntityKind::GameObject,
            position,
            orientation,
            fields,
            transport_progress: Some(_),
            ..
        } = event
        else {
            return;
        };
        match fields.gameobject_type_id() {
            11 => {
                // A held create keeps its canonical clock, but the lift's
                // original spawn adjustment is reseeded from this block.
                self.decks.remove(guid);
                if let Some(entry) = fields.object_entry() {
                    let spawn = ObjectPose {
                        position: *position,
                        orientation: *orientation,
                        pitch: 0.,
                        bank: 0.,
                    };
                    if let Some(drive) =
                        self.catalog
                            .lift(entry, spawn, fields.gameobject_rotation())
                    {
                        self.decks.insert(*guid, Deck::Lift(drive));
                    }
                }
            }
            15 => {
                self.decks.entry(*guid).or_insert(Deck::Ship(None));
            }
            _ => {}
        }
    }

    pub(super) fn frame(
        &mut self,
        objects: &mut ObjectWorld,
        ship_path: &dyn Fn(&ObjectFields) -> Option<(u32, u32, u32)>,
        now: Instant,
        mut project: impl FnMut(u64, ObjectPose, [f32; 4]) -> anyhow::Result<bool>,
    ) -> anyhow::Result<bool> {
        let Some(map) = self.map else {
            return Ok(false);
        };
        let mut resident_deck = false;
        for (&guid, deck) in &mut self.decks {
            // Released records keep their clock and seed. Their visual
            // retirement is outside the live transport and collision lane.
            let Some(object) = objects.object(guid) else {
                continue;
            };
            let Some(anchor) = object.motion.anchor() else {
                continue;
            };
            let drive = match (deck, object.fields.gameobject_type_id()) {
                (Deck::Lift(lift), 11) => lift,
                (Deck::Ship(ship), 15) => {
                    if ship.is_none() {
                        let Some((path, speed, acceleration)) = ship_path(&object.fields) else {
                            continue;
                        };
                        *ship = self.catalog.ship(path, speed, acceleration);
                    }
                    let Some(ship) = ship else { continue };
                    ship
                }
                _ => continue,
            };
            if let Some(pose) = pose_on_map(drive.sample_at(anchor, now, map), map) {
                let rotation = Quat::from_rotation_z(pose.orientation).to_array();
                if objects.set_transport_pose_with_rotation(guid, pose, rotation) {
                    resident_deck |= project(guid, pose, rotation)?;
                }
            } else {
                objects.arm_transport(guid);
            }
        }
        Ok(resident_deck)
    }
}
