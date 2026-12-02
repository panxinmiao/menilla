//! Loose profile AddOn media through the stock VM and native renderer and mixer.
use super::*;

struct Profile(PathBuf);

impl Profile {
    fn new() -> Self {
        let home = std::env::temp_dir().join(format!(
            "menilla-addon-media-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir(&home).unwrap();
        Self(home)
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) {
        let path = self.0.join("AddOns").join("MediaProbe").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "requires installed resources, headless GPU, and WOW_NOSOUND=1"]
fn installed_profile_addon_media_reaches_texture_font_and_mixer() {
    assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
    let profile = Profile::new();
    profile.write("MediaProbe.toc", "## Interface: 11200\nProbe.lua\n");
    profile.write(
        "Probe.lua",
        r#"
        local assets = "interface\\ADDONS\\MEDIAPROBE\\media\\"
        local frame = CreateFrame("Frame", "MenillaMediaProbe", UIParent)
        frame:SetFrameStrata("TOOLTIP")
        frame:SetPoint("TOPLEFT", UIParent, "TOPLEFT", 183, -185)
        frame:SetWidth(225)
        frame:SetHeight(96)
        local blp = frame:CreateTexture(nil, "ARTWORK")
        blp:SetPoint("TOPLEFT", frame, "TOPLEFT", 0, 0)
        blp:SetWidth(48)
        blp:SetHeight(48)
        assert(blp:SetTexture(assets .. "One"))
        local tga = frame:CreateTexture(nil, "ARTWORK")
        tga:SetPoint("TOPLEFT", frame, "TOPLEFT", 52, 0)
        tga:SetWidth(48)
        tga:SetHeight(48)
        assert(tga:SetTexture(assets .. "Two.TGA"))
        local label = frame:CreateFontString("MenillaMediaFont", "OVERLAY")
        label:SetPoint("TOPLEFT", frame, "TOPLEFT", 0, -50)
        assert(label:SetFont(assets .. "Face.ttf", 28, "OUTLINE"))
        label:SetText("Media 86")
        frame:Show()
        "#,
    );
    profile.write("Media/One.BLP", blp([247, 19, 217]));
    profile.write("Media/Two.BLP", blp([33, 31, 253]));
    profile.write("Media/Two.tga", tga([13, 239, 219]));
    profile.write("Media/Pulse.wav", wav());
    // As in the pinned Benilla font fixture, copy a face only into the temporary profile.
    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("installed resources"));
    let chain = benilla_formats::Chain::open(&data).unwrap();
    profile.write("Media/Face.TTF", chain.read(r"Fonts\MORPHEUS.TTF").unwrap());

    let (mut client, mut engine, mut elapsed, _, _) = transfer_fixture_with_state(
        Destination {
            map: 0,
            position: [-8949.95, -132.493, 83.5312],
            orientation: 0.,
            label: "profile AddOn media",
        },
        Some(profile.0.clone()),
    );
    {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |script| {
                script.run(
                    r#"
                assert(IsAddOnLoaded("MediaProbe"))
                assert(MenillaMediaFont:GetStringWidth() > 0)
                PlaySoundFile("Sound\\Interface\\MissingMediaProbe.wav")
                PlaySoundFile("Interface\\AddOns\\MediaProbe\\Media\\Missing.wav")
                PlaySoundFile("Interface\\AddOns\\MediaProbe\\Media\\Pulse.wav")
                PlayMusic("INTERFACE\\Addons\\MEDIAprobe\\MEDIA\\PULSE.WAV")
                "#,
                )
            })
            .unwrap();
    }
    step(&mut client, &mut engine, &mut elapsed);
    let ui = client.session.world_ui.as_ref().unwrap();
    assert!(
        ui.font_atlas.stats()["faces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|face| {
                face.as_str().is_some_and(|path| {
                    path.eq_ignore_ascii_case(r"Interface\AddOns\MediaProbe\Media\Face.ttf")
                })
            }),
        "the loose TTF registers a face rather than using stock fallback"
    );
    let pixels = engine.renderer.readback_pixels().unwrap();
    assert!(
        pixels
            .chunks_exact(4)
            .any(|p| p[0] > 220 && p[1] < 40 && p[2] > 180),
        "implicit BLP reaches GPU pixels"
    );
    assert!(
        pixels
            .chunks_exact(4)
            .any(|p| p[0] < 35 && p[1] > 200 && p[2] > 185),
        "explicit TGA wins over same-stem BLP in GPU pixels"
    );
    assert!(
        client
            .audio
            .source_observed_channels()
            .iter()
            .any(|row| row.1 == 3),
        "PlaySoundFile opens the add-on sample in its existing source channel"
    );
    assert_eq!(
        client.audio.source_zone_diagnostics()["lua"]["live"],
        true,
        "PlayMusic opens the streaming file from the same profile"
    );
    let pcm = client.audio.capture_model_pcm(4000).unwrap();
    assert!(
        pcm.iter().flatten().any(|sample| sample.abs() > 0.01),
        "the decoded add-on audio contributes PCM"
    );
}

