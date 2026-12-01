//! Native binding of pinned benilla-app cinematic.rs and screen_fade.rs.
use anyhow::Result;
use benilla_formats::{Chain, CinematicCatalog, CinematicPath, CinematicView};
use menilla_assets::ui::{Draw, FULL_UV};
use menilla_audio::VoiceId;
use menilla_session::ClientCommand;
use menilla_world::{presentation::actors::ClientWorldLoadFacts, WorldView};
use myth::prelude::*;
use std::time::Duration;

const FADE_SECONDS: f32 = 0.25;
const RELOAD_DISTANCE: f32 = 30.;
const SETTLE_TIMEOUT: f32 = 6.;

#[derive(Default)]
struct Fade {
    alpha: f32,
    going_black: bool,
}
impl Fade {
    fn tick(&mut self, dt: f32) {
        let step = dt / FADE_SECONDS;
        self.alpha = if self.going_black {
            (self.alpha + step).min(1.)
        } else {
            (self.alpha - step).max(0.)
        };
    }
    fn black(&self) -> bool {
        self.alpha >= 1.
    }
}

struct Playing {
    run: u64,
    index: usize,
    elapsed: Duration,
    shots: Vec<CinematicPath>,
}
impl Playing {
    fn path(&self) -> &CinematicPath {
        &self.shots[self.index]
    }
    fn view(&self) -> CinematicView {
        let ms = self
            .elapsed
            .as_millis()
            .min(u128::from(self.path().duration_ms)) as u32;
        self.path().sample(ms)
    }
}

struct Hold {
    position: Option<[f32; 3]>,
    until: f32,
}

#[derive(Default)]
pub(super) struct Edges {
    pub commands: Vec<ClientCommand>,
    pub started: bool,
    pub ended: bool,
    pub reload_body: bool,
}

pub(super) struct Cinematic {
    catalog: CinematicCatalog,
    queued: Option<u32>,
    playing: Option<Playing>,
    skip: bool,
    shot_hold: Option<Hold>,
    return_hold: Option<Hold>,
    run: u64,
    fade: Fade,
    sound: Option<((u64, usize), Option<VoiceId>)>,
}

impl Cinematic {
    pub fn new(chain: &mut Chain) -> Self {
        let catalog = benilla_formats::load_cinematics(chain).unwrap_or_else(|e| {
            log::warn!("cinematic tables: {e:#}");
            CinematicCatalog::default()
        });
        Self {
            catalog,
            queued: None,
            playing: None,
            skip: false,
            shot_hold: None,
            return_hold: None,
            run: 0,
            fade: Fade::default(),
            sound: None,
        }
    }

    /// A replaced or unreadable request still owes its completion to the server.
    pub fn trigger(&mut self, id: u32) -> bool {
        if self.catalog.shots(id).is_empty() {
            log::warn!("cinematic {id} names no playable shot");
            return true;
        }
        self.queued.replace(id).is_some()
    }

    pub fn stop(&mut self) {
        self.skip = true;
    }

    pub fn playing(&self) -> bool {
        self.playing.is_some()
    }

    pub fn blocks_zone_channels(&self) -> bool {
        self.playing() || self.queued.is_some()
    }

    pub fn has_frame_work(&self) -> bool {
        self.playing()
            || self.queued.is_some()
            || self.return_hold.is_some()
            || self.skip
            || self.fade.alpha > 0.
    }

    pub fn waits_for_residency(&self) -> bool {
        self.shot_hold.is_some() || self.return_hold.is_some()
    }

    #[cfg(test)]
    pub(super) fn narration_voice(&self) -> Option<VoiceId> {
        self.sound.as_ref().and_then(|(_, voice)| *voice)
    }

    pub fn abandon(&mut self, audio: &mut crate::sound::ViewerAudio) {
        // The leave-world sweep drops pending and playing state with no ACK.
        self.queued = None;
        self.playing = None;
        self.skip = false;
        self.shot_hold = None;
        self.return_hold = None;
        self.fade = Fade::default();
        self.sync_narration(audio);
    }

