//! Native animation-facing facts borrowed from canonical owners, without pose writes.
use super::NativeSession;
use menilla_world::presentation::actors::ActorFacingFrame;
impl NativeSession {
    /// Reflect the actual visual phase into the existing canonical source
    /// NetEntity word, so its subsequent Kept snapshot preserves that row.
    pub(crate) fn commit_actor_displays(&self, world: &menilla_world::WorldView) {
        let mut shared = self.shared.borrow_mut();
        for (owner, display) in world.client_actor_committed_displays() {
            shared
                .objects
                .commit_source_display(owner.guid, owner.allocation, display);
        }
    }
    pub(crate) fn actor_facing_frame(&self, guid: u64) -> Option<ActorFacingFrame> {
        let shared = self.shared.borrow();
        let record = shared.objects.object(guid)?;
        let pose = record.pose()?;
        let movement = record.animation_motion();
        let active = !shared.objects.control_lost
            && shared.objects.mover().or(shared.objects.active_player()) == Some(guid);
        let controller = shared.controller.borrow();
        Some(ActorFacingFrame {
            active_mover: active,
            embodied: shared.objects.mover().or(shared.objects.active_player()) == Some(guid),
            more_audible: record
                .fields
                .object_entry()
                .and_then(|entry| shared.names.creature_record(entry))
                .is_some_and(|r| r.type_flags & super::names::type_flags::MORE_AUDIBLE != 0),
            steering: active && (controller.is_looking() || movement.flags & 0x30 != 0),
            turn_rate: record
                .motion
                .speeds()
                .map(|s| s.turn_rate)
                .filter(|r| *r > 0.)
                .unwrap_or(std::f32::consts::PI),
            pitch: pose.pitch,
            has_spline: record.motion.spline().is_some(),
            remote_facing_step: record.motion.facing_step(),
            real_dt: self.ui_frame().delta.as_secs_f32(),
            target_position_wow: record
                .fields
                .unit_target()
                .and_then(|g| shared.objects.object(g))
                .and_then(|r| r.pose())
                .map(|p| p.position),
            self_position_wow: shared
                .objects
                .active_player()
                .and_then(|g| shared.objects.object(g))
                .and_then(|r| r.pose())
                .map(|p| p.position),
            interacting: shared.interaction_guid == Some(guid),
            emote_flags: self
                .catalogs
                .emote_sounds
                .as_ref()
                .and_then(|c| c.emote_flags(record.fields.unit_emote_state())),
        })
    }
}
