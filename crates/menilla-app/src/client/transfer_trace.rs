//! Opt-in transfer diagnostics contain world/renderer facts, never account or chat bodies.
use super::NativeSession;
use menilla_world::WorldView;
use std::sync::{Mutex, OnceLock};

pub(crate) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("MENILLA_TRANSFER_TRACE").is_ok_and(|value| value == "1"))
}
pub(crate) fn event(stage: &str, facts: std::fmt::Arguments<'_>) {
    if enabled() {
        eprintln!("MENILLA_TRANSFER {stage} {facts}");
    }
}
pub(crate) fn context(session: &NativeSession, world: Option<&WorldView>) -> String {
    let objects = session.objects();
    let guid = objects.self_guid();
    let allocation = guid.and_then(|g| objects.object(g)).map(|r| r.allocation);
    let entity = guid.and_then(|g| world.and_then(|w| w.client_actor_entity(g)));
    let root = guid.and_then(|g| world.and_then(|w| w.client_actor_root(g)));
    let facts = world.map(WorldView::client_load_facts);
    let pending_actor_items = world.map(WorldView::pending_client_items);
    let controller = session.controller();
    let controller = controller.borrow();
    format!("map={:?} guid={guid:?} allocation={allocation:?} entity={entity:?} root={root:?} mover={:?} settling={} world={} focus={:?} resident={} presentable={} counters={:?} pending_actor_items={pending_actor_items:?}",
        controller.map_id(), objects.mover(), controller.settling(), world.is_some(),
        facts.map(|f|f.focus_tile), facts.is_some_and(|f|f.focus_resident), facts.is_some_and(|f|f.presentable), facts.map(|f|f.counters))
}
pub(crate) fn sample(session: &NativeSession, world: Option<&WorldView>) {
    if !enabled() {
        return;
    }
    static LAST: Mutex<Option<String>> = Mutex::new(None);
    let current = context(session, world);
    // Emit only state changes; a stationary character adds no per-frame log.
    let mut last = LAST.lock().unwrap();
    if last.as_ref() != Some(&current) {
        event("BODY", format_args!("{current}"));
        *last = Some(current);
    }
}
