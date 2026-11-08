//! Source static_gx/bake.rs::bake_cell, with Myth-owned immutable arrays.
use super::*;
use anyhow::{ensure, Result};

/// Concatenate source-qualified items by source pipeline/texture/selection key.
/// There is no welding, attribute resampling, clock sampling or scene mutation.
pub fn bake_region(items: &[Item]) -> Result<Region> {
    ensure!(
        !items.is_empty() && items.len() <= u16::MAX as usize + 1,
        "retained region item count"
    );
    let mut sorted: Vec<_> = items.iter().collect();
    sorted.sort_by_key(|i| {
        (
            (u8::from(i.cutout) << 1) | u8::from(i.two_sided),
            i.texture,
            i.selection,
        )
    });
    let mut positions64 = Vec::new();
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let mut draws = Vec::with_capacity(items.len());
    let (mut min, mut max) = (DVec3::splat(f64::MAX), DVec3::splat(f64::MIN));
    for (item_index, item) in sorted.into_iter().enumerate() {
        let sub = &item.geometry;
        ensure!(
            item.transform.valid(),
            "retained placement must preserve source uniform scale"
        );
        ensure!(
            !sub.positions.is_empty() && sub.indices.len() >= 3 && sub.indices.len() % 3 == 0,
            "retained geometry must contain triangles"
        );
        ensure!(
            sub.indices
                .iter()
                .all(|&i| (i as usize) < sub.positions.len()),
            "retained index outside source geometry"
        );
        let base = u32::try_from(vertices.len())?;
        let start = u32::try_from(indices.len())?;
        let rotation64 = item.transform.rotation.as_dquat();
        let scale64 = item.transform.scale.as_dvec3();
        let word = item.word(u32::try_from(item_index)?);
        let has_normals = sub.normals.len() == sub.positions.len();
        let has_colors = sub.vertex_colors.len() == sub.positions.len();
        for (vi, point) in sub.positions.iter().enumerate() {
            let world = rotation64 * (crate::wow_to_myth(*point).as_dvec3() * scale64)
                + item.transform.translation;
            ensure!(world.is_finite(), "retained source vertex is nonfinite");
            min = min.min(world);
            max = max.max(world);
            positions64.push(world);
            vertices.push(Vertex {
                position: [0.; 3],
                normal: if has_normals {
                    (item.transform.rotation * crate::wow_to_myth(sub.normals[vi]))
                        .normalize_or_zero()
                        .to_array()
                } else {
                    Vec3::Y.to_array()
                },
                uv: *sub.uvs.get(vi).unwrap_or(&[0., 0.]),
                word,
                anchor: item.transform.translation.as_vec3().to_array(),
                color: if has_colors {
                    sub.vertex_colors[vi]
                } else {
                    [1.; 4]
                },
            });
        }
        indices.extend(sub.indices.iter().map(|&i| i + base));
        draws.push(Draw {
            id: item.id,
            index_range: start..u32::try_from(indices.len())?,
            vertex_range: base..u32::try_from(vertices.len())?,
            texture: item.texture,
            cutout: item.cutout,
            two_sided: item.two_sided,
            selection: item.selection,
            order: item.wmo.map_or(0, |w| w.order),
            sidn: item.wmo.map_or([0; 3], |w| w.sidn),
            probe_slot: item.probe_slot.unwrap_or(0),
        });
    }
    let origin = ((min + max) * 0.5).as_vec3();
    let origin64 = origin.as_dvec3();
    for (vertex, world) in vertices.iter_mut().zip(positions64) {
        vertex.position = (world - origin64).as_vec3().to_array();
    }
    Ok(Region {
        origin,
        min: (min - origin64).as_vec3(),
        max: (max - origin64).as_vec3(),
        vertices,
        indices,
        draws,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_recentering_keeps_sub_world_ulp_geometry_and_distinct_item_laws() {
        let geometry = Arc::new(RenderSubmesh {
            positions: vec![[0., 0., 0.], [0.00005, 0., 0.], [0., 0.00005, 0.]],
            normals: vec![[0., 0., 1.]; 3],
            uvs: vec![[0.1, 0.2], [0.3, 0.4], [0.5, 0.6]],
            indices: vec![0, 2, 1],
            wrap_x: true,
            wrap_y: false,
            ..Default::default()
        });
        let transform = PlacementTransform {
            translation: DVec3::new(9000.25, 120., -8950.125),
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        };
        let a = Item {
            id: 41,
            geometry: geometry.clone(),
            transform,
            texture: None,
            shade: Shade::Matte,
            wmo: Some(WmoFacts {
                interior: true,
                class: Some(WmoBatchClass::Int),
                window: true,
                order: 7,
                sidn: [3, 5, 11],
            }),
            probe_slot: None,
            selection: Some(4),
            cutout: false,
            two_sided: true,
        };
        let mut b = a.clone();
        b.id = 42;
        b.wmo = None;
        b.probe_slot = Some(17);
        b.selection = Some(9);
        let region = bake_region(&[a, b]).unwrap();
        assert_eq!(region.indices, [0, 2, 1, 3, 5, 4]);
        assert_eq!(
            region.draws.iter().map(|d| d.id).collect::<Vec<_>>(),
            [41, 42]
        );
        assert_eq!(region.draws[0].order, 7);
        assert_eq!(region.draws[0].sidn, [3, 5, 11]);
        assert_eq!(region.draws[1].probe_slot, 17);
        assert_eq!(region.draws[1].selection, Some(9));
        let p0 = Vec3::from_array(region.vertices[0].position);
        let p1 = Vec3::from_array(region.vertices[1].position);
        let p2 = Vec3::from_array(region.vertices[2].position);
        // Casting world positions to f32 before recentering would lose both
        // displacements entirely at this actual-map-sized source translation.
        assert!(((p1 - p0).z + 0.00005).abs() < 1e-9);
        assert!(((p2 - p0).x + 0.00005).abs() < 1e-9);
        for (vertex, uv) in region.vertices.iter().zip(geometry.uvs.iter().cycle()) {
            assert_eq!(vertex.normal, [0., 1., 0.]);
            assert_eq!(vertex.uv, *uv);
            assert_eq!(vertex.color, [1.; 4]);
            assert_eq!(vertex.word & WORD_HAS_VC, 0);
            assert_ne!(vertex.word & WORD_WRAP_X, 0);
            assert_eq!(vertex.word & WORD_WRAP_Y, 0);
        }
        assert_eq!(
            region.vertices[0].word & (WORD_WMO | WORD_INTERIOR | WORD_CLASS_INT | WORD_WINDOW),
            WORD_WMO | WORD_INTERIOR | WORD_CLASS_INT | WORD_WINDOW
        );
        assert_eq!(region.vertices[3].word & WORD_WMO, 0);
        assert_ne!(region.vertices[3].word & (WORD_INTERIOR | WORD_MATTE), 0);
    }
}
