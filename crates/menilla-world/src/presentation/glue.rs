//! Source ModelFFX camera and authored scene rig on Myth.
//! Pinned benilla 03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3:
//! portrait/glue_booth.rs (scene_rig, scene_light_blob, aim), framing.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use anyhow::{Result, ensure};
use benilla_formats::{M2Attachment, M2PortraitCamera};
use menilla_assets::{
    model_lighting::{
        ModelLightHeader, PackedPointLight, Probe, pack_model_core_rows, prop_probe_coeffs,
    },
    source_world_lights::DecodedModelLight,
    wow_to_myth,
};
use myth::prelude::*;

/// GlueParent.lua's source race backdrop selection, including its shared
/// Gnome/Dwarf and Troll/Orc stages. These are model files, not map scenery.
pub fn character_select_scene(race_id: u8) -> Result<&'static str> {
    Ok(match race_id {
        1 => r"Interface\Glues\Models\UI_Human\UI_Human.m2",
        2 | 8 => r"Interface\Glues\Models\UI_Orc\UI_Orc.m2",
        3 | 7 => r"Interface\Glues\Models\UI_Dwarf\UI_Dwarf.m2",
        4 => r"Interface\Glues\Models\UI_NightElf\UI_NightElf.m2",
        5 => r"Interface\Glues\Models\UI_Scourge\UI_Scourge.m2",
        6 => r"Interface\Glues\Models\UI_Tauren\UI_Tauren.m2",
        _ => anyhow::bail!("unsupported character-select race {race_id}"),
    })
}

#[derive(Clone, Copy, Debug)]
pub struct StageSeat {
    pub position: Vec3,
    pub rotation: Quat,
    pub scale: f32,
}

