//! Original landing predictor and independent environmental packet kit pushes.
use super::spell_fx::SpellFxBindings;
use crate::client::NativeSession;
use benilla_formats::{Chain, EnvironmentalDamageTable};
use benilla_protocol::SessionEvent;
use menilla_assets::spell_visual::{self, SpellVisualStage};
use menilla_session::world::ObjectWorld;
use menilla_world::{
    WorldView,
    effects::client::{Command, RenderOwner},
};

pub(super) const HARD_LANDING_DESCENT: f32 = 13.;
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Landing {
    pub owner: RenderOwner,
    pub descent: f32,
}
#[derive(Default)]
pub(super) struct HardLandings {
    table: Option<EnvironmentalDamageTable>,
    landings: Vec<Landing>,
    packets: u64,
    predicted: u64,
}
impl HardLandings {
    pub fn new(chain: &mut Chain) -> Self {
        let table = benilla_formats::load_environmental_damage(chain)
            .map_err(|e| {
                log::warn!("EnvironmentalDamage.dbc unavailable (no environmental kits): {e:#}");
                e
            })
            .ok();
        Self {
            table,
            ..Self::default()
        }
    }
    pub fn clear(&mut self) {
        self.landings.clear();
    }
    pub fn capture(&mut self, world: &WorldView, guid: u64, descent: f32) -> bool {
        let Some(actor) = world.client_actor_live_entity(guid) else {
            return false;
        };
        let Some(owner) = actor.owner else {
            return false;
        };
        self.landings.push(Landing {
            owner: owner.at_entity(actor.entity),
            descent,
        });
        true
    }
    pub fn capture_entity(&mut self, owner: RenderOwner, descent: f32) {
        self.landings.push(Landing { owner, descent });
    }
    /// Resolve in the original packet place; the existing debt FIFO keeps its
    /// kit before any later Release/Bind for the same logical allocation.
    pub fn packet(
        &mut self,
        world: &WorldView,
        objects: &ObjectWorld,
        event: &SessionEvent,
    ) -> Option<(RenderOwner, u32)> {
        let SessionEvent::EnvironmentalDamageLog(e) = event else {
            return None;
        };
        let record = objects.object(e.victim).filter(|r| r.is_unit())?;
        let owner = menilla_world::effects::client::Owner {
            guid: e.victim,
            allocation: record.allocation,
        };
        let entity = world.client_actor_entity_for_owner(owner)?;
        let kit = self.table.as_ref()?.kit_id(e.damage_type)?;
        self.packets += 1;
        Some((owner.at_entity(entity), kit))
    }
    /// All reported landings reach the vocal reader. Only descents above 13 yd
    /// produce predictor dust; the later server packet remains independent.
    pub fn prepare(&mut self, session: &NativeSession, fx: &mut SpellFxBindings) -> Vec<Landing> {
        let landings = std::mem::take(&mut self.landings);
        for landing in &landings {
            if landing.descent > HARD_LANDING_DESCENT {
                if let Some(kit) = self.table.as_ref().and_then(|t| t.kit_id(2)) {
                    if Self::push(fx, session, landing.owner, kit, None) {
                        self.predicted += 1;
                    }
                }
            }
        }
        landings
    }
    pub fn push(
        fx: &mut SpellFxBindings,
        session: &NativeSession,
        owner: RenderOwner,
        id: u32,
        at: Option<u64>,
    ) -> bool {
        let Some(kit) = session
            .catalogs
            .spell_visuals
            .as_ref()
            .and_then(|v| spell_visual::kit_borrowed(v, id, SpellVisualStage::Cast))
        else {
            return false;
        };
        fx.queue(Command::KitPush { owner, kit, at });
        true
    }
    pub fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"queued_landings":self.landings.len(),"server_kits":self.packets,"predicted_kits":self.predicted})
    }
}
