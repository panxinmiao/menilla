//! Explicit dependency on the unported CastCore/UnitEdits owners. Unknown is not
//! a known empty precast, and a missing cancel is not a completed no-op.
use super::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PrecastFacts {
    pub(crate) ranged: bool,
    pub(crate) interrupt_flags: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CastRead {
    Known(Option<PrecastFacts>),
    Unbound,
}
pub(crate) trait AttackCast {
    fn precast(&self, unit: u64) -> CastRead;
    fn cancel_ranged_precast(&mut self, unit: u64) -> bool;
    fn cancel_queued_slot(&mut self, unit: u64) -> Option<bool>;
    fn cancel_queued_save(&mut self) -> bool;
    fn end_precast_busy(&mut self, unit: u64) -> bool;
    fn cancel_auto_repeat(&mut self, unit: u64, commands: &Sender<ClientCommand>) -> bool;
}
/// Production boundary until the real spell/cast owner is bound. The attack
/// seam emits the precise missing operation and never guesses an unknown gate.
pub(crate) struct UnboundCast;
impl AttackCast for UnboundCast {
    fn precast(&self, _: u64) -> CastRead {
        CastRead::Unbound
    }
    fn cancel_ranged_precast(&mut self, _: u64) -> bool {
        false
    }
    fn cancel_queued_slot(&mut self, _: u64) -> Option<bool> {
        None
    }
    fn cancel_queued_save(&mut self) -> bool {
        false
    }
    fn end_precast_busy(&mut self, _: u64) -> bool {
        false
    }
    fn cancel_auto_repeat(&mut self, _: u64, _: &Sender<ClientCommand>) -> bool {
        false
    }
}
