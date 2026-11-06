//! Myth application composition. WoW parsing, Lua and FrameXML stay in their upstream crates.
#[cfg(all(feature = "native-client", not(target_arch = "wasm32")))]
pub mod client;
#[cfg(all(feature = "native-client", not(target_arch = "wasm32")))]
pub mod native;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod profiling;
pub mod sound;
pub mod ui;
#[cfg(not(target_arch = "wasm32"))]
pub mod worldview;

pub type AppExit = std::process::ExitCode;

/// The launcher build-stamp data, independent of any ECS resource trait.
#[derive(Clone, Copy, Default)]
pub struct BuildId {
    pub version: &'static str,
    pub describe: &'static str,
    pub sha: &'static str,
    pub short: &'static str,
    pub date: &'static str,
    pub profile: &'static str,
    pub project_dir: &'static str,
    pub extended: bool,
}

/// Native session client. The independent viewer calls `worldview::run` directly.
#[cfg(all(feature = "native-client", not(target_arch = "wasm32")))]
pub fn run(build: BuildId) -> AppExit {
    native::run(build)
}
