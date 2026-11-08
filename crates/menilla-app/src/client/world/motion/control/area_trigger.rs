//! Pinned631 area_trigger: the client reports volume entry; the server decides its action.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::*;
use benilla_formats::{AreaTriggerCatalog, AreaTriggerRow};

/// Source current-trigger pointer (0xc4d73c), including the map owning the row.
#[derive(Default)]
pub(super) struct InsideTrigger(Option<(u32, u32)>);
impl InsideTrigger {
    fn step(&mut self, rows: &[AreaTriggerRow], map: u32, position: [f32; 3]) -> Option<u32> {
        if let Some((latched_map, id)) = self.0 {
            if latched_map == map
                && rows
                    .iter()
                    .find(|row| row.id == id)
                    .is_some_and(|row| row.contains(position))
            {
                return None;
            }
            self.0 = None;
        }
        // File order resolves overlapping volumes (0x5e2110).
        let entered = rows.iter().find(|row| row.contains(position))?;
        self.0 = Some((map, entered.id));
        Some(entered.id)
    }
}

impl SelfController {
    pub(crate) fn check_area_triggers(
        &mut self,
        catalog: &AreaTriggerCatalog,
        objects: &ObjectWorld,
        sender: &Sender<ClientCommand>,
    ) {
        let Some(map) = self.map_id else { return };
        self.check_area_rows(catalog.on_map(map), map, objects, sender);
    }
    fn check_area_rows(
        &mut self,
        rows: &[AreaTriggerRow],
        map: u32,
        objects: &ObjectWorld,
        sender: &Sender<ClientCommand>,
    ) {
        // 0x5e214f/0x5e215e: an active mover and a living own player are required.
        if !self.active
            || !self
                .self_guid
                .and_then(|g| objects.object(g))
                .is_some_and(|r| !r.fields.unit_is_dead())
        {
            return;
        }
        let Some(pose) = self.body(objects).and_then(|(_, r)| r.pose()) else {
            return;
        };
        let Some(trigger_id) = self.inside_trigger.step(rows, map, pose.position) else {
            return;
        };
        let wire_pose = self.wire_pose(pose);
        // 0x5e221e then 0x5e225d: relocation reaches the server before the trigger claim.
        let fall_time = self.fall_time();
        wire::send_heartbeat(sender, &mut self.wire, wire_pose, fall_time, self.last_now);
        let _ = sender.send(ClientCommand::AreaTrigger { trigger_id });
        log::info!(
            "area_trigger: entered {trigger_id} on map {map} at [{:.2}, {:.2}, {:.2}]",
            pose.position[0],
            pose.position[1],
            pose.position[2]
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::setup;
    use super::*;
    fn rows() -> [AreaTriggerRow; 2] {
        [1, 2].map(|id| AreaTriggerRow {
            id,
            map_id: 0,
            position: [0.; 3],
            radius: 5.,
            box_size: [0.; 3],
            box_yaw: 0.,
        })
    }
    #[test]
    fn area_entry_sends_live_heartbeat_before_first_volume_and_latches_across_reconnect() {
        let (mut control, mut objects, sender, receiver) = setup();
        control.active = true;
        control.map_id = Some(0);
        control.last_now = 12.;
        objects.relocate(
            1,
            ObjectPose {
                position: [1., 2., 3.],
                orientation: 0.7,
                pitch: 0.,
                bank: 0.,
            },
        );
        control.check_area_rows(&rows(), 0, &objects, &sender);
        assert!(matches!(
            receiver.try_recv().unwrap(),
            ClientCommand::Move {
                kind: menilla_session::MoveKind::Heartbeat,
                pos: [1., 2., 3.],
                ..
            }
        ));
        assert!(matches!(
            receiver.try_recv().unwrap(),
            ClientCommand::AreaTrigger { trigger_id: 1 }
        ));
        assert_eq!(control.wire.last_heartbeat, 12.);
        control.check_area_rows(&rows(), 0, &objects, &sender);
        assert!(receiver.is_empty());
        control.reset();
        control.active = true;
        control.self_guid = Some(1);
        control.check_area_rows(&rows(), 0, &objects, &sender);
        assert!(receiver.is_empty());
        control.check_area_rows(&rows(), 1, &objects, &sender);
        assert!(matches!(
            receiver.try_recv().unwrap(),
            ClientCommand::Move { .. }
        ));
        assert!(matches!(
            receiver.try_recv().unwrap(),
            ClientCommand::AreaTrigger { trigger_id: 1 }
        ));
    }
    #[test]
    fn area_entry_ignores_inactive_or_dead_player_and_rearms_only_after_leaving() {
        let (mut control, mut objects, sender, receiver) = setup();
        control.check_area_rows(&rows(), 0, &objects, &sender);
        assert!(receiver.is_empty());
        control.active = true;
        objects.apply(&SessionEvent::ObjectValues {
            guid: 1,
            fields: benilla_protocol::ObjectFields::from_pairs(&[(22, 0)]),
        });
        control.check_area_rows(&rows(), 0, &objects, &sender);
        assert!(receiver.is_empty());
        objects.apply(&SessionEvent::ObjectValues {
            guid: 1,
            fields: benilla_protocol::ObjectFields::from_pairs(&[(22, 1)]),
        });
        control.check_area_rows(&rows(), 0, &objects, &sender);
        assert_eq!(receiver.try_iter().count(), 2);
        objects.relocate(
            1,
            ObjectPose {
                position: [20.; 3],
                orientation: 0.,
                pitch: 0.,
                bank: 0.,
            },
        );
        control.check_area_rows(&rows(), 0, &objects, &sender);
        assert!(receiver.is_empty());
        objects.relocate(
            1,
            ObjectPose {
                position: [0.; 3],
                orientation: 0.,
                pitch: 0.,
                bank: 0.,
            },
        );
        control.check_area_rows(&rows(), 0, &objects, &sender);
        assert_eq!(receiver.try_iter().count(), 2);
    }
}
