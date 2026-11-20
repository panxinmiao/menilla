//! Glue movie MP3 streams and their reports to the stock MovieFrame clock.
use benilla_ui::script::{MovieAudio, UiScript};
use menilla_audio::VoiceId;
use std::collections::BTreeMap;

use crate::sound::ViewerAudio;

#[derive(Default)]
pub(super) struct Tracks(BTreeMap<u64, VoiceId>);

impl Tracks {
    /// Called before the Glue UI tick, then consumed by the native clock it owns.
    pub(super) fn feed(
        &mut self,
        script: Option<&mut UiScript>,
        audio: &mut ViewerAudio,
        focused: bool,
    ) {
        let live = if let Some(script) =
            script.filter(|script| script.movie_playing() || !self.0.is_empty())
        {
            audio.sync_source_cvars(script, focused);
            let live = script.movie_audio_ids();
            for (&id, &voice) in &self.0 {
                if !live.contains(&id) {
                    continue;
                }
                let report = audio
                    .glue_movie_audio_seconds(voice)
                    .map_or(MovieAudio::Ended, |seconds| {
                        MovieAudio::At((seconds * 1000.) as u32)
                    });
                script.set_movie_audio(id, report);
            }
            for start in script.take_movie_audio_starts() {
                match audio.start_glue_movie_audio(start.mp3) {
                    Ok(Some(voice)) => {
                        self.0.insert(start.id, voice);
                    }
                    Ok(None) => script.set_movie_audio(start.id, MovieAudio::Failed),
                    Err(error) => {
                        log::warn!("movie audio {}: {error:#}", start.id);
                        script.set_movie_audio(start.id, MovieAudio::Failed);
                    }
                }
            }
            script.movie_audio_ids()
        } else {
            vec![]
        };
        self.0.retain(|id, voice| {
            let keep = live.contains(id);
            if !keep {
                audio.stop_glue_movie_audio(*voice);
            }
            keep
        });
    }
}
