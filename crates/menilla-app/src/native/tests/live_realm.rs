//! Opt-in rendered Native client against the existing isolated VMaNGOS realm.
use super::*;
use crate::client::live_service_tests::{
    count_live_sends, isolated_live_client_options, observe_live_sends,
};
use anyhow::{ensure, Context};
use benilla_protocol::messages::opcode;
use benilla_ui::script::HeldInput;
use serde_json::{json, Value};
use std::fs;

#[path = "live_realm_travel.rs"]
mod travel;

const SIZE: (u32, u32) = (896, 560);
const WALK: [(&str, HeldInput, u16); 2] = [
    (
        "MOVEFORWARD",
        HeldInput::MoveForward,
        opcode::MSG_MOVE_START_FORWARD,
    ),
    (
        "MOVEBACKWARD",
        HeldInput::MoveBackward,
        opcode::MSG_MOVE_START_BACKWARD,
    ),
];

struct LiveRealm {
    client: Client,
    engine: Engine,
    start: Instant,
    previous: Instant,
    phase: &'static str,
    evidence: Value,
}

impl LiveRealm {
    fn frame(&mut self) -> Result<()> {
        let at = Instant::now();
        let delta = at.duration_since(self.previous);
        let dt = delta.as_secs_f32().min(0.25);
        self.previous = at;
        self.client.update(
            &mut self.engine,
            crate::client::clock::UiFrame::unpaced(at, at.duration_since(self.start), delta),
            dt,
            delta,
            true,
        )?;
        self.engine.update(dt);
        self.client.render(&mut self.engine)?;
        ensure!(
            self.client.errors.is_empty(),
            "native client reported an error"
        );
        ensure!(!self.client.exit, "client exited unexpectedly");
        for ui in [
            self.client.session.glue.as_ref(),
            self.client.session.world_ui.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            ensure!(
                ui.errors.is_empty() && ui.script.errors().is_empty(),
                "stock interface reported an error"
            );
        }
        std::thread::sleep(Duration::from_millis(10));
        Ok(())
    }

    fn wait(
        &mut self,
        phase: &'static str,
        seconds: u64,
        mut ready: impl FnMut(&mut Self) -> Result<bool>,
    ) -> Result<()> {
        self.phase = phase;
        let deadline = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < deadline {
            self.frame()?;
            if ready(self)? {
                self.evidence["last_completed"] = json!(phase);
                eprintln!("live Native phase passed: {phase}");
                return Ok(());
            }
        }
        if let Some(world) = &self.client.world {
            self.evidence["timed_out_world"] = json!({
                "phase": phase,
                "progress": format!("{:?}", world.stream_load_progress()),
                "steps": world.stream_load_stats(),
                "pose": self.client.session.objects().active_player()
                    .and_then(|guid| self.position(guid))
                    .map(|pose| pose.to_array()),
                "static_collision_revision": world.client_static_collision_revision(),
                "collision_revision": world.client_collision_revision(),
            });
        }
        anyhow::bail!("timed out at {phase}");
    }

    fn script<T: benilla_ui::mlua::FromLuaMulti>(&mut self, source: &str) -> Result<T> {
        let ui = self
            .client
            .session
            .world_ui
            .as_mut()
            .context("world UI missing")?;
        Ok(ui
            .script
            .hosted(&mut ui.host, |script| script.eval(source))?)
    }

    fn walk(&mut self, binding: &str, input: HeldInput, held: bool) -> Result<()> {
        let ui = self
            .client
            .session
            .world_ui
            .as_mut()
            .context("world UI missing")?;
        let executed = ui
            .script
            .hosted(&mut ui.host, |script| script.execute_binding(binding, held))?;
        ensure!(executed, "stock movement binding was not executed");
        ensure!(
            self.client.session.controller().borrow().held(input) == held,
            "stock binding did not reach the native movement controller"
        );
        Ok(())
    }

    fn position(&self, guid: u64) -> Option<Vec3> {
        self.client
            .session
            .objects()
            .object(guid)?
            .pose()
            .map(|pose| Vec3::from_array(pose.position))
    }

    fn ready_world(&self, guid: u64) -> bool {
        self.client.session.arrived()
            && !self.client.cover.active
            && !self.client.session.controller().borrow().settling()
            && self.client.session.objects().active_player() == Some(guid)
            && self.client.world.as_ref().is_some_and(|world| {
                world.client_presentable() && world.client_actor_root(guid).is_some()
            })
            && self
                .engine
                .renderer
                .latest_rdg_diagnostics()
                .is_some_and(|frame| frame.queue_submitted())
    }

