//! Original MPQ samples through the silent mixer, exercising admission and PCM.
use super::*;
use myth::assets::{AssetServer, SceneManager};

fn audio() -> ViewerAudio {
    assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
    let data = benilla_formats::wow_data().expect("installed MPQ data");
    let audio = ViewerAudio::open(&data).expect("original SoundEntries and mixer");
    assert!(!audio.status().device_active);
    audio
}
fn extras(bus: u8) -> SourcePlay<'static> {
    SourcePlay {
        bus,
        dedupe_exempt: true,
        variant: Some(0),
        ..Default::default()
    }
}
fn energy(pcm: &[[f32; 2]]) -> f64 {
    pcm.iter()
        .map(|p| f64::from(p[0]).powi(2) + f64::from(p[1]).powi(2))
        .sum()
}

impl ViewerAudio {
    pub(crate) fn cached_kit_clip(&self, kit: u32) -> Option<menilla_audio::ClipId> {
        self.catalog
            .get(kit)?
            .files
            .iter()
            .find_map(|(file, _)| self.clips.get(&file.to_ascii_lowercase()).copied())
    }
}

#[test]
#[ignore = "requires installed MPQs and WOW_NOSOUND=1; real PCM across a map change"]
fn installed_sound_cache_releases_old_pcm_after_the_last_voice() {
    let mut audio = audio();
    let coin = audio.catalog.get(895).unwrap().files[0].0.clone();
    let menu = audio.catalog.interface_sound("igMainMenuOpen").unwrap().files[0]
        .0
        .clone();
    let old = audio.clip(&coin).unwrap();
    let idle = audio.clip(&menu).unwrap();
    let voice = audio.play_file(&coin).unwrap();
    audio.evict_map_clips();
    assert!(audio.engine.clip_info(idle).is_none());
    assert!(audio.engine.clip_info(old).is_some());
    assert!(audio.engine.is_playing(voice));
    let next = audio.clip(&coin).unwrap();
    assert_ne!(old, next, "next map reads the file afresh");
    assert_eq!(audio.stats().loaded_clips, 2);
    let frames = audio.status().sample_rate as usize;
    assert!(energy(&audio.capture_model_pcm(frames).unwrap()) > 0.01);
    audio.update(0.);
    assert!(audio.engine.clip_info(old).is_none());
    assert!(audio.engine.clip_info(next).is_some());
    assert_eq!(audio.stats().loaded_clips, 1);
    audio.evict_map_clips();
    assert_eq!(audio.stats().decoded_bytes, 0);
}

#[test]
#[ignore = "requires installed MPQs and WOW_NOSOUND=1; isolated coin PCM"]
fn installed_coin_uses_the_sfx_volume_and_suppresses_overlapping_playback() {
    let mut audio = audio();
    let mut script = benilla_ui::script::UiScript::new().unwrap();
    script.register_cvars([("SoundVolume", "1"), ("MasterVolume", "1")]);
    let frames = audio.status().sample_rate as usize;
    for volume in [1, 0] {
        script
            .run(&format!("SetCVar('SoundVolume','{volume}')"))
            .unwrap();
        audio.sync_source_cvars(&script, true);
        audio.capture_model_pcm(frames / 4).unwrap(); // let the volume change settle
        let before = audio.stats().played;
        audio.play_coin_sound();
        audio.play_coin_sound();
        assert_eq!(audio.stats().played, before + 1);
        let channel = audio.source_channels.channels.values().next().unwrap();
        assert_eq!(
            (channel.kit, channel.category, channel.position),
            (895, Bus::Sfx, None)
        );
        let power = energy(&audio.capture_model_pcm(frames).unwrap());
        if volume == 0 {
            assert!(power < 0.000001, "muted coin energy {power}");
        } else {
            assert!(power > 0.01, "audible coin energy {power}");
        }
        audio.update(0.);
    }
}

fn owners() -> (SourceSoundOwner, SourceSoundOwner) {
    let mut scenes = SceneManager::new(AssetServer::new());
    let a = scenes.create_scene();
    let b = scenes.create_scene();
    let entity_a = scenes.get_scene_mut(a).unwrap().create_node();
    let entity_b = scenes.get_scene_mut(b).unwrap().create_node();
    assert_eq!(
        entity_a, entity_b,
        "the same node key exists in two distinct actual scenes"
    );
    (
        SourceSoundOwner {
            scene: a,
            entity: entity_a,
        },
        SourceSoundOwner {
            scene: b,
            entity: entity_b,
        },
    )
}

