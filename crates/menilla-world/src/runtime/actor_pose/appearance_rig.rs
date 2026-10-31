//! CPU-only body-dependent data prepared beside the dressed model, never by UI/GPU code.
use super::*;
use menilla_assets::NativeAppearance;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct PreparedPortraitCamera {
    pub position: [f32; 3],
    pub target: [f32; 3],
    pub fov: f32,
    pub near_clip: f32,
    pub roll: f32,
}
impl From<benilla_formats::M2PortraitCamera> for PreparedPortraitCamera {
    fn from(camera: benilla_formats::M2PortraitCamera) -> Self {
        Self {
            position: camera.position,
            target: camera.target,
            fov: camera.fov,
            near_clip: camera.near_clip,
            roll: camera.roll,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct PreparedFootsteps {
    pub source_m2: String,
    pub display_id: u32,
    pub source_body: crate::runtime::source_footfall::Display,
}

/// One complete body contract. The pose, source event bones, attachments and
/// portrait camera are replaced together when the visible body changes.
pub struct PreparedAppearanceRig {
    fingerprint: String,
    key: String,
    pose: Arc<ActorPoseSource>,
    attachments: menilla_assets::source_attachments::AttachmentPoints,
    pub portrait: Option<PreparedPortraitCamera>,
    footsteps: PreparedFootsteps,
}

#[derive(Serialize, Deserialize)]
struct RigWire {
    fingerprint: String,
    key: String,
    source: String,
    cast_alias: Option<String>,
    attachments: menilla_assets::source_attachments::AttachmentPoints,
    portrait: Option<PreparedPortraitCamera>,
    footsteps: PreparedFootsteps,
}

impl PreparedAppearanceRig {
    pub fn sound_kit_ids(&self) -> Vec<u32> {
        self.pose.sound_kit_ids()
    }
    pub fn prepare_from_bytes(
        fingerprint: &str,
        appearance: &NativeAppearance,
        bytes: &[u8],
        cast_alias: Option<&str>,
        source_body: crate::runtime::source_footfall::Display,
    ) -> Result<Arc<Self>> {
        let path = appearance.model["source_m2"]
            .as_str()
            .context("appearance body source missing")?;
        let pose = if let Some(rig) = appearance.decoded.source_rig.as_deref() {
            ActorPoseSource::from_prepared_rig(path, &appearance.model, cast_alias, rig)?
        } else {
            ActorPoseSource::from_source_bytes(path, &appearance.model, cast_alias, bytes)?
        };
        let display_id = appearance.model["display_id"].as_u64().unwrap_or(0) as u32;
        let footsteps = PreparedFootsteps {
            source_m2: path.into(),
            display_id,
            source_body,
        };
        let attachments = menilla_assets::source_attachments::read(bytes, &pose.skeleton)?;
        let rig = Arc::new(Self {
            fingerprint: fingerprint.to_owned(),
            key: appearance.key.clone(),
            pose,
            attachments,
            portrait: benilla_formats::parse_m2_portrait_camera(&bytes).map(Into::into),
            footsteps,
        });
        rig.validate(appearance)?;
        Ok(rig)
    }

    pub fn validate(&self, appearance: &NativeAppearance) -> Result<()> {
        ensure!(
            self.key == appearance.key,
            "Prepared body rig belongs to another appearance"
        );
        ensure!(
            appearance.model["source_snapshot"] == self.fingerprint,
            "Prepared body rig belongs to another resource source"
        );
        ensure!(
            appearance.model["source_m2"]
                .as_str()
                .is_some_and(|source| source.eq_ignore_ascii_case(&self.pose.source)),
            "Prepared body rig source M2 differs from appearance"
        );
        ensure!(
            appearance.model["validation"]["bones"].as_u64()
                == Some(self.pose.skeleton.bones.len() as u64),
            "Prepared body rig bone count differs from decoded body"
        );
        for i in 0..self.pose.skeleton.bones.len() {
            ensure!(
                appearance
                    .decoded
                    .bones
                    .iter()
                    .any(|bone| bone.name == format!("m2_bone_{i}")),
                "Decoded appearance lacks prepared source bone {i}"
            );
        }
        Ok(())
    }

    pub fn pose(&self) -> Arc<ActorPoseSource> {
        self.pose.clone()
    }

    pub fn footsteps(&self) -> &PreparedFootsteps {
        &self.footsteps
    }

    pub fn attachment_frame(&self, scene: &Scene, root: NodeHandle, tag: u16) -> Option<Mat4> {
        menilla_assets::source_attachments::sample(scene, root, Some(&self.attachments), tag)
            .map(|frame| frame.matrix)
    }

    pub fn encode_worker(&self) -> Result<Vec<u8>> {
        menilla_assets::wire::encode(&(
            3u32,
            RigWire {
                fingerprint: self.fingerprint.clone(),
                key: self.key.clone(),
                source: self.pose.source.clone(),
                cast_alias: self.pose.clips.get("cast").and_then(|cast| {
                    self.pose
                        .clips
                        .iter()
                        .find(|(name, clip)| {
                            name.as_str() != "cast" && clip.seq_index == cast.seq_index
                        })
                        .map(|(name, _)| name.clone())
                }),
                attachments: self.attachments.clone(),
                portrait: self.portrait,
                footsteps: self.footsteps.clone(),
            },
        ))
    }

    pub fn decode_worker_with_model(
        bytes: &[u8],
        appearance: &NativeAppearance,
    ) -> Result<Arc<Self>> {
        ensure!(
            bytes.get(..4) == Some(3u32.to_le_bytes().as_slice()),
            "prepared actor wire version differs; reload the page"
        );
        let (_version, wire): (u32, RigWire) = menilla_assets::wire::decode(bytes)?;
        let rig = appearance
            .decoded
            .source_rig
            .as_deref()
            .context("canonical appearance rig missing")?;
        let pose = ActorPoseSource::from_prepared_rig(
            &wire.source,
            &appearance.model,
            wire.cast_alias.as_deref(),
            rig,
        )?;
        ensure!(
            wire.attachments
                .values()
                .all(|(index, offset)| *index < pose.skeleton.bones.len()
                    && offset.iter().all(|v| v.is_finite())),
            "prepared actor attachment is invalid"
        );
        ensure!(
            wire.footsteps.source_m2.eq_ignore_ascii_case(&wire.source),
            "prepared footsteps belong to another body"
        );
        let result = Arc::new(Self {
            fingerprint: wire.fingerprint,
            key: wire.key,
            pose,
            attachments: wire.attachments,
            portrait: wire.portrait,
            footsteps: wire.footsteps,
        });
        result.validate(appearance)?;
        Ok(result)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn scheduler_fixture() -> Arc<Self> {
        Arc::new(Self {
            fingerprint: String::new(),
            key: String::new(),
            pose: Arc::new(ActorPoseSource {
                source: String::new(),
                skeleton: Skeleton::default(),
                globals: vec![],
                clips: BTreeMap::new(),
                animations: Arc::new(vec![]),
                upper_root: None,
                upper_mask: vec![],
            }),
            attachments: BTreeMap::new(),
            portrait: None,
            footsteps: PreparedFootsteps::default(),
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_from_pose(pose: Arc<ActorPoseSource>) -> Arc<Self> {
        let footsteps = PreparedFootsteps {
            source_m2: pose.source.clone(),
            display_id: 49,
            source_body: crate::runtime::source_footfall::Display {
                class: 7,
                foley_material: Some(0),
                collision_height: Some(2.03125),
                display_scale: Some(0.875),
            },
        };
        Arc::new(Self {
            fingerprint: "fixture-source".into(),
            key: "fixture-key".into(),
            pose,
            attachments: BTreeMap::from([(0x15, (2, [0., 0., 0.5]))]),
            portrait: None,
            footsteps,
        })
    }
}
