//! Actual native world/music handoff on the existing installed-map fixture.
use super::super::Client;
use crate::client::tests::Harness;
use benilla_protocol::SessionEvent;
use myth::prelude::Engine;
use std::time::Duration;

pub(crate) struct Probe {
    path: String,
    kit: u32,
    initial_starts: u64,
}
impl Probe {
    pub(crate) fn begin(
        client: &mut Client,
        engine: &mut Engine,
        harness: &Harness,
        elapsed: &mut Duration,
        step: fn(&mut Client, &mut Engine, &mut Duration),
    ) -> Self {
        let facts = client.zone_audio.diagnostics();
        assert!(
            facts["area"].as_u64().is_some_and(|area| area != 0),
            "{facts}"
        );
        let automatic = client.audio.source_zone_diagnostics();
        let track = &automatic["zone"];
        assert_eq!(track["live"].as_bool(), Some(true), "{automatic}");
        let path = track["path"].as_str().expect("actual automatic MPQ stream");
        assert!(automatic["starts"][path].as_u64().unwrap_or(0) > 0);
        let catalog =
            benilla_formats::load_sound_kit_catalog(client.world.as_mut().unwrap().chain_mut())
                .unwrap();
        let row = catalog
            .interface_sound("igMainMenuOpen")
            .expect("installed interface kit");
        let mut probe = Self {
            path: row.files[0].0.clone(),
            kit: row.id,
            initial_starts: 0,
        };
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |script| {
                script.run(&format!("PlayMusic({:?})", probe.path))
            })
            .unwrap();
        step(client, engine, elapsed);
        probe.initial_starts = client.audio.source_zone_diagnostics()["starts"][&probe.path]
            .as_u64()
            .filter(|starts| *starts > 0)
            .expect("actual Lua stream must open before its immediate playback check");
        probe.playing_immediately(client);
        // The same actual packet route must respect the held Lua override slot.
        harness
            .events
            .send(SessionEvent::PlayMusic {
                music_id: probe.kit,
            })
            .unwrap();
        step(client, engine, elapsed);
        probe.playing(client);
        assert!(client.audio.source_zone_diagnostics()["server"].is_null());
        probe
    }
    pub(crate) fn playing(&self, client: &Client) {
        self.retained(client);
    }
    fn playing_immediately(&self, client: &Client) {
        self.retained(client);
        let audio = client.audio.source_zone_diagnostics();
        assert_eq!(audio["lua"]["live"].as_bool(), Some(true), "{audio}");
    }
    fn retained(&self, client: &Client) {
        let audio = client.audio.source_zone_diagnostics();
        assert_eq!(
            audio["lua_path"].as_str(),
            Some(self.path.as_str()),
            "{audio}"
        );
        // Source sound/zone.rs retains the path across the natural-EOF restart
        // gap. This fixture's offline mixer advances media in audio.update(dt),
        // after lua_tick, so a post-step observation can see EOF until the next
        // ordinary tick reopens the loop without a new PlayMusic verb.
        // Inspect the actual held Track, without requiring perpetual playback
        // or treating a legitimate loop reopen as a cover-induced restart.
        assert_eq!(audio["lua"]["path"].as_str(), Some(self.path.as_str()), "{audio}");
        assert!(audio["lua"]["live"].as_bool().is_some(), "{audio}");
        assert!(audio["starts"][&self.path].as_u64()
            .is_some_and(|starts| starts >= self.initial_starts), "{audio}");
    }
    pub(crate) fn covered(&self, client: &Client) {
        assert!(client.cover.active);
        self.retained(client);
        let audio = client.audio.source_zone_diagnostics();
        assert!(
            audio["zone"].is_null() && audio["server"].is_null(),
            "{audio}"
        );
    }
    pub(crate) fn finish(
        &self,
        client: &mut Client,
        engine: &mut Engine,
        harness: &Harness,
        elapsed: &mut Duration,
        step: fn(&mut Client, &mut Engine, &mut Duration),
    ) {
        assert!(!client.cover.active);
        self.retained(client);
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |script| script.run("StopMusic()"))
            .unwrap();
        step(client, engine, elapsed);
        let stopped = client.audio.source_zone_diagnostics();
        assert!(
            stopped["lua"].is_null() && stopped["lua_path"].is_null(),
            "{stopped}"
        );
        let next = stopped["next_track_at"]
            .as_f64()
            .expect("actual StopMusic deadline");
        assert!((next - client.virtual_elapsed.as_secs_f64() - 6.).abs() < 0.000001);
        assert_eq!(stopped["music_intro"].as_bool(), Some(false));
        // Cover reset the world soundscape while retaining Lua. No intro EOF
        // wait or private state edit is needed to accept the real packet now.
        harness
            .events
            .send(SessionEvent::PlayMusic { music_id: self.kit })
            .unwrap();
        step(client, engine, elapsed);
        let pushed = client.audio.source_zone_diagnostics();
        assert_eq!(
            pushed["server_kit"].as_u64(),
            Some(u64::from(self.kit)),
            "{pushed}"
        );
        assert_eq!(pushed["server"]["live"].as_bool(), Some(true), "{pushed}");
        let path = pushed["server"]["path"]
            .as_str()
            .expect("actual server MPQ stream");
        assert!(pushed["starts"][path].as_u64().unwrap_or(0) > 0);
        println!(
            "NATIVE_ZONE_AUDIO {{\"facts\":{},\"automatic_after_lua\":{},\"server\":{pushed}}}",
            client.zone_audio.diagnostics(),
            stopped
        );
    }
}
