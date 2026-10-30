//! Small source-data inspection for reproducible viewer camera positions.
use menilla_assets::{environment_data::RegionEnvironment, myth_to_wow, wow_to_myth};
use myth::prelude::*;
use serde_json::{json, Value};

pub fn environment_samples(env: &RegionEnvironment) -> Value {
    let water:Vec<_>=env.adt_liquids.iter().filter_map(|l| {
        let i=l.mesh.indices.get(..3)?;
        let p=i.iter().map(|i|Vec3::from(l.mesh.positions[*i as usize])).sum::<Vec3>()/3.;
        Some(json!({"source":l.source_path,"kind":format!("{:?}",l.mesh.kind),"surface_wow":p.to_array()}))
    }).take(8).collect();
    let rooms:Vec<_>=env.wmo_placements.iter().flat_map(|placement| {
        let model=&env.wmo_models[placement.model as usize];
        let t=placement.transform;
        let transform=Affine3A::from_scale_rotation_translation(Vec3::from(t.scale),Quat::from_array(t.rotation),Vec3::from(t.translation));
        model.groups.iter().enumerate().filter_map(move |(index,g)|{
            let g=g.as_ref()?;
            if g.nav.flags & 0x2000==0 {return None;}
            let tri=g.walking_triangles.first()?;
            let local=tri.iter().map(|p|wow_to_myth(*p)).sum::<Vec3>()/3.;
            let eye=transform.transform_point3(local)+Vec3::Y*1.7;
            Some(json!({"source":model.source_path,"placement":placement.id.0,"group":index,"eye_wow":myth_to_wow(eye)}))
        }).take(1)
    }).take(8).collect();
    json!({"adt_water":water,"wmo_floor_candidates":rooms,"basis":"centroids of actual source triangles; camera room is independently sampled"})
}