    fn check_walk(&mut self, guid: u64) -> Result<()> {
        self.phase = "stock_walk_real_socket";
        let mut attempts = Vec::new();
        // The repeatable fixture can wake up next to a wall after a previous
        // smoke run. Prove a short stock step in either direction.
        for (binding, input, opcode) in WALK {
            let before = self.position(guid).context("entry pose missing")?;
            let starts = count_live_sends(opcode);
            let stops = count_live_sends(opcode::MSG_MOVE_STOP);
            self.walk(binding, input, true)?;
            let until = Instant::now() + Duration::from_secs(2);
            while Instant::now() < until {
                self.frame()?;
                if count_live_sends(opcode) > starts
                    && self
                        .position(guid)
                        .is_some_and(|now| (now - before).truncate().length() >= 0.5)
                {
                    break;
                }
            }
            self.walk(binding, input, false)?;
            let after = self.position(guid).context("stop pose missing")?;
            let distance = (after - before).truncate().length();
            let sent = count_live_sends(opcode) > starts;
            attempts.push(json!({"binding":binding, "sent": sent, "horizontal_distance":distance}));
            self.evidence["walk_attempts"] = json!(attempts);
            if sent && distance >= 0.5 {
                self.wait("stock_walk_release", 8, |_| {
                    Ok(count_live_sends(opcode::MSG_MOVE_STOP) > stops)
                })?;
                self.evidence["client_pose"] = json!({
                    "entry": before.to_array(),
                    "after_stop": self.position(guid).context("settled pose missing")?.to_array(),
                    "horizontal_distance": distance,
                    "binding": binding,
                });
                return Ok(());
            }
            self.frame()?;
        }
        anyhow::bail!("neither stock walking direction moved the fixture and sent a start");
    }

    fn check(&mut self, name: &str, guid: u64) -> Result<()> {
        self.wait("real_auth_and_roster", 90, |this| {
            if this.client.session.state != crate::client::ClientState::CharSelect {
                return Ok(false);
            }
            let Some(ui) = this.client.session.glue.as_mut() else {
                return Ok(false);
            };
            Ok(ui.script.hosted(&mut ui.host, |script| {
                script.eval("return GetNumCharacters() == 1")
            })?)
        })?;
        {
            let glue = self
                .client
                .session
                .glue
                .as_mut()
                .context("character select UI missing")?;
            let row: String = glue.script.hosted(&mut glue.host, |script| {
                script.eval("return GetCharacterInfo(1)")
            })?;
            ensure!(
                row == name,
                "real roster does not match the private fixture"
            );
            glue.script.hosted(&mut glue.host, |script| {
                script.run_binding("SelectCharacter(1); CharSelectEnterWorldButton:Click()")
            })?;
        }
        self.wait("rendered_world_entry", 240, |this| {
            Ok(this.ready_world(guid))
        })?;
        let pixels = self.engine.renderer.readback_pixels()?;
        ensure!(
            pixels.chunks_exact(4).any(|p| p[..3] != pixels[..3]),
            "submitted world frame has no color variation"
        );
        self.evidence["world_frame"] = json!({"dimensions": SIZE, "varies": true});

        match std::env::var("MENILLA_LIVE_TRAVEL").as_deref() {
            Ok("1") => self.check_travel(guid)?,
            Ok("hearth") => {
                ensure!(
                    self.client.session.controller().borrow().map_id() == Some(90),
                    "hearth-only replay requires the saved instance position"
                );
                self.script::<()>("SendChatMessage('.gm on','SAY')")?;
                self.check_hearth(guid)?;
            }
            _ => {}
        }

        self.phase = "stock_camera_and_move";
        self.script::<()>(
            "SetCVar('cameraViewBlendStyle','2'); SetView(3); SetCVar('ChatBubbles','1')",
        )?;
        ensure!(
            self.script::<u8>("return tonumber(GetCVar('cameraView'))")? == 2,
            "saved view did not select the actual source slot"
        );
        self.check_walk(guid)?;

        self.phase = "server_echo_bubble";
        self.script::<()>("SendChatMessage('Menilla loopback smoke', 'SAY')")?;
        self.wait("server_echo_bubble", 18, |this| {
            Ok(count_live_sends(opcode::CMSG_MESSAGECHAT) > 0
                && this.client.nameplates.shows_chat_bubble(guid)
                && this
                    .client
                    .session
                    .world_ui
                    .as_ref()
                    .is_some_and(|ui| ui.script.chat_bubble_pool_len() > 0))
        })?;
        self.script::<()>("Logout()")?;
        self.wait("real_server_logout", 65, |this| {
            Ok(
                this.client.session.state == crate::client::ClientState::CharSelect
                    && this.client.world.is_none()
                    && count_live_sends(opcode::CMSG_LOGOUT_REQUEST) > 0,
            )
        })?;
        for (opcode, name) in [
            (opcode::CMSG_AUTH_SESSION, "AUTH_SESSION"),
            (opcode::CMSG_CHAR_ENUM, "CHAR_ENUM"),
            (opcode::CMSG_PLAYER_LOGIN, "PLAYER_LOGIN"),
            (opcode::MSG_MOVE_STOP, "MOVE_STOP"),
            (opcode::CMSG_MESSAGECHAT, "MESSAGECHAT"),
            (opcode::CMSG_LOGOUT_REQUEST, "LOGOUT_REQUEST"),
        ] {
            let count = count_live_sends(opcode);
            ensure!(count > 0, "real socket write missing: {name}");
            self.evidence["world_socket_writes"][name] = json!(count);
        }
        for (name, _, opcode) in WALK {
            self.evidence["world_socket_writes"][name] = json!(count_live_sends(opcode));
        }
        Ok(())
    }
}

