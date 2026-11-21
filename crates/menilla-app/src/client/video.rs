//! Pinned Benilla's display settings and synchronous Lua mode queries.
//!
//! The Myth window applier uses the committed settings. Resolution queries read
//! Winit's logical sizes. As in Benilla, fullscreen is borderless and the
//! desktop selects the refresh rate, so the stock refresh list stays empty.

use benilla_ui::script::{ScreenModes, ScreenResolution, UiScript};

use super::{
    cvars::{CvarChanged, Cvars},
    host::SharedState,
    state::StateStore,
    NativeSessionOptions,
};

const FALLBACK_MODES: [(u32, u32); 4] = [(800, 600), (1024, 768), (1280, 1024), (1600, 1200)];

pub(crate) fn resolution((width, height): (u32, u32)) -> ScreenResolution {
    ScreenResolution { width, height }
}

fn parse_resolution(value: &str) -> Option<ScreenResolution> {
    let (w, h) = value.split_once(['x', 'X'])?;
    let size = resolution((w.trim().parse().ok()?, h.trim().parse().ok()?));
    (size.width > 0 && size.height > 0).then_some(size)
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Overrides {
    pub size: Option<ScreenResolution>,
    pub windowed: Option<bool>,
    pub no_vsync: bool,
}

impl Overrides {
    pub(super) fn seat(&self, cvars: &mut Cvars) {
        if let Some(size) = self.size {
            cvars.own_for_session("gxResolution", Some(&size.to_string()));
        }
        if let Some(windowed) = self.windowed {
            cvars.own_for_session("gxWindow", Some(if windowed { "1" } else { "0" }));
            cvars.own_for_session("gxMaximize", Some("0"));
        }
        if self.no_vsync {
            cvars.own_for_session("gxVSync", Some("0"));
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Settings {
    pub windowed: bool,
    pub maximize: bool,
    pub size: ScreenResolution,
    pub vsync: bool,
}

impl Settings {
    fn from_registry(cvars: &Cvars) -> Self {
        Self {
            windowed: cvars.num("gxWindow").is_some_and(|v| v != 0.),
            maximize: cvars.flag("gxMaximize").unwrap_or(false),
            size: cvars
                .get("gxResolution")
                .and_then(parse_resolution)
                .unwrap_or_else(|| resolution((1600, 900))),
            vsync: cvars.flag("gxVSync").unwrap_or(true),
        }
    }

    pub fn borderless(self) -> bool {
        !self.windowed || self.maximize
    }

    fn change(&mut self, change: &CvarChanged) -> bool {
        if change.is("gxWindow") {
            self.windowed = change.num() != 0.;
        } else if change.is("gxMaximize") {
            self.maximize = change.flag();
        } else if change.is("gxVSync") {
            self.vsync = change.flag();
        } else if change.is("gxResolution") {
            if let Some(size) = parse_resolution(&change.new) {
                self.size = size;
            } else {
                log::warn!(
                    "cvar gxResolution: unparseable value '{}' ignored",
                    change.new
                );
            }
        } else {
            return false;
        }
        true
    }
}

/// Read the launch geometry before creating the Winit window, using the same
/// state path and locale defaults as the authoritative client registry.
pub(crate) fn boot_settings(options: &NativeSessionOptions) -> anyhow::Result<Settings> {
    let chain = benilla_formats::Chain::open(&options.data)?;
    let store = StateStore::new(&options.data, options.state_home.clone())?;
    let mut cvars = Cvars::for_locale(chain.locale().index());
    store.load(&mut cvars)?;
    options.video_overrides.seat(&mut cvars);
    Ok(Settings::from_registry(&cvars))
}

#[derive(Default)]
pub(crate) struct DisplayFacts {
    /// Winit mode extents converted with each monitor's own DPI.
    pub modes: Vec<ScreenResolution>,
    pub current: Option<ScreenResolution>,
    pub fullscreen_extent: Option<ScreenResolution>,
    pub api: Option<&'static str>,
}

pub(super) struct Display {
    pub settings: Settings,
    pub restart: u64,
    overrides: Overrides,
    facts: Option<DisplayFacts>,
}

impl Display {
    pub(super) fn new(cvars: &Cvars, overrides: Overrides) -> Self {
        Self {
            settings: Settings::from_registry(cvars),
            restart: 0,
            overrides,
            facts: None,
        }
    }

    pub(super) fn change(&mut self, cvars: &mut Cvars, change: &CvarChanged) -> bool {
        if cvars.is_session_owned(&change.name)
            && (change.is("gxResolution")
                || change.is("gxWindow")
                || change.is("gxMaximize")
                || change.is("gxVSync"))
        {
            self.overrides.seat(cvars);
            return true;
        }
        if change.is("gxApi") {
            if let Some(api) = self.facts.as_ref().and_then(|facts| facts.api) {
                cvars.own_for_session("gxApi", Some(api));
            }
            return true;
        }
        self.settings.change(change)
    }

    pub(super) fn modes(&self, cvars: &Cvars) -> Option<ScreenModes> {
        let facts = self.facts.as_ref()?;
        let mut offered = Vec::new();
        if cvars.flag("widescreen").unwrap_or(true) {
            offered.extend(facts.modes.iter().copied().filter(|r| {
                r.width >= 800
                    && r.height >= 600
                    && f64::from(r.width) / f64::from(r.height) >= 1.248
            }));
        }
        if offered.is_empty() {
            offered.extend(FALLBACK_MODES.map(resolution));
        }
        // The UI ABI sorts, deduplicates and inserts the actual live size.
        Some(ScreenModes {
            offered,
            current: facts.current,
        })
    }

    pub(super) fn seat_facts(&mut self, cvars: &mut Cvars, facts: DisplayFacts) {
        if let Some(api) = facts.api {
            if cvars.get("gxApi") != Some(api) {
                cvars.own_for_session("gxApi", Some(api));
            }
        }
        let shown = (!self.settings.windowed)
            .then_some(facts.fullscreen_extent)
            .flatten()
            .map(|size| size.to_string());
        if shown.is_none() || cvars.shown("gxResolution") != shown.as_deref() {
            cvars.show("gxResolution", shown.as_deref());
        }
        self.facts = Some(facts);
    }

    pub(super) fn seed_caps(&self, script: &mut UiScript) {
        if self.facts.as_ref().is_some_and(|facts| facts.api.is_some()) {
            // The stock caps describe capabilities of this presentation path.
            // The Myth source composition has a single-sample HDR intermediate
            // and fixed source samplers. It does not offer alternate formats.
            script.set_video_caps(benilla_ui::script::VideoCaps {
                pixel_shaders: true,
                vertex_shaders: true,
                ..Default::default()
            });
        }
    }
}

impl SharedState {
    pub(super) fn restart_gx(&mut self, script: &mut UiScript, runs: u32) {
        self.sync_cvars(script);
        self.cvars.commit_latched();
        self.display.restart = self.display.restart.wrapping_add(u64::from(runs));
        self.sync_cvars(script);
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::client::{tests::transport, NativeSession};

    #[test]
    #[ignore = "requires installed MPQs (MYTH_WOW_DATA); no network or display required"]
    fn installed_video_verbs_commit_and_preserve_windowed_resolution() {
        let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("MYTH_WOW_DATA"));
        let mut options = NativeSessionOptions::new(data, (1024, 768));
        options.cvars.extend(
            [
                ("gxWindow", "1"),
                ("gxMaximize", "0"),
                ("gxVSync", "1"),
                ("gxResolution", "1024x768"),
                ("widescreen", "1"),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned())),
        );
        options.display_facts = Some(DisplayFacts {
            modes: [(768, 1024), (1280, 800), (2560, 1440), (1280, 800)]
                .map(resolution)
                .to_vec(),
            current: Some(resolution((1024, 768))),
            api: Some("Vulkan"),
            ..Default::default()
        });
        let (io, _harness) = transport();
        let mut session = NativeSession::with_io(options, io).unwrap();
        // Benilla registers the Video verbs in UI_Init's FrameXML VM only.
        session.parked_glue = session.glue.take();
        session.install_world().unwrap();
        let ui = session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |script| {
                script.run(
                    r#"
                    assert(OptionsFrame ~= nil)
                    local a, b, c, d = GetScreenResolutions()
                    assert(a == "1024x768" and b == "1280x800" and c == "2560x1440" and d == nil)
                    assert(GetCurrentResolution() == 1)
                    assert(GetCVar("gxApi") == "Vulkan")
                    assert(GetRefreshRates(1) == nil)
                    SetCVar("widescreen", "0")
                    assert(GetScreenResolutions() == "800x600")
                    SetCVar("widescreen", "1")
                    SetCVar("gxVSync", "0")
                    assert(GetCVar("gxVSync") == "1")
                    SetScreenResolution(2)
                    assert(GetCVar("gxVSync") == "0")
                    assert(GetCVar("gxResolution") == "1280x800")
                    SetCVar("gxWindow", "0")
                    RestartGx()
                    assert(GetCVar("gxWindow") == "0")
                    "#,
                )
            })
            .unwrap();
        let (request, restarts) = session.display_settings();
        assert_eq!(restarts, 2);
        assert!(request.borderless());
        assert!(!request.vsync);
        assert_eq!(request.size, resolution((1280, 800)));

        session.update_display_facts(DisplayFacts {
            current: Some(resolution((1920, 1080))),
            fullscreen_extent: Some(resolution((2560, 1440))),
            ..Default::default()
        });
        assert_eq!(session.cvar("gxResolution").as_deref(), Some("2560x1440"));
        assert_eq!(session.display_settings().0.size, resolution((1280, 800)));
        assert_eq!(
            session
                .shared
                .borrow()
                .cvars
                .compose()
                .get("gxResolution")
                .map(String::as_str),
            Some("1280x800")
        );
        let ui = session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |script| {
                script.run("SetCVar('gxWindow', 1); RestartGx()")
            })
            .unwrap();
        session.update_display_facts(DisplayFacts {
            current: Some(resolution((1280, 800))),
            ..Default::default()
        });
        assert_eq!(session.cvar("gxResolution").as_deref(), Some("1280x800"));
        assert!(!session.display_settings().0.borderless());
    }
}
