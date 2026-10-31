//! Authored WMO room identities and exact physical floors for spatial audio claims.
use crate::wow_to_myth as axis;
use benilla_formats::accumulate_wmo_group_collision;
use glam::{Quat, Vec3};
use serde_json::{json, Value};

pub struct RoomPlacement<'a> {
    pub source: &'a str,
    pub unique_id: u32,
    pub wmo_id: u32,
    pub name_set: u16,
    pub position: Vec3,
    pub rotation: Quat,
}

impl RoomPlacement<'_> {
    pub fn group(
        &self,
        group_index: u32,
        bytes: &[u8],
        root: &benilla_formats::WmoRoot,
    ) -> Option<Value> {
        let header = benilla_formats::wmo_group_header(bytes)?;
        let info = root.group_infos().get(group_index as usize)?;
        let portals = root.portals();
        let connections: Vec<_> = portals
            .refs
            .iter()
            .skip(header.portal_ref_start as usize)
            .take(header.portal_ref_count as usize)
            .filter_map(|edge| {
                let portal = portals.infos.get(edge.portal as usize)?;
                let vertices = portals.vertices.get(
                    portal.start_vertex as usize
                        ..portal.start_vertex as usize + portal.count as usize,
                )?;
                Some(json!({"group":edge.group,"vertices":vertices}))
            })
            .collect();
        let mut positions = Vec::new();
        let mut indices = Vec::new();
        accumulate_wmo_group_collision(bytes, &mut positions, &mut indices);
        let positions: Vec<_> = positions
            .iter()
            .map(|&p| self.position + self.rotation * axis(p))
            .collect();
        // Retain the actual non-vertical faces rather than filling group boxes.
        // Consumers choose the closest floor below the player's foot; ceilings
        // above that foot never claim a room. This is independent of 2D nav.
        let floors: Vec<_> = indices
            .as_chunks::<3>()
            .0
            .iter()
            .filter_map(|t| {
                let tri = t.map(|i| positions[i as usize]);
                let normal = (tri[1] - tri[0]).cross(tri[2] - tri[0]);
                (normal.y.abs() > 1e-6 && tri.iter().all(|p| p.is_finite()))
                    .then(|| tri.map(|p| p.to_array()))
            })
            .collect();
        // Minimap portal flooding also needs non-floor connector groups. Retain
        // their original boxes/portals; an empty floor still cannot claim a room.
        let corners = [info.bbox_min[0], info.bbox_max[0]]
            .into_iter()
            .flat_map(|x| {
                [info.bbox_min[1], info.bbox_max[1]]
                    .into_iter()
                    .flat_map(move |y| {
                        [info.bbox_min[2], info.bbox_max[2]]
                            .into_iter()
                            .map(move |z| self.position + self.rotation * axis([x, y, z]))
                    })
            })
            .collect::<Vec<_>>();
        let lo = positions
            .iter()
            .chain(&corners)
            .fold(Vec3::splat(f32::INFINITY), |a, &p| a.min(p));
        let hi = positions
            .iter()
            .chain(&corners)
            .fold(Vec3::splat(f32::NEG_INFINITY), |a, &p| a.max(p));
        Some(json!({
            "source":self.source,"unique_id":self.unique_id,
            "wmo_id":self.wmo_id,"name_set":self.name_set,"group_index":group_index,
            "group_id":header.area_table_id,"flags":header.flags,
            "position":self.position.to_array(),"rotation":self.rotation.to_array(),
            "bounds":{"min":lo.to_array(),"max":hi.to_array()},
            "model_bounds":{"min":info.bbox_min,"max":info.bbox_max},
            "portal_connections":connections,
            "floor_triangles":floors,"coordinate_space":"region_local",
            "claim_method":"nearest physical WMO triangle below the character foot; exterior flags retained for caller priority"
        }))
    }
}
