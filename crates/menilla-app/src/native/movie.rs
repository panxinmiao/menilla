//! Glue movie MP3 streams and their reports to the stock MovieFrame clock.
use benilla_ui::script::{MovieAudio, UiScript};
use menilla_audio::VoiceId;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::sound::ViewerAudio;
use menilla_assets::trace;

const TRACE_TAG: &str = "movie_audio";

#[derive(Default)]
pub(super) struct Tracks {
    voices: BTreeMap<u64, VoiceId>,
    last_trace: Option<Instant>,
}

impl Tracks {
    /// Called before the Glue UI tick, then consumed by the native clock it owns.
    pub(super) fn feed(
        &mut self,
        script: Option<&mut UiScript>,
        audio: &mut ViewerAudio,
        focused: bool,
    ) {
        let live = if let Some(script) =
            script.filter(|script| script.movie_playing() || !self.voices.is_empty())
        {
            audio.sync_source_cvars(script, focused);
            let live = script.movie_audio_ids();
            for (&id, &voice) in &self.voices {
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
                        self.voices.insert(start.id, voice);
                        self.last_trace = None;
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
        self.voices.retain(|id, voice| {
            let keep = live.contains(id);
            if !keep {
                audio.stop_glue_movie_audio(*voice);
            }
            keep
        });
    }

    /// Sample after ViewerAudio has polled the current device counters.
    pub(super) fn trace_playback(&mut self, audio: &ViewerAudio, focused: bool) {
        if self.voices.is_empty() || !trace::enabled_for(TRACE_TAG) {
            return;
        }
        let now = Instant::now();
        if self
            .last_trace
            .is_some_and(|last| now.duration_since(last) < Duration::from_secs(1))
        {
            return;
        }
        self.last_trace = Some(now);
        let status = audio.status();
        let decode_errors = audio.stats().stream_decode_errors;
        for (&id, &voice) in &self.voices {
            // Compare the stream's progress with the device clock. Decoder
            // starvation may stop the former without starving the output ring.
            let seconds = audio.glue_movie_audio_seconds(voice);
            trace::line(
                TRACE_TAG,
                &format!(
                    "id={id} play_seconds={seconds:?} focused={focused} rate={} output_frames={} output_underrun_frames={} stream_errors={} decode_errors={decode_errors}",
                    status.sample_rate, status.output_frames, status.output_underrun_frames, status.stream_errors,
                ),
            );
        }
    }
}