#[test]
#[ignore = "requires installed MPQs and WOW_NOSOUND=1; original NPC voice"]
fn installed_greeting_opens_at_the_camera_and_pumps_at_the_audio_listener() {
    let mut audio = audio();
    let hello = 5977;
    let cutoff = audio.catalog.get(hello).unwrap().distance_cutoff;
    assert!(cutoff > 0.);
    let near = [0.; 3];
    let far = [cutoff + 1., 0., 0.];
    let speaker = owners().0;
    let start = |audio: &mut ViewerAudio, camera| {
        audio.source_play_kit(hello, Some(near), Bus::Sfx, SourcePlay {
            opening_listener: Some(camera),
            source: Some(speaker),
            latch: SourceLatch::Greeting,
            ..Default::default()
        }).unwrap()
    };
    audio.set_listener(near, [0., 0., 0., 1.]);
    assert!(start(&mut audio, far).is_none());
    audio.set_listener(far, [0., 0., 0., 1.]);
    assert!(start(&mut audio, near).is_some());
    assert!(audio.source_greeting_playing(speaker));
    audio.source_pump(|owner| (owner == speaker).then_some(near));
    assert!(!audio.source_greeting_playing(speaker));
}

#[test]
#[ignore = "requires installed MPQs and WOW_NOSOUND=1; actual bus release and silent PCM"]
fn installed_world_hold_preserves_draws_and_the_exertion_bus_reopens_only_after_real_completion() {
    let mut audio = audio();
    let kit = [143, 7080, 6923]
        .into_iter()
        .find(|&id| audio.catalog.get(id).is_some_and(|k| k.files.len() > 1))
        .expect("real multi-variation combat/emote kit");
    let rng = audio.rng;
    let played = audio.stats().played;
    audio.source_world_hold(true);
    for _ in 0..4 {
        assert!(audio
            .source_play_kit(kit, None, Bus::Sfx, SourcePlay::default())
            .unwrap()
            .is_none());
    }
    assert_eq!(
        audio.rng, rng,
        "the covered world's transient event never reaches variation selection"
    );
    assert!(!audio.remaining.contains_key(&kit));
    assert_eq!(audio.stats().played, played);
    audio.source_world_hold(false);
    let first = audio
        .source_play_kit(143, None, Bus::Sfx, extras(5))
        .unwrap()
        .expect("original sword PCM");
    assert!(
        audio
            .source_play_kit(143, None, Bus::Sfx, extras(5))
            .unwrap()
            .is_none(),
        "one world-wide exertion channel; exemption cannot bypass its bus cap"
    );
    assert!(
        audio
            .source_play_kit(143, None, Bus::Sfx, extras(0))
            .unwrap()
            .is_some(),
        "the uncapped default bus is independent of exertion"
    );
    let path = audio.catalog.get(143).unwrap().files[0]
        .0
        .to_ascii_lowercase();
    let clip = audio.engine.clip_info(audio.clips[&path]).unwrap();
    let slowest_rate = if audio.catalog.get(143).unwrap().flags
        & benilla_formats::sound_kit_flags::VARY_PITCH
        != 0
    {
        18742. / f64::from(clip.sample_rate)
    } else {
        1.
    };
    let rate = audio.status().sample_rate;
    let frames = ((clip.duration_seconds / slowest_rate + 0.1) * f64::from(rate)).ceil() as usize;
    let pcm = audio.capture_model_pcm(frames).unwrap();
    assert!(
        energy(&pcm) > 0.001,
        "the admitted original sample contributes actual PCM"
    );
    assert!(
        !audio.engine.voice_active(first),
        "the real sample ended, not a simulated source timeout"
    );
    audio.source_pump(|_| None);
    assert!(
        audio
            .source_play_kit(143, None, Bus::Sfx, extras(5))
            .unwrap()
            .is_some(),
        "the ordinary channel pump releases the completed exertion allocation"
    );
}