#[test]
#[ignore = "requires installed read-only MPQs and WOW_NOSOUND=1; isolated UI sound PCM"]
fn installed_sound_kit_and_file_honor_loose_replacements() {
    use benilla_ui::script::SoundRequest;
    assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("installed resources"));
    let profile = Profile::new();
    let overlay = profile.0.join("Data");
    let archives_only = profile.0.join("unmodified/Data");
    std::fs::create_dir_all(&archives_only).unwrap();
    let mut chain = benilla_formats::Chain::open(&data).unwrap();
    let catalog = benilla_formats::load_sound_kit_catalog(&mut chain).unwrap();
    let coin = catalog.interface_sound("LOOTWINDOWCOINSOUND").unwrap();
    let mut muted = wav();
    muted[44..].fill(0);
    // A player can replace an individual effect with a silent WAV under Data.
    for (file, _) in &coin.files {
        let path = overlay.join(file.replace('\\', "/").to_ascii_lowercase());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, &muted).unwrap();
    }
    for (install, expect_sound) in [(&archives_only, true), (&overlay, false)] {
        let mut audio = crate::sound::ViewerAudio::from_chain_at(
            benilla_formats::Chain::open(&data).unwrap(),
            install,
        )
        .unwrap();
        for request in [
            SoundRequest::KitName(coin.name.clone()),
            SoundRequest::File(coin.files[0].0.clone()),
        ] {
            assert!(audio.play_request(request).unwrap().is_some());
            let pcm = audio
                .capture_model_pcm(audio.status().sample_rate as usize)
                .unwrap();
            let peak = pcm
                .iter()
                .flatten()
                .copied()
                .map(f32::abs)
                .fold(0., f32::max);
            assert_eq!(
                peak > 0.01,
                expect_sound,
                "coin PCM peak {peak} in {install:?}"
            );
            audio.update(0.);
        }
    }
}

fn blp(rgb: [u8; 3]) -> Vec<u8> {
    const SIZE: u32 = 16;
    let mut bytes = vec![0; 148 + 1024 + (SIZE * SIZE) as usize];
    bytes[..4].copy_from_slice(b"BLP2");
    bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
    bytes[8] = 1; // Palette BLP2.
    bytes[12..16].copy_from_slice(&SIZE.to_le_bytes());
    bytes[16..20].copy_from_slice(&SIZE.to_le_bytes());
    bytes[20..24].copy_from_slice(&1172u32.to_le_bytes());
    bytes[84..88].copy_from_slice(&(SIZE * SIZE).to_le_bytes());
    bytes[148..151].copy_from_slice(&[rgb[2], rgb[1], rgb[0]]);
    bytes
}

fn tga(rgb: [u8; 3]) -> Vec<u8> {
    let mut bytes = vec![0; 18];
    bytes[2] = 2; // Uncompressed RGB.
    bytes[12..14].copy_from_slice(&16u16.to_le_bytes());
    bytes[14..16].copy_from_slice(&16u16.to_le_bytes());
    bytes[16] = 32;
    bytes[17] = 0x28;
    bytes.extend([rgb[2], rgb[1], rgb[0], 255].repeat(16 * 16));
    bytes
}

fn wav() -> Vec<u8> {
    let mut bytes = Vec::new();
    const RATE: u32 = 48000;
    const FRAMES: u32 = 24000;
    bytes.extend(b"RIFF");
    bytes.extend((36 + FRAMES * 2).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes()); // PCM.
    bytes.extend(1u16.to_le_bytes()); // Mono.
    bytes.extend(RATE.to_le_bytes());
    bytes.extend((RATE * 2).to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend((FRAMES * 2).to_le_bytes());
    for index in 0..FRAMES {
        let phase = index as f32 * 660. * std::f32::consts::TAU / RATE as f32;
        bytes.extend(((phase.sin() * 12000.) as i16).to_le_bytes());
    }
    bytes
}
