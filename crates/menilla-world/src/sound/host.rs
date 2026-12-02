//! Source sound CVar snapshots and complete listener selection; fixed benilla
//! 03b99f4 sound/mod.rs::on_cvar/update_audio_listener.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_ui::script::UiScript;
use myth::math::{Quat, Vec3};

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct SourceSoundConfig {
    pub master: f32,
    pub sfx: f32,
    pub music: f32,
    pub ambience: f32,
    pub enabled: bool,
    pub music_enabled: bool,
    pub ambience_enabled: bool,
    pub liquid_sounds: bool,
    pub background: bool,
    pub listener_at_character: bool,
    pub zone_music_no_delay: bool,
}
impl Default for SourceSoundConfig {
    fn default() -> Self {
        Self {
            master: 1.,
            sfx: 1.,
            music: 0.4,
            ambience: 0.6,
            enabled: true,
            music_enabled: true,
            ambience_enabled: true,
            liquid_sounds: true,
            background: false,
            listener_at_character: true,
            zone_music_no_delay: false,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct SoundGains {
    pub master: f32,
    pub sfx: f32,
    pub music: f32,
    pub ambience: f32,
    pub ui: f32,
}
impl Default for SoundGains {
    fn default() -> Self {
        Self {
            master: 1.,
            sfx: 1.,
            music: 1.,
            ambience: 1.,
            ui: 1.,
        }
    }
}
impl SourceSoundConfig {
    /// Read-only: graphics, camera and script hosts retain every queued write.
    pub fn read(script: &UiScript) -> Self {
        let default = Self::default();
        let volume = |name, fallback| {
            script
                .cvar(name)
                .map(|v| benilla_ui::script::record_float(&v))
                .unwrap_or(fallback)
                .clamp(0., 1.)
        };
        let flag = |name, fallback| {
            script
                .cvar(name)
                .map_or(fallback, |v| benilla_ui::script::record_float(&v) != 0.)
        };
        Self {
            master: volume("MasterVolume", default.master),
            sfx: volume("SoundVolume", default.sfx),
            music: volume("MusicVolume", default.music),
            ambience: volume("AmbienceVolume", default.ambience),
            enabled: flag("MasterSoundEffects", true),
            music_enabled: flag("EnableMusic", true),
            ambience_enabled: flag("EnableAmbience", true),
            liquid_sounds: flag("MapWaterSounds", true),
            background: flag("Sound_EnableSoundWhenGameIsInBG", false),
            listener_at_character: flag("SoundListenerAtCharacter", true),
            zone_music_no_delay: flag("SoundZoneMusicNoDelay", false),
        }
    }
    /// Product preferences are explicit extra gains, not another source CVar store.
    /// An inactive window mutes without pausing playback cursors, as source does.
    pub fn gains(self, product: SoundGains, focused: bool) -> SoundGains {
        SoundGains {
            master: if focused || self.background {
                self.master * product.master
            } else {
                0.
            },
            sfx: if self.enabled {
                self.sfx * product.sfx
            } else {
                0.
            },
            ui: if self.enabled {
                self.sfx * product.ui
            } else {
                0.
            },
            music: if self.enabled && self.music_enabled {
                self.music * product.music
            } else {
                0.
            },
            ambience: if self.enabled && self.ambience_enabled {
                self.ambience * product.ambience
            } else {
                0.
            },
        }
    }
    pub fn listener(
        self,
        character: Option<CharacterListener>,
        camera: ListenerPose,
        cinematic: bool,
    ) -> ListenerPose {
        if self.listener_at_character && !cinematic {
            if let Some(body) = character.filter(|c| c.active && !c.detached) {
                return ListenerPose {
                    position: body.feet + Vec3::Y * body.height.unwrap_or(1.8),
                    rotation: Quat::from_rotation_y(body.facing),
                };
            }
        }
        camera
    }
}
#[derive(Clone, Copy, Debug)]
pub struct CharacterListener {
    pub feet: Vec3,
    pub facing: f32,
    pub height: Option<f32>,
    pub active: bool,
    pub detached: bool,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListenerPose {
    pub position: Vec3,
    pub rotation: Quat,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn character_and_camera_listener_are_complete_poses_and_focus_is_output_mute() {
        let camera = ListenerPose {
            position: Vec3::new(10., 3., 4.),
            rotation: Quat::from_rotation_y(2.),
        };
        let body = CharacterListener {
            feet: Vec3::new(1., 2., 3.),
            facing: 0.5,
            height: Some(2.2),
            active: true,
            detached: false,
        };
        let config = SourceSoundConfig::default();
        let listener = config.listener(Some(body), camera, false);
        assert_eq!(listener.position, Vec3::new(1., 4.2, 3.));
        assert_eq!(listener.rotation, Quat::from_rotation_y(0.5));
        assert_eq!(config.listener(Some(body), camera, true), camera);
        assert_eq!(
            SourceSoundConfig {
                listener_at_character: false,
                ..config
            }
            .listener(Some(body), camera, false),
            camera
        );
        let gains = config.gains(SoundGains::default(), false);
        assert_eq!(gains.master, 0.);
        assert_eq!(gains.music, 0.4);
        assert_eq!(
            SourceSoundConfig {
                background: true,
                ..config
            }
            .gains(SoundGains::default(), false)
            .master,
            1.
        );
    }
    #[test]
    fn lua_sound_config_changes_apply_without_stealing_the_cvar_queue() {
        let mut script = UiScript::new().unwrap();
        script.register_cvars([
            ("MasterVolume", "1"),
            ("EnableMusic", "1"),
            ("SoundListenerAtCharacter", "1"),
            ("SoundZoneMusicNoDelay", "0"),
        ]);
        script.run("SetCVar('MasterVolume', 0.25); SetCVar('EnableMusic', 0); SetCVar('SoundListenerAtCharacter', 0); SetCVar('SoundZoneMusicNoDelay', 1)").unwrap();
        let config = SourceSoundConfig::read(&script);
        let gains = config.gains(
            SoundGains {
                master: 0.5,
                ..Default::default()
            },
            true,
        );
        assert_eq!(gains.master, 0.125);
        assert_eq!(gains.music, 0.);
        assert!(!config.listener_at_character);
        assert!(config.zone_music_no_delay);
        assert_eq!(script.take_cvar_changes().len(), 4);
    }
}
