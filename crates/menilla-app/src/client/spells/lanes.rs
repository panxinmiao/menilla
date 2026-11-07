//! Cooldown write replay uses the client's existing packet-notice stamp clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Stamp(pub(crate) u64);
impl Stamp {
    pub(crate) fn origin() -> Self {
        Self(0)
    }
}
pub(crate) fn stamp() -> Stamp {
    Stamp(super::super::group::stamp())
}
#[derive(Clone, Copy)]
pub(crate) struct Until(Option<Stamp>);
impl Until {
    pub(crate) fn all() -> Self {
        Self(None)
    }
    pub(crate) fn through(at: u64) -> Self {
        Self(Some(Stamp(at)))
    }
    pub(crate) fn admits(self, at: Stamp) -> bool {
        self.0.is_none_or(|end| at <= end)
    }
}