    pub fn abandon_for_ui_reload(&mut self, audio: &mut crate::sound::ViewerAudio) {
        // The world-ready packet latch outlives LeaveWorldUI's playback sweep.
        let queued = self.queued;
        self.abandon(audio);
        self.queued = queued;
    }

    fn load_shots(&self, chain: &Chain, id: u32) -> Vec<CinematicPath> {
        self.catalog
            .shots(id)
            .into_iter()
            .filter_map(|row| {
                let path = benilla_formats::camera_model_path(&row.model);
                match chain
                    .read(&path)
                    .and_then(|bytes| CinematicPath::from_m2_bytes(&bytes, row))
                {
                    Ok(path) => Some(path),
                    Err(error) => {
                        log::warn!("cinematic {id} camera {}: {error:#}", row.id);
                        None
                    }
                }
            })
            .collect()
    }

    fn arm_shot(&mut self, from: Option<[f32; 3]>, now: f32, out: &mut Edges) {
        let play = self.playing.as_mut().expect("armed cinematic shot");
        let eye = play.path().sample(0).eye;
        if far(from, Some(eye)) {
            play.elapsed = Duration::ZERO;
            self.shot_hold = Some(Hold {
                position: Some(eye),
                until: now + SETTLE_TIMEOUT,
            });
        } else {
            self.fade.going_black = false;
            out.commands.push(ClientCommand::NextCinematicCamera);
        }
    }

    pub fn frame(&mut self, chain: &Chain, frame: Frame) -> Edges {
        let Frame {
            now,
            dt,
            can_start,
            eye,
            feet,
            load,
        } = frame;
        let mut out = Edges::default();
        self.fade.tick(dt.as_secs_f32());
        if let Some(hold) = &self.return_hold {
            if now >= hold.until || resident(load, hold.position) {
                self.return_hold = None;
                self.fade.going_black = false;
            } else {
                return out;
            }
        }
        if self.skip && !self.playing() {
            self.skip = false;
            if self.queued.take().is_some() {
                out.commands.push(ClientCommand::CompleteCinematic);
                self.fade.going_black = false;
            }
            return out;
        }

        let held_shot = self.shot_hold.is_some();
        if let Some(id) = self.queued.filter(|_| can_start && !self.skip) {
            self.fade.going_black = true;
            if self.fade.black() {
                self.queued = None;
                let shots = self.load_shots(chain, id);
                if shots.is_empty() {
                    out.commands.push(ClientCommand::CompleteCinematic);
                    self.fade.going_black = self.shot_hold.is_some();
                } else {
                    out.started = !self.playing();
                    if !out.started {
                        out.commands.push(ClientCommand::CompleteCinematic);
                    }
                    self.run = self.run.wrapping_add(1);
                    self.playing = Some(Playing {
                        run: self.run,
                        index: 0,
                        elapsed: Duration::ZERO,
                        shots,
                    });
                    self.shot_hold = None;
                    self.arm_shot(eye, now, &mut out);
                    // A just-armed far shot must stream its own focus before
                    // any readiness poll reads the outgoing world's facts.
                    return out;
                }
            }
        }

        if !self.skip && held_shot {
            let released = self
                .shot_hold
                .as_ref()
                .is_some_and(|hold| now >= hold.until || resident(load, hold.position));
            if released {
                self.shot_hold = None;
                self.fade.going_black = false;
                out.commands.push(ClientCommand::NextCinematicCamera);
            }
            return out;
        }
        let Some(play) = &mut self.playing else {
            return out;
        };
        if !held_shot {
            play.elapsed += dt;
        }
        if !self.skip && play.elapsed.as_millis() < u128::from(play.path().duration_ms) {
            return out;
        }
        self.fade.going_black = true;
        if !self.fade.black() {
            return out;
        }

        // 0x48efe0: a hitch can carry through intermediate shots at black.
        let mut passed = 0usize;
        let mut ended = self.skip;
        while !ended && play.elapsed.as_millis() >= u128::from(play.path().duration_ms) {
            if play.index + 1 >= play.shots.len() {
                ended = true;
                break;
            }
            play.elapsed -= Duration::from_millis(u64::from(play.path().duration_ms));
            play.index += 1;
            passed += 1;
        }
        out.commands.extend(std::iter::repeat_n(
            ClientCommand::NextCinematicCamera,
            if ended {
                passed
            } else {
                passed.saturating_sub(1)
            },
        ));
        if ended {
            if self.skip && self.queued.take().is_some() {
                out.commands.push(ClientCommand::CompleteCinematic);
            }
            self.skip = false;
            self.playing = None;
            self.shot_hold = None;
            self.return_hold = Some(Hold {
                position: feet,
                until: now + SETTLE_TIMEOUT,
            });
            out.ended = true;
            out.reload_body = far(eye, feet);
            out.commands.push(ClientCommand::CompleteCinematic);
        } else {
            self.arm_shot(eye, now, &mut out);
        }
        out
    }

