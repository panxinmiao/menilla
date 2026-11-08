//! Seat the source's one debug sink before world IO can register/send packets.
use super::state::StateStore;
use anyhow::Result;
use menilla_session::io::{install_trace_hooks, TraceHooks};
use std::path::{Path, PathBuf};

pub(super) fn install(data: &Path) -> Result<()> {
    if let Some(path) = std::env::var_os("WOW_MOVE_TRACE") {
        // Guard the whole installation, including symlinked/nonexistent paths,
        // before the source sink's first enabled() can create its file.
        StateStore::new(data, None)?.guard(&PathBuf::from(path))?;
    }
    // A caller that already installed its embedding trace keeps that owner.
    // Packet format, credential redaction and private-body filtering stay in IO.
    let _ = install_trace_hooks(TraceHooks {
        enabled: menilla_assets::trace::enabled,
        enabled_for: menilla_assets::trace::enabled_for,
        line: menilla_assets::trace::line,
    });
    Ok(())
}