#[test]
#[ignore = "requires isolated P8 VMaNGOS credentials, read-only MPQs, and headless GPU; run alone"]
fn installed_native_real_realm_world_walk_chat_and_logout() -> Result<()> {
    let identity =
        PathBuf::from(std::env::var_os("MENILLA_LIVE_IDENTITY").context("MENILLA_LIVE_IDENTITY")?);
    let out =
        PathBuf::from(std::env::var_os("MENILLA_LIVE_OUTPUT").context("MENILLA_LIVE_OUTPUT")?);
    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").context("MYTH_WOW_DATA")?);
    let profile = out.join("profile");
    let report_path = out.join("realm-smoke.json");
    crate::worldview::guard_output_path(&report_path, &data)?;
    ensure!(
        !report_path.exists() && !profile.exists(),
        "use a fresh local output directory"
    );
    fs::create_dir_all(&out)?;
    let (session, name, guid) =
        isolated_live_client_options(&identity, data.clone(), profile, SIZE)?;
    observe_live_sends();
    let session = NativeSession::connect(session)?;
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(SIZE.0, SIZE.1, None))?;
    let options = Options {
        data: Some(data),
        state: None,
        host: None,
        size: Some(format!("{}x{}", SIZE.0, SIZE.1)),
        fullscreen: false,
        silent: true,
        capture: None,
        seconds: 1.,
        check: 0.,
    };
    let client = Client::with_session(&mut engine, &options, session)?;
    let now = Instant::now();
    let mut realm = LiveRealm {
        client,
        engine,
        start: now,
        previous: now,
        phase: "construct",
        evidence: json!({
            "scope": "Native client, real VMaNGOS loopback sockets, stock Lua, read-only MPQs, Vulkan",
            "auth": "127.0.0.1:37241",
            "world": "127.0.0.1:8087",
            "fixture_guid": guid,
            "injected_server_packets": false,
            "physical_input": false,
            "account_or_password_recorded": false,
        }),
    };
    let result = realm.check(&name, guid);
    if result.is_err() && realm.client.session.world_ui.is_some() {
        for (binding, input, _) in WALK {
            let _ = realm.walk(binding, input, false);
        }
        let _ = realm.script::<()>("Logout()");
        let until = Instant::now() + Duration::from_secs(25);
        while realm.client.session.world_ui.is_some() && Instant::now() < until {
            if realm.frame().is_err() {
                break;
            }
        }
    }
    let shutdown = realm.client.session.shutdown();
    realm.evidence["elapsed_seconds"] = json!(now.elapsed().as_secs_f64());
    realm.evidence["passed"] = json!(result.is_ok() && shutdown.is_ok());
    realm.evidence["last_phase"] = json!(realm.phase);
    fs::write(report_path, serde_json::to_vec_pretty(&realm.evidence)?)?;
    result?;
    shutdown
}
