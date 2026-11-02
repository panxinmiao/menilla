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
    /// Authoritative equipped Item.Material only; an appearance display is not an item.
    #[serde(default)]
    pub chest_material: Option<u32>,
}

/// One complete body contract. The pose, source event bones, attachments and
/// portrait camera are replaced together when the visible body changes.
pub struct PreparedAppearanceRig {
    fingerprint: String,
    key: String,
    pose: Arc<ActorPoseSource>,
    attachments: menilla_assets::source_attachments::AttachmentPoints,
    markers: menilla_assets::source_attachments::MarkerPoints,
    model_height: f32,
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
            chest_material: appearance.decoded.metadata["appearance"]["chest_material"]
                .as_u64()
                .and_then(|material| u32::try_from(material).ok()),
        };
        let attachments = menilla_assets::source_attachments::read(bytes, &pose.skeleton)?;
        let (markers, model_height) = endpoint_inputs(&appearance.decoded, &pose.skeleton);
        let rig = Arc::new(Self {
            fingerprint: fingerprint.to_owned(),
            key: appearance.key.clone(),
            pose,
            attachments,
            markers,
            model_height,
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
                == Some(appearance.decoded.bones.len() as u64),
            "Decoded appearance palette bone count differs from metadata"
        );
        // Live equipment palettes append their own bones after the authored body.
        // The source skeleton identifies the body; validation.bones counts the
        // complete published palette, including attachment anchors and items.
        let body_count = self.pose.skeleton.bones.len();
        ensure!(
            appearance.model["source_skeleton"]["bones"]
                .as_array()
                .is_some_and(|bones| bones.len() == body_count),
            "Prepared body rig bone count differs from authored body"
        );
        for (i, source) in self.pose.skeleton.bones.iter().enumerate() {
            ensure!(
                appearance
                    .decoded
                    .bones
                    .get(i)
                    .is_some_and(|bone| bone.name == format!("m2_bone_{i}")
                        && bone.parent == usize::try_from(source.parent).ok()),
                "Decoded appearance differs from prepared source bone {i}"
            );
        }
        let mut palette_end = body_count;
        for (i, attachment) in appearance.model["appearance"]["attachments"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            if attachment["requires_live_palette"] != true {
                continue;
            }
            let index = |name: &str| -> Result<usize> {
                attachment[name]
                    .as_u64()
                    .and_then(|value| usize::try_from(value).ok())
                    .with_context(|| format!("Prepared equipment palette {i} lacks {name}"))
            };
            let anchor = index("palette_anchor")?;
            let start = index("palette_bone_start")?;
            let count = index("palette_bone_count")?;
            let parent = index("bone")?;
            let end = start
                .checked_add(count)
                .context("Equipment palette overflow")?;
            ensure!(
                anchor == palette_end
                    && anchor.checked_add(1) == Some(start)
                    && count > 0
                    && parent < body_count
                    && end <= appearance.decoded.bones.len(),
                "Prepared equipment palette {i} is missing or overlaps the body"
            );
            let bone = &appearance.decoded.bones[anchor];
            ensure!(
                bone.name == format!("wow_attachment_root_{i}") && bone.parent == Some(parent),
                "Prepared equipment palette {i} has a different attachment anchor"
            );
            for (j, bone) in appearance.decoded.bones[start..end].iter().enumerate() {
                ensure!(
                    bone.name == format!("m2_bone_{}", start + j)
                        && bone.parent.is_some_and(
                            |parent| parent == anchor || (start..end).contains(&parent)
                        ),
                    "Prepared equipment palette {i} has an invalid source bone {j}"
                );
            }
            palette_end = end;
        }
        ensure!(
            palette_end == appearance.decoded.bones.len(),
            "Decoded appearance contains an undeclared equipment palette"
        );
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

    pub fn endpoint_frame(
        &self,
        scene: &Scene,
        root: NodeHandle,
        request: menilla_assets::source_attachments::Endpoint,
    ) -> Option<Mat4> {
        menilla_assets::source_attachments::endpoint(
            scene,
            root,
            Some(&self.attachments),
            Some(&self.markers),
            self.model_height,
            request,
        )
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
        let (markers, model_height) = endpoint_inputs(&appearance.decoded, &pose.skeleton);
        let result = Arc::new(Self {
            fingerprint: wire.fingerprint,
            key: wire.key,
            pose,
            attachments: wire.attachments,
            markers,
            model_height,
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
            markers: BTreeMap::new(),
            model_height: 0.,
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
            chest_material: None,
        };
        Arc::new(Self {
            fingerprint: "fixture-source".into(),
            key: "fixture-key".into(),
            pose,
            attachments: BTreeMap::from([(0x15, (2, [0., 0., 0.5]))]),
            markers: BTreeMap::new(),
            model_height: 0.,
            portrait: None,
            footsteps,
        })
    }
}

fn endpoint_inputs(
    model: &menilla_assets::DecodedModel,
    skeleton: &Skeleton,
) -> (menilla_assets::source_attachments::MarkerPoints, f32) {
    model.source_info.as_deref().map_or_else(
        || (BTreeMap::new(), 0.),
        |info| {
            (
                menilla_assets::source_attachments::markers(&info.markers, skeleton),
                info.bounds.map_or(0., |bounds| {
                    (bounds.bbox_max[2] - bounds.bbox_min[2]).max(0.)
                }),
            )
        },
    )
}