#[test]
#[ignore = "requires installed MPQs and WOW_NOSOUND=1; real streaming/global voice allocation"]
fn installed_global_ceiling_counts_streams_and_steals_only_a_quieter_unlatched_one_shot() {
    let mut audio = audio();
    let (a, b) = owners();
    let bytes: Arc<[u8]> = audio
        .chain
        .read(&audio.catalog.get(143).unwrap().files[0].0)
        .unwrap()
        .into();
    let stream = audio
        .engine
        .play_stream(
            PreparedStream::from_bytes(bytes).unwrap(),
            Playback {
                bus: Bus::Music,
                volume: 0.05,
                looped: true,
                ..Default::default()
            },
        )
        .expect("original MPQ waveform as a real stream");
    assert_eq!(audio.stats().active_streams, 1);
    let bark = audio
        .source_play_kit(
            143,
            None,
            Bus::Sfx,
            SourcePlay {
                source: Some(a),
                latch: SourceLatch::Voice(0),
                volume_mult: 0.05,
                ..extras(0)
            },
        )
        .unwrap()
        .unwrap();
    let object = audio
        .source_play_kit(
            143,
            Some([0.; 3]),
            Bus::Sfx,
            SourcePlay {
                source: Some(b),
                latch: SourceLatch::ObjectSound,
                volume_mult: 0.05,
                ..extras(0)
            },
        )
        .unwrap()
        .unwrap();
    let greeting = audio
        .source_play_kit(
            143,
            None,
            Bus::Sfx,
            SourcePlay {
                source: Some(a),
                latch: SourceLatch::Greeting,
                volume_mult: 0.05,
                ..extras(0)
            },
        )
        .unwrap()
        .unwrap();
    let body_loop = audio
        .source_play_kit(
            143,
            Some([0.; 3]),
            Bus::Sfx,
            SourcePlay {
                source: Some(b),
                force_loop: true,
                volume_mult: 0.05,
                ..extras(0)
            },
        )
        .unwrap()
        .unwrap();
    let mut one_shots = vec![];
    for _ in 0..7 {
        one_shots.push(
            audio
                .source_play_kit(
                    143,
                    None,
                    Bus::Sfx,
                    SourcePlay {
                        volume_mult: 0.2,
                        ..extras(0)
                    },
                )
                .unwrap()
                .expect("remaining software slot"),
        );
    }
    assert_eq!(
        audio.stats().active_voices,
        12,
        "one stream plus eleven source channels fill the source ceiling"
    );
    let louder = audio
        .source_play_kit(
            143,
            None,
            Bus::Sfx,
            SourcePlay {
                volume_mult: 0.8,
                ..extras(0)
            },
        )
        .unwrap()
        .expect("louder newcomer claims a quiet unlatched slot");
    assert_eq!(
        one_shots
            .iter()
            .filter(|&&v| !audio.engine.is_playing(v))
            .count(),
        1
    );
    for protected in [stream, bark, object, greeting, body_loop, louder] {
        assert!(
            audio.engine.is_playing(protected),
            "loops, streaming and source latches survive quiet stealing"
        );
    }
    assert_eq!(audio.source_unit_voice_state(a), Some(0));
    assert!(audio.source_object_sound_playing(b));
    let played = audio.stats().played;
    assert!(
        audio
            .source_play_kit(
                143,
                None,
                Bus::Sfx,
                SourcePlay {
                    volume_mult: 0.01,
                    ..extras(0)
                }
            )
            .unwrap()
            .is_none(),
        "a quieter thirteenth voice cannot displace a louder one"
    );
    assert_eq!(audio.stats().played, played);
    audio.source_pump(|owner| match owner {
        owner if owner == a => Some([0.; 3]),
        owner if owner == b => Some([0., 0., -1.]),
        _ => None,
    });
    assert_eq!(
        audio.source_channels.channels[&object].position,
        Some([0.; 3]),
        "a source-tagged one-shot keeps the actual point at which it fired"
    );
    assert_eq!(
        audio.source_channels.channels[&body_loop].position,
        Some([0., 0., -1.]),
        "only the source-tagged loop follows its unit's later transform"
    );
    assert!(
        energy(
            &audio
                .capture_model_pcm(audio.status().sample_rate as usize / 20)
                .unwrap()
        ) > 0.001
    );
    audio.source_stop_unit(a);
    assert_eq!(audio.source_unit_voice_state(a), None);
    assert!(
        audio.source_object_sound_playing(b),
        "an equal entity key in another scene retains its own source latch"
    );
    audio.source_stop_unit(b);
    assert!(!audio.source_object_sound_playing(b));
    assert!(audio.engine.is_playing(stream));
    audio.stop_all();
    audio
        .capture_model_pcm(audio.status().sample_rate as usize / 20)
        .unwrap();
    assert_eq!(
        audio.stats().active_voices,
        0,
        "actual de-click tails and stream handles release after stop"
    );
    assert_eq!(audio.stats().active_streams, 0);
}

