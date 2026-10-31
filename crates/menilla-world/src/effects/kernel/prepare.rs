//! Shared CPU-only preparation for independent and model-owned source FX.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
//! The host supplies a read-only archive policy and owns the texture table/Worker payload.
use super::{geometry::Geometry, recursive, Emitter, Mesh, Model, Ribbon};
use anyhow::{Context, Result};
use benilla_formats::{self as bf, ParticleEmitterDef, RibbonEmitterDef};
use menilla_assets::effects::FxTexture;

/// Stable local texture indices, transferable without a GPU or engine scene.
pub struct TextureTable<'a> {
    pub textures: &'a mut Vec<FxTexture>,
    pub paths: &'a mut Vec<String>,
}

pub fn texture(
    read: &dyn Fn(&str) -> Result<Vec<u8>>,
    table: &mut TextureTable<'_>,
    path: Option<&str>,
) -> Result<usize> {
    anyhow::ensure!(
        table.textures.len() == table.paths.len(),
        "effect textures are already owned by the GPU pass"
    );
    let Some(path) = path else { return Ok(0) };
    if let Some(id) = table
        .paths
        .iter()
        .position(|s| s.eq_ignore_ascii_case(path))
    {
        return Ok(id);
    }
    let bytes = read(path).with_context(|| format!("effect texture {path}"))?;
    let decoded = benilla_blp::decode(&bytes).with_context(|| format!("effect BLP {path}"))?;
    let mut mips = decoded.mips.into_iter();
    let base = mips.next().context("effect texture has no authored mip")?;
    let id = table.textures.len();
    table.textures.push(FxTexture {
        width: base.width,
        height: base.height,
        rgba: base.rgba,
        mipmaps: mips.map(|m| m.rgba).collect(),
    });
    table.paths.push(path.to_owned());
    Ok(id)
}

fn mesh(
    read: &dyn Fn(&str) -> Result<Vec<u8>>,
    table: &mut TextureTable<'_>,
    source: bf::RenderSubmesh,
    ground_corners: Option<[usize; 4]>,
) -> Result<Mesh> {
    let texture = texture(read, table, source.texture.as_deref())?;
    let stage1_texture = menilla_assets::model_material::accepted_stage1(&source)
        .map(|stage| self::texture(read, table, stage.texture.as_deref()))
        .transpose()?;
    Ok(Mesh {
        source,
        texture,
        stage1_texture,
        ground_corners,
    })
}

pub fn geometry(
    model_read: &dyn Fn(&str) -> Result<Vec<u8>>,
    texture_read: &dyn Fn(&str) -> Result<Vec<u8>>,
    table: &mut TextureTable<'_>,
    path: &str,
) -> Result<Geometry> {
    let resolved = bf::m2_file_name(path).context("geometry effect is not an M2 path")?;
    let bytes = model_read(&resolved)?;
    let dir = resolved.rfind(['\\', '/']).map_or("", |at| &resolved[..at]);
    let meshes = bf::parse_m2_render_submeshes(&bytes, dir, &[])?
        .into_iter()
        .map(|source| mesh(texture_read, table, source, None))
        .collect::<Result<_>>()?;
    Ok(Geometry {
        path: path.to_owned(),
        meshes,
    })
}

pub fn emitter(
    model_read: &dyn Fn(&str) -> Result<Vec<u8>>,
    texture_read: &dyn Fn(&str) -> Result<Vec<u8>>,
    table: &mut TextureTable<'_>,
    source: ParticleEmitterDef,
) -> Result<Emitter> {
    let texture = texture(texture_read, table, source.texture.as_deref())?;
    let geometry = source
        .geometry_model
        .as_deref()
        .map(|path| self::geometry(model_read, texture_read, table, path))
        .transpose()?;
    let mut children = Vec::new();
    if let Some(path) = &source.recursion_model {
        let path = bf::m2_file_name(path).context("child emitter path is not M2")?;
        let bytes = model_read(&path)?;
        for child in recursive::accepted_sources(bf::parse_m2_particle_emitters(&bytes)?) {
            let texture = self::texture(texture_read, table, child.texture.as_deref())?;
            children.push(recursive::Definition {
                source: child,
                texture,
            });
        }
    }
    Ok(Emitter {
        source,
        texture,
        geometry,
        children,
    })
}

pub fn ribbon(
    read: &dyn Fn(&str) -> Result<Vec<u8>>,
    table: &mut TextureTable<'_>,
    source: RibbonEmitterDef,
) -> Result<Ribbon> {
    let texture = texture(read, table, source.texture.as_deref())?;
    Ok(Ribbon { source, texture })
}

/// Independent effect owners retain their authored skeleton and Birth/Hold/Decay clips.
/// Object texture selection is a host input; no skill or placement identity enters here.
pub fn model(
    model_read: &dyn Fn(&str) -> Result<Vec<u8>>,
    texture_read: &dyn Fn(&str) -> Result<Vec<u8>>,
    table: &mut TextureTable<'_>,
    path: &str,
    object_texture: Option<&str>,
) -> Result<Model> {
    let path = bf::m2_file_name(path).context("effect owner is not M2")?;
    let bytes = model_read(&path).with_context(|| format!("FX model {path}"))?;
    let skeleton = bf::parse_m2_skeleton(&bytes)?;
    let animations = bf::parse_m2_animations(&bytes);
    let globals = bf::parse_m2_global_sequence_bones(&bytes);
    let dir = path.rfind(['\\', '/']).map_or("", |at| &path[..at]);
    let mut meshes = Vec::new();
    for mut source in bf::parse_m2_render_submeshes(&bytes, dir, &[])? {
        if source.char_slot == Some(bf::CharSkinSlot::Object) {
            source.texture = object_texture.map(str::to_owned);
        }
        let corners = source.ground_quad().map(|q| {
            q.corners.map(|corner| {
                source
                    .positions
                    .iter()
                    .position(|p| *p == corner)
                    .expect("ground_quad retains source corners")
            })
        });
        meshes.push(mesh(texture_read, table, source, corners)?);
    }
    // Models stay in the original archive policy; only textures may be supplemental.
    let mut emitters = Vec::new();
    for source in bf::parse_m2_particle_emitters(&bytes)? {
        emitters.push(emitter(model_read, texture_read, table, source)?);
    }
    let mut ribbons = Vec::new();
    for source in bf::parse_m2_ribbon_emitters(&bytes)? {
        ribbons.push(ribbon(texture_read, table, source)?);
    }
    let bounds = Some(bf::parse_m2_bounds(&bytes)?);
    let owner_reach = meshes
        .iter()
        .map(|m| bf::m2_owner_reach(std::slice::from_ref(&m.source)))
        .fold(0., f32::max);
    let idle_seq = animations
        .iter()
        .find(|a| a.anim_id == 0)
        .map(|a| a.seq_index);
    Ok(Model {
        path,
        bounds,
        owner_reach,
        meshes,
        skeleton,
        globals,
        animations,
        idle_seq,
        emitters,
        ribbons,
    })
}
