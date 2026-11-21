//! Consume the same published body claim as source lighting/visibility.
use super::*;
impl WorldRooms {
    pub fn unit_water_depth(&self, root: Option<NodeHandle>, absolute_feet: Vec3) -> Option<f32> {
        self.prepared
            .as_ref()?
            .sample_unit_water_depth(absolute_feet, root.and_then(|r| self.body_claim(r)))
    }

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
