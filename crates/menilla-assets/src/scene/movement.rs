//! Source body-query audiences prepared once with authored face order/winding.
use anyhow::Result;
use benilla_formats::environment::RegionEnvironment;
use glam::{Affine3A, Quat, Vec3};
use menilla_movement::{BodyAudience, BodyGeometry, BodyMesh, BodyShape};

/// Physical M2 shapes are already placed in the host's local world coordinates.
/// Camera-only WMO faces and opaque render geometry are not body colliders.
pub fn prepare_geometry(
    environment: &RegionEnvironment,
    origin: [f32; 3],
    one_object_map: bool,
    m2_shapes: impl IntoIterator<Item = BodyShape>,
) -> Result<BodyGeometry> {
    environment.validate_transport()?;
    let origin = Vec3::from_array(origin);
    let point = |p| (crate::wow_to_myth(p) - origin).to_array();
    let mut meshes = Vec::new();
    let mut append = |audience, shape| {
        // Equivalent to the source's resident collider identity: local to this
        // geometry publication, in source enumeration order, never a Game ID.
        meshes.push(BodyMesh {
            source_id: meshes.len() as u64,
            audience,
            shape,
        });
    };
    for terrain in &environment.terrain {
        let triangles = terrain
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|indices| indices.map(|i| point(terrain.positions[i as usize])))
            .collect::<Vec<_>>();
        append(
            BodyAudience::Terrain,
            BodyShape::Triangles(triangles.into()),
        );
    }
    for placement in &environment.wmo_placements {
        let transform = placement.transform;
        let world = Affine3A::from_scale_rotation_translation(
            Vec3::from_array(transform.scale),
            Quat::from_array(transform.rotation),
            Vec3::from_array(transform.translation) - origin,
        );
        let placed = |p| world.transform_point3(crate::wow_to_myth(p)).to_array();
        for group in environment.wmo_models[placement.model as usize]
            .groups
            .iter()
            .flatten()
        {
            let triangles = group
                .walking_triangles
                .iter()
                .map(|triangle| triangle.map(placed))
                .collect::<Vec<_>>();
            append(
                BodyAudience::WmoWalk,
                BodyShape::Triangles(triangles.into()),
            );
        }
    }
    for shape in m2_shapes {
        append(BodyAudience::M2, shape);
    }
    let terrain_tiles = (!one_object_map).then(|| {
        environment
            .terrain
            .iter()
            .map(|chunk| chunk.tile)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    });
    Ok(BodyGeometry {
        meshes,
        liquids: menilla_movement::liquid_world::LiquidWorld::prepare(
            environment,
            origin.to_array(),
        ),
        resident: true,
        resident_bounds: None,
        terrain_tiles,
        world_origin_wow: [-origin.z, -origin.x],
    })
}
