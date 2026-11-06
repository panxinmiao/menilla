//! One host-owned trace sink and clock, shared with the rest of the client.
use std::sync::OnceLock;

/// Install the application's existing trace functions before [`super::spawn_net`].
/// Packet formatting and secret redaction remain in this crate; the host owns the
/// destination and tag policy. With no hooks installed, tracing is disabled.
#[derive(Clone, Copy, Debug)]
pub struct TraceHooks {
    pub enabled: fn() -> bool,
    pub enabled_for: fn(&str) -> bool,
    pub line: fn(&str, &str),
}

static HOOKS: OnceLock<TraceHooks> = OnceLock::new();

/// Seat one process trace without creating a second file or changing its clock.
pub fn install_trace_hooks(hooks: TraceHooks) -> Result<(), TraceHooks> {
    HOOKS.set(hooks)
}

pub(super) fn enabled() -> bool {
    HOOKS.get().is_some_and(|hooks| (hooks.enabled)())
}

pub(super) fn enabled_for(tag: &str) -> bool {
    HOOKS.get().is_some_and(|hooks| (hooks.enabled_for)(tag))
}

pub(super) fn line(tag: &str, message: &str) {
    if let Some(hooks) = HOOKS.get() {
        (hooks.line)(tag, message);
    }
}
