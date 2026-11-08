//! CPU-only model emitter preparation; no scene, GPU handles or source clocks.
use super::*;

#[derive(Clone)]
pub struct PreparedModelEffects {
    skeleton: Option<Skeleton>,
    emitters: Vec<Emitter>,
    ribbons: Vec<Ribbon>,
    textures: Vec<FxTexture>,
    paths: Vec<String>,
    equipment: Vec<equipment::PreparedEquipment>,
}
impl PreparedModelEffects {
    pub fn read(chain: &Chain, path: &str, decoded: &menilla_assets::DecodedModel) -> Result<Self> {
        let source = decoded.source_info.as_deref();
        Self::prepare(
            chain,
            path,
            source.map_or(&[], |s| s.particles.as_ref()),
            source.map_or(&[], |s| s.ribbons.as_ref()),
            decoded.clips.iter().any(|clip| !clip.events.is_empty()),
            decoded.metadata["appearance"]["attachments"]
                .as_array()
                .map_or(&[], Vec::as_slice),
        )
    }
    pub fn read_published(chain: &Chain, model: &PublishedModel) -> Result<Self> {
        Self::prepare(
            chain,
            &model.path,
            &model.particle_emitters,
            &model.ribbon_emitters,
            model.clips.iter().any(|clip| !clip.events.is_empty()),
            &model.equipment_attachments,
        )
    }
    fn prepare(
        chain: &Chain,
        path: &str,
        particles: &[ParticleEmitterDef],
        ribbons: &[RibbonEmitterDef],
        events: bool,
        attachments: &[Value],
    ) -> Result<Self> {
        let mut result = Self {
            skeleton: None,
            emitters: Vec::new(),
            ribbons: Vec::new(),
            textures: vec![FxTexture {
                width: 1,
                height: 1,
                rgba: vec![255; 4],
                mipmaps: vec![],
            }],
            paths: vec![String::new()],
            equipment: Vec::new(),
        };
        if particles.is_empty() && ribbons.is_empty() && !events && attachments.is_empty() {
            return Ok(result);
        }
        let path = bf::m2_file_name(path).context("effect owner is not M2")?;
        result.skeleton = Some(bf::parse_m2_skeleton(&chain.read(&path)?)?);
        let read = |path: &str| chain.read(path);
        let mut table = kernel::prepare::TextureTable {
            textures: &mut result.textures,
            paths: &mut result.paths,
        };
        for source in particles.iter().cloned() {
            if source.params.peak_lifespan() <= 0.
                || source.timing.peak_rate() <= 0.
                || (source.texture.is_none() && source.geometry_model.is_none())
            {
                continue;
            }
            result
                .emitters
                .push(kernel::prepare::emitter(&read, &read, &mut table, source)?);
        }
        for source in ribbons.iter().cloned() {
            if source.texture.is_none()
                || source.edges_per_second <= 0.
                || source.edge_lifetime <= 0.
            {
                continue;
            }
            result
                .ribbons
                .push(kernel::prepare::ribbon(&read, &mut table, source)?);
        }
        result.equipment = equipment::prepare(chain, attachments, &mut table)?;
        if result.emitters.is_empty()
            && result.ribbons.is_empty()
            && !events
            && result.equipment.is_empty()
        {
            result.skeleton = None;
        }
        Ok(result)
    }
}
impl EffectsRuntime {
    /// Join the worker's immutable texture bank by path at the existing visual stage.
    pub fn register_prepared_model(
        &mut self,
        published: &PublishedModel,
        prepared: &PreparedModelEffects,
    ) -> Result<()> {
        let key = published_key(published);
        if self.models.contains_key(&key) {
            return Ok(());
        }
        let Some(skeleton) = &prepared.skeleton else {
            return Ok(());
        };
        let map = self.merge_client_textures(&prepared.paths, prepared.textures.clone());
        let mut emitters = prepared.emitters.clone();
        remap_emitters(&mut emitters, &map);
        let mut ribbons = prepared.ribbons.clone();
        for ribbon in &mut ribbons {
            ribbon.texture = map[ribbon.texture];
        }
        let radius = published.authored_bounds.map_or_else(
            || (published.bounds_max - published.bounds_min).length() * 0.5,
            |b| b.sphere_radius,
        );
        self.models.insert(
            key,
            Arc::new(Model {
                path: bf::m2_file_name(&published.path).context("effect owner is not M2")?,
                skeleton: skeleton.clone(),
                clips: published.clips.clone(),
                idle: published.idle_sequence,
                emitters,
                ribbons,
                radius,
                center: published.authored_bounds.map_or(
                    (published.bounds_min + published.bounds_max) * 0.5,
                    |b| {
                        pose::basis().transform_point3(
                            (Vec3::from(b.bbox_min) + Vec3::from(b.bbox_max)) * 0.5,
                        )
                    },
                ),
                reach: published
                    .authored_bounds
                    .map_or(radius, |b| b.vert_max_from_origin),
                source: None,
                equipment: equipment::register(&prepared.equipment, &map),
            }),
        );
        Ok(())
    }
}

pub(super) fn remap_emitters(emitters: &mut [Emitter], map: &[usize]) {
    for emitter in emitters {
        emitter.texture = map[emitter.texture];
        for child in &mut emitter.children {
            child.texture = map[child.texture];
        }
        if let Some(geometry) = &mut emitter.geometry {
            for mesh in &mut geometry.meshes {
                mesh.texture = map[mesh.texture];
                mesh.stage1_texture = mesh.stage1_texture.map(|id| map[id]);
            }
        }
    }
}