    pub fn apply_camera(&self, engine: &mut Engine, world: &mut WorldView) -> Result<()> {
        let Some(play) = &self.playing else {
            return Ok(());
        };
        let view = play.view();
        let forward = (menilla_assets::wow_to_myth(view.target)
            - menilla_assets::wow_to_myth(view.eye))
        .normalize_or_zero();
        let rotation = if forward == Vec3::ZERO {
            world.camera_pose().1
        } else {
            let base_up = if forward.cross(Vec3::Y).length_squared() < 1e-6 {
                Vec3::Z
            } else {
                Vec3::Y
            };
            let up = Quat::from_axis_angle(forward, view.roll) * base_up;
            let right = forward.cross(up).normalize();
            Quat::from_mat3(&Mat3::from_cols(right, right.cross(forward), -forward))
        };
        world.set_client_camera(engine, view.eye, rotation)?;
        world.set_client_focus(view.eye)
    }

    pub fn sync_narration(&mut self, audio: &mut crate::sound::ViewerAudio) {
        let shot = self
            .playing
            .as_ref()
            .filter(|_| self.shot_hold.is_none())
            .map(|play| ((play.run, play.index), play.path().sound_id));
        if self.sound.as_ref().map(|(owner, _)| *owner) == shot.map(|(owner, _)| owner) {
            return;
        }
        if let Some((_, Some(voice))) = self.sound.take() {
            audio.stop_cinematic_narration(voice);
        }
        if let Some((owner, kit)) = shot {
            let voice = match audio.start_cinematic_narration(kit) {
                Ok(voice) => voice,
                Err(error) => {
                    log::warn!("cinematic narration {kit}: {error:#}");
                    None
                }
            };
            self.sound = Some((owner, voice));
        }
    }

    pub fn overlay(&self, size: (u32, u32)) -> Vec<Draw> {
        let playing = self.playing();
        if !playing && self.fade.alpha <= 0. {
            return Vec::new();
        }
        let [width, height] = [size.0 as f32, size.1 as f32];
        let bar = ((height - (width * 0.5).min(height)) * 0.5)
            .min(height / 6.)
            .max(0.);
        let mut draws = Vec::with_capacity(3);
        let draw = |top, bottom, alpha| Draw {
            corners: [[0., top], [width, top], [width, bottom], [0., bottom]],
            uv: FULL_UV,
            colors: [[0., 0., 0., alpha]; 4],
            texture: 0,
            blend: benilla_ui::script::BlendMode::Blend,
            circular: false,
            desaturated: false,
            clip: [0., 0., width, height],
            circle_rect: None,
        };
        if playing && bar > 0. {
            draws.push(draw(0., bar, 1.));
            draws.push(draw(height - bar, height, 1.));
        }
        if self.fade.alpha > 0. {
            draws.push(draw(0., height, self.fade.alpha));
        }
        draws
    }
}

#[derive(Clone, Copy)]
pub(super) struct Frame {
    pub now: f32,
    pub dt: Duration,
    pub can_start: bool,
    pub eye: Option<[f32; 3]>,
    pub feet: Option<[f32; 3]>,
    pub load: Option<ClientWorldLoadFacts>,
}

