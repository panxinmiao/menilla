//! Read-only video CVar snapshot and source world-console options, benilla 03b99f4.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::environment::ffx::FfxSwitches;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceWorldOptions {
    pub particulates: bool,
    pub water_ripples: i32,
}
impl Default for SourceWorldOptions {
    fn default() -> Self {
        Self {
            particulates: true,
            water_ripples: 1,
        }
    }
}
impl SourceWorldOptions {
    /// These are commands (`world_console.rs`), not invented CVars. Invalid
    /// ripple integers retain the old value, while particulates toggles its bit.
    #[cfg(any(feature = "ui", feature = "audio"))]
    pub fn console(&mut self, line: &str) -> bool {
        if line.contains(';') {
            return false;
        }
        let line = line.trim_start();
        let (name, args) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        if name.eq_ignore_ascii_case("waterParticulates") {
            self.particulates = !self.particulates;
        } else if name.eq_ignore_ascii_case("waterRipples") {
            if let Some(value) = benilla_ui::script::scanf_d(args) {
                self.water_ripples = value;
            }
        } else {
            return false;
        }
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceEnvironmentConfig {
    pub weather_density: u8,
    pub particulates: bool,
    pub water_ripples: i32,
    pub ffx: FfxSwitches,
    pub farclip: f32,
}
impl Default for SourceEnvironmentConfig {
    fn default() -> Self {
        Self {
            weather_density: 3,
            particulates: true,
            water_ripples: 1,
            ffx: FfxSwitches::default(),
            farclip: 350.,
        }
    }
}
impl SourceEnvironmentConfig {
    pub fn diagnostics(self) -> serde_json::Value {
        serde_json::json!({"weather_density":self.weather_density,"particulates":self.particulates,
            "water_ripples":self.water_ripples,"farclip":self.farclip,
            "ffx":self.ffx.master,"ffx_glow":self.ffx.glow,"ffx_death":self.ffx.death})
    }
    #[cfg(any(feature = "ui", feature = "audio"))]
    pub fn read(script: &benilla_ui::script::UiScript, world: SourceWorldOptions) -> Self {
        let num = |name, default| {
            script
                .cvar(name)
                .map(|v| benilla_ui::script::record_float(&v))
                .unwrap_or(default)
        };
        let enabled = |name| script.cvar_int(name).is_none_or(|v| v != 0);
        Self {
            weather_density: num("weatherDensity", 3.).trunc().clamp(0., 3.) as u8,
            particulates: world.particulates,
            water_ripples: world.water_ripples,
            ffx: FfxSwitches {
                master: enabled("ffx"),
                glow: enabled("ffxGlow"),
                death: enabled("ffxDeath"),
            },
            farclip: num("farclip", 350.).clamp(177., 777.),
        }
    }
}

#[cfg(all(test, feature = "ui"))]
mod tests {
    use super::*;
    use crate::ui::{UiHost, ViewerHost};
    #[test]
    fn cvars_and_real_world_console_commands_change_one_snapshot_without_taking_writes() {
        let mut script = benilla_ui::script::UiScript::new().unwrap();
        let mut host = ViewerHost::default();
        script.register_cvars([
            ("farclip", "350"),
            ("weatherDensity", "2"),
            ("ffxGlow", "1"),
        ]);
        script.hosted(&mut host,|s|s.run("SetCVar('farclip',900); SetCVar('weatherDensity',1); SetCVar('ffxGlow',0); ConsoleExec('waterParticulates'); ConsoleExec('waterRipples -3'); ConsoleExec('waterRipples invalid')")).unwrap();
        let config = SourceEnvironmentConfig::read(&script, host.source_state().world);
        assert_eq!(config.farclip, 777.);
        assert_eq!(config.weather_density, 1);
        assert!(!config.ffx.glow);
        assert!(!config.particulates);
        assert_eq!(config.water_ripples, -3);
        assert_eq!(script.take_cvar_changes().len(), 3);
    }
}
