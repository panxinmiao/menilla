//! Consume the same published body claim as source lighting/visibility.
use super::*;
impl WorldRooms {
    pub fn unit_audio_environment(
        &self,
        root: NodeHandle,
        absolute_feet: Vec3,
    ) -> Option<menilla_assets::source_wmo_portal::AudioEnvironmentFrame> {
        self.prepared
            .as_ref()?
            .sample_audio_environment(absolute_feet, self.body_claim(root))
            .ok()
    }
}