fn resident(load: Option<ClientWorldLoadFacts>, position: Option<[f32; 3]>) -> bool {
    load.is_some_and(|load| {
        load.presentable
            && position.is_none_or(|at| {
                let (x, y) = benilla_formats::world_to_tile(at[0], at[1]);
                load.focus_resident
                    && load.counters[1] > 0
                    && load.focus_tile == Some((x as i32, y as i32))
            })
    })
}

fn far(a: Option<[f32; 3]>, b: Option<[f32; 3]>) -> bool {
    a.zip(b).is_some_and(|(a, b)| {
        Vec3::from(a).distance_squared(Vec3::from(b)) > RELOAD_DISTANCE * RELOAD_DISTANCE
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready_at(at: [f32; 3]) -> ClientWorldLoadFacts {
        let (x, y) = benilla_formats::world_to_tile(at[0], at[1]);
        ClientWorldLoadFacts {
            focus_tile: Some((x as i32, y as i32)),
            focus_resident: true,
            presentable: true,
            counters: [9, 9, 0, 0, 0, 0],
        }
    }

    #[test]
    fn installed_cinematic_waits_for_its_real_shot_and_returns_at_black() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = Chain::open(&data).unwrap();
        let mut cine = Cinematic::new(&mut chain);
        let dwarf = cine.load_shots(&chain, 41).pop().unwrap();
        let eye = dwarf.sample(0).eye;
        let home = [eye[0] + 2200., eye[1], eye[2]];
        assert_eq!(dwarf.sound_id, 3740);
        assert!(!cine.trigger(41));
        let mut frame = Frame {
            now: 0.,
            dt: Duration::from_millis(250),
            can_start: false,
            eye: Some(home),
            feet: Some(home),
            load: Some(ready_at(home)),
        };
        assert!(cine.frame(&chain, frame).commands.is_empty());
        assert!(cine.overlay((1024, 768)).is_empty());

        frame.can_start = true;
        frame.now = 1.;
        assert!(!cine.frame(&chain, frame).started);
        frame.now = 1.25;
        let started = cine.frame(&chain, frame);
        assert!(started.started && started.commands.is_empty());
        assert!(cine.waits_for_residency());
        assert_eq!(cine.playing.as_ref().unwrap().view().eye, eye);
        let quads = cine.overlay((1024, 768));
        assert_eq!(quads.len(), 3);
        assert_eq!(quads[0].corners[2], [1024., 128.]);
        assert_eq!(quads[2].colors[0][3], 1.);

        frame.now = 1.5;
        frame.eye = Some(eye);
        assert!(cine.frame(&chain, frame).commands.is_empty());
        assert_eq!(cine.playing.as_ref().unwrap().view().eye, eye);
        frame.load = Some(ready_at(eye));
        frame.now = 1.75;
        let ready = cine.frame(&chain, frame);
        assert!(matches!(
            ready.commands.as_slice(),
            [ClientCommand::NextCinematicCamera]
        ));
        frame.now = 2.;
        assert!(cine.frame(&chain, frame).commands.is_empty());
        assert_eq!(
            cine.playing.as_ref().unwrap().view().eye,
            dwarf.sample(250).eye
        );

        cine.stop();
        frame.now = 2.25;
        assert!(cine.frame(&chain, frame).commands.is_empty());
        frame.now = 2.5;
        let stopped = cine.frame(&chain, frame);
        assert!(stopped.ended && stopped.reload_body);
        assert!(matches!(
            stopped.commands.as_slice(),
            [ClientCommand::CompleteCinematic]
        ));
        assert!(!cine.playing());
        frame.now = 2.75;
        assert!(cine.frame(&chain, frame).commands.is_empty());
        assert!(cine.waits_for_residency());
        frame.load = Some(ready_at(home));
        frame.now = 3.;
        assert!(cine.frame(&chain, frame).commands.is_empty());
        assert!(!cine.waits_for_residency());
        frame.now = 3.25;
        cine.frame(&chain, frame);
        assert!(cine.overlay((1024, 768)).is_empty());
    }
}