#[test]
#[ignore = "requires installed MPQs and WOW_NOSOUND=1; actual emote replacement and incarnation latches"]
fn installed_emote_replacement_waits_for_success_and_stops_only_its_scene_incarnation() {
    let mut audio = audio();
    let (a, b) = owners();
    let first = audio
        .source_play_kit(
            143,
            None,
            Bus::Sfx,
            SourcePlay {
                source: Some(a),
                latch: SourceLatch::EmoteVoice,
                ..extras(0)
            },
        )
        .unwrap()
        .unwrap();
    let neighbor = audio
        .source_play_kit(
            144,
            None,
            Bus::Sfx,
            SourcePlay {
                source: Some(b),
                latch: SourceLatch::EmoteVoice,
                ..extras(0)
            },
        )
        .unwrap()
        .unwrap();
    let cutoff = audio.catalog.get(143).unwrap().distance_cutoff;
    assert!(cutoff > 0., "the shipped sword row has a positional cutoff");
    assert!(audio
        .source_play_kit(
            143,
            Some([cutoff, 0., 0.]),
            Bus::Sfx,
            SourcePlay {
                source: Some(a),
                latch: SourceLatch::EmoteVoice,
                ..extras(0)
            }
        )
        .unwrap()
        .is_none());
    assert!(
        audio.engine.is_playing(first),
        "a culled replacement leaves the original emote sounding"
    );
    let replacement = audio
        .source_play_kit(
            143,
            None,
            Bus::Sfx,
            SourcePlay {
                source: Some(a),
                latch: SourceLatch::EmoteVoice,
                ..extras(0)
            },
        )
        .unwrap()
        .unwrap();
    assert!(
        !audio.engine.is_playing(first),
        "successful open replaces the prior emote with a de-click stop"
    );
    assert!(audio.engine.is_playing(neighbor));
    assert!(audio.engine.is_playing(replacement));
    audio.source_stop_emote(a);
    assert!(!audio.engine.is_playing(replacement));
    assert!(
        audio.engine.is_playing(neighbor),
        "the adjacent scene's identical NodeHandle is independent"
    );
    assert!(
        energy(
            &audio
                .capture_model_pcm(audio.status().sample_rate as usize / 2)
                .unwrap()
        ) > 0.001
    );
}

#[test]
#[ignore = "requires installed MPQs and WOW_NOSOUND=1; PCM proves source rolloff and near-field ramp once"]
fn installed_distance_pcm_follows_inverse_factor_four_and_the_final_ten_percent_ramp_once() {
    let source = audio();
    let id = [928, 143, 7080]
        .into_iter()
        .find(|&id| {
            source.catalog.get(id).is_some_and(|kit| {
                kit.min_distance > 0.
                    && kit.distance_cutoff > kit.min_distance * 2.
                    && kit.volume > 0.
                    && !kit.files.is_empty()
            })
        })
        .expect("original death/combat kit with a complete positional range");
    let kit = source.catalog.get(id).unwrap();
    let (min, cutoff) = (kit.min_distance, kit.distance_cutoff);
    let render = |distance: f32| {
        let mut audio = audio();
        audio
            .source_play_kit(id, Some([0., 0., -distance]), Bus::Sfx, extras(0))
            .unwrap()
            .unwrap();
        let frames = audio.status().sample_rate as usize / 2;
        energy(&audio.capture_model_pcm(frames).unwrap())
    };
    let near = render(min * 0.5);
    let twice = render(min * 2.);
    let band = render(cutoff * 0.95);
    assert!(near > 0.001, "the source is actual decoded MPQ PCM");
    assert!(
        ((twice / near).sqrt() - 0.2).abs() < 0.005,
        "twice MinDistance must produce amplitude 1/5, with no second backend distance attenuation"
    );
    let expected_band = f64::from(min / (min + 4. * (cutoff * 0.95 - min)) * 0.5);
    assert!(
        ((band / near).sqrt() - expected_band).abs() < 0.005,
        "95% DistanceCutoff applies the half-amplitude near-field ramp over source inverse rolloff"
    );
}