/// Source build_attachments + attachment_point + stage_frame: attachment
/// positions are absolute model coordinates. The loader subtracts the bone
/// pivot to form a local offset, and attachment_point adds that pivot back.
/// global-only constant bone frame at t=0 for rotation and uniform scale.
/// The character adds its local select yaw; the backdrop itself never turns.
pub fn authored_seat(
    rig: &menilla_assets::PreparedRig,
    attachments: &[M2Attachment],
    id: u16,
) -> Result<StageSeat> {
    let attachment = attachments
        .iter()
        .find(|a| a.id == id)
        .ok_or_else(|| anyhow::anyhow!("glue attachment {id} missing"))?;
    rig.skeleton
        .bones
        .get(usize::from(attachment.bone))
        .ok_or_else(|| anyhow::anyhow!("glue attachment {id} bone missing"))?;
    let mut locals = menilla_assets::source_pose::rest_locals(&rig.skeleton);
    menilla_assets::source_pose::apply_globals(&mut locals, &rig.globals, 0.);
    let palette = menilla_assets::source_pose::compose(&rig.skeleton, &locals)?;
    let basis = menilla_assets::source_pose::basis();
    let frame = basis * palette[usize::from(attachment.bone)] * basis.inverse();
    let (scale, rotation, _) = frame.to_scale_rotation_translation();
    let position = wow_to_myth(attachment.position);
    ensure!(
        position.is_finite() && rotation.is_finite() && scale.is_finite() && scale.x > 0.,
        "invalid glue seat frame"
    );
    Ok(StageSeat {
        position,
        rotation,
        scale: scale.x,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneFog {
    pub rgb: [f32; 3],
    pub near: f32,
    pub far: f32,
}

pub struct SceneCamera {
    pub camera: Camera,
    pub world: Affine3A,
    pub eye: Vec3,
    pub target: Vec3,
}

/// Full pane aspect, source diagonal-angle law, authored roll and camera 0's
/// still rig. `origin` is a shared scene translation, never a reframing.
pub fn authored_camera(
    record: &M2PortraitCamera,
    aspect: f32,
    origin: Vec3,
) -> Result<SceneCamera> {
    let eye = wow_to_myth(record.position) + origin;
    let target = wow_to_myth(record.target) + origin;
    ensure!(
        aspect.is_finite()
            && aspect > 0.
            && eye.is_finite()
            && target.is_finite()
            && eye.distance_squared(target) > 0.
            && record.roll.is_finite()
            && record.fov.is_finite()
            && record.fov > 0.
            && record.near_clip.is_finite()
            && record.near_clip > 0.
            && record.far_clip.is_finite(),
        "invalid authored glue camera"
    );
    let up = Quat::from_axis_angle((target - eye).normalize(), record.roll) * Vec3::Y;
    let world = Affine3A::from_mat4(Mat4::look_at_rh(eye, target, up).inverse());
    let vertical = record.fov / aspect.hypot(1.);
    let mut camera = Camera::new_perspective(vertical.to_degrees(), aspect, record.near_clip);
    camera.set_far(record.far_clip.max(1000.));
    Ok(SceneCamera {
        camera,
        world,
        eye,
        target,
    })
}

pub struct SceneLighting {
    pub header: ModelLightHeader,
    pub probe: Probe,
    pub points: Vec<PackedPointLight>,
}

/// The source scene's own lamps: ambient sum, bone +Z directional lobes,
/// committed point colours. All SH mathematics stays in the shared source fold.
pub fn authored_lighting(
    lights: &[DecodedModelLight],
    fog: Option<SceneFog>,
    origin: Vec3,
) -> SceneLighting {
    let mut ambient = [0.; 3];
    let mut lobes = Vec::new();
    let mut points = Vec::new();
    for light in lights.iter().map(|l| &l.def) {
        for (a, c) in ambient.iter_mut().zip(light.ambient_color) {
            *a += c * light.ambient_intensity;
        }
        let color = light.diffuse_color.map(|c| c * light.diffuse_intensity);
        if light.is_point() {
            points.push(PackedPointLight {
                rows: [
                    (wow_to_myth(light.position) + origin)
                        .extend(1e6)
                        .to_array(),
                    [color[0], color[1], color[2], 0.],
                ],
            });
        } else {
            lobes.push((wow_to_myth(light.bone_z), color));
        }
    }
    let mut header = ModelLightHeader {
        rows: [[0.; 4]; menilla_assets::model_lighting::LIGHT_HEADER_ROWS],
    };
    pack_model_core_rows(&mut header.rows, ambient, [0.; 3], Vec3::NEG_Y);
    let span = fog.unwrap_or(SceneFog {
        rgb: [0.; 3],
        near: 0.,
        far: 1.,
    });
    header.rows[3] = [0., 0., 0., 20.];
    header.rows[4] = [
        span.rgb[0],
        span.rgb[1],
        span.rgb[2],
        if fog.is_some() { 1. } else { 0. },
    ];
    header.rows[5] = [span.near, span.far, 0., 10_000.];
    header.rows[19][3] = 1.;
    header.rows[20][0] = points.len() as f32;
    SceneLighting {
        header,
        probe: prop_probe_coeffs(ambient, &lobes),
        points,
    }
}

/// Read the pane's actual XML fog through the shared XML number/colour laws.
#[cfg(feature = "ui")]
pub fn pane_fog(xml: &str, pane_name: &str) -> Result<Option<SceneFog>> {
    use benilla_ui::{
        color::Rgba8,
        framexml::{Element, TopLevel},
        script::s_str_to_float,
    };
    fn find<'a>(el: &'a Element, name: &str) -> Option<&'a Element> {
        if el.name() == Some(name) {
            return Some(el);
        }
        el.children.iter().find_map(|child| find(child, name))
    }
    let document = benilla_ui::framexml::parse(xml)?;
    let pane = document
        .items
        .iter()
        .find_map(|item| match item {
            TopLevel::Instance(el) => find(el, pane_name),
            _ => None,
        })
        .ok_or_else(|| anyhow::anyhow!("glue pane {pane_name} absent"))?;
    let Some(color) = pane
        .children
        .iter()
        .filter(|el| el.tag.eq_ignore_ascii_case("FogColor"))
        .last()
    else {
        return Ok(None);
    };
    let channel = |name: &str, default| {
        color
            .attr(name)
            .filter(|v| !v.is_empty())
            .map_or(default, s_str_to_float)
    };
    let packed = Rgba8::pack(
        channel("r", 0.),
        channel("g", 0.),
        channel("b", 0.),
        channel("a", 1.),
    );
    let distance = |name, default| {
        pane.attr(name)
            .filter(|v| !v.is_empty())
            .map_or(default, |v| (s_str_to_float(v) as f32).max(0.))
    };
    Ok(Some(SceneFog {
        rgb: [packed.r, packed.g, packed.b].map(|v| f32::from(v) / 255.),
        near: distance("fogNear", 0.),
        far: distance("fogFar", 1.),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attachment_zero_keeps_the_stage_global_rotation_and_uniform_scale() {
        use benilla_formats::{GlobalSeqBone, GlobalSeqChannel, Skeleton, SkeletonBone};
        let rotation = Quat::from_rotation_z((-16.5_f32).to_radians()).to_array();
        let rig = menilla_assets::PreparedRig {
            skeleton: Skeleton {
                bones: vec![SkeletonBone {
                    parent: -1,
                    pivot: [1., 2., 3.],
                    key_bone: -1,
                    billboard: None,
                    parent_arm: None,
                }],
            },
            globals: vec![GlobalSeqBone {
                bone: 0,
                translation: None,
                rotation: Some(GlobalSeqChannel {
                    period_ms: 1000,
                    keys: vec![(0, rotation), (1000, rotation)],
                }),
                scale: Some(GlobalSeqChannel {
                    period_ms: 1000,
                    keys: vec![(0, [0.97; 3]), (1000, [0.97; 3])],
                }),
            }],
            animations: std::sync::Arc::new(vec![]),
            names: std::collections::BTreeMap::new(),
        };
        let seat = authored_seat(
            &rig,
            &[M2Attachment {
                id: 0,
                bone: 0,
                position: [1.1, 2., 3.],
            }],
            0,
        )
        .unwrap();
        assert!(seat.position.distance(Vec3::new(-2., 3., -1.1)) < 1e-6);
        assert!((seat.scale - 0.97).abs() < 1e-6);
        assert!(
            seat.rotation
                .abs_diff_eq(Quat::from_rotation_y((-16.5_f32).to_radians()), 1e-5)
        );
    }
    #[test]
    fn authored_camera_keeps_source_axes_roll_and_full_pane_diagonal_opening() {
        let record = M2PortraitCamera {
            fov: 1.2,
            near_clip: 0.2,
            far_clip: 27.8,
            position: [10., 2., 3.],
            target: [0., 2., 3.],
            roll: 0.3,
        };
        let frame = authored_camera(&record, 16. / 9., Vec3::Y * 5000.).unwrap();
        assert_eq!(frame.eye, Vec3::new(-2., 5003., -10.));
        assert!((frame.camera.fov() - 1.2 / (16_f32 / 9.).hypot(1.)).abs() < 1e-6);
        assert_eq!(frame.camera.far(), 1000.);
        let forward = (frame.target - frame.eye).normalize();
        let up = Quat::from_axis_angle(forward, 0.3) * Vec3::Y;
        assert!(frame.world.transform_vector3(Vec3::Y).distance(up) < 1e-5);
    }
}
