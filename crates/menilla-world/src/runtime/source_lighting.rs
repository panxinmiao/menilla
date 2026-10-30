//! Camera-side access to the transported, pinned benilla lighting catalog.
//!
//! This is a clear/dry reference query, not a replacement for the live renderer's
//! lighting. The actual EyeLiquid, CameraWmoFog and view-distance producers must
//! be migrated before resolving a production ModelLightHeader. In particular,
//! an unknown camera environment is never silently classified as dry/outdoors.
//! Sampling directly reuses benilla-formats::LightCatalog::sample_blended from
//! benilla 7a403d0506fc4958f9aedb1f358d8032e3720240; only the local-origin camera
//! coordinate binding is Myth-specific. Upstream is MIT OR Apache-2.0.

use benilla_formats::{Atmosphere, LightCatalog, Submersion};
use myth::prelude::Vec3;
use serde_json::{json, Value};

const REFERENCE_MINUTE: u32 = 720;

/// A borrowed catalog and a same-frame eye sample. No global clock, cached
/// lighting state, player position or inferred environment enters this query.
pub struct CameraLightingQuery<'a> {
    catalog: &'a LightCatalog,
    map: u32,
    camera_wow: [f32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    Catalog,
    Map,
    Origin,
    Camera,
}

impl Unavailable {
    pub fn diagnostics(self) -> Value {
        json!({
            "scope": "clear_dry_reference",
            "status": "unavailable",
            "reason": match self {
                Self::Catalog => "region lighting catalog is not loaded",
                Self::Map => "region map identity is invalid",
                Self::Origin => "region WoW origin is invalid",
                Self::Camera => "camera eye is not finite",
            },
            "used_by_renderer": false,
            "environment_classification": "not_wired",
        })
    }
}

impl<'a> CameraLightingQuery<'a> {
    pub fn new(
        catalog: Option<&'a LightCatalog>,
        region: &Value,
        camera_eye: Vec3,
    ) -> Result<Self, Unavailable> {
        let catalog = catalog.ok_or(Unavailable::Catalog)?;
        let map = region["map_id"]
            .as_u64()
            .and_then(|map| u32::try_from(map).ok())
            .ok_or(Unavailable::Map)?;
        let origin = region["center_wow"]
            .as_array()
            .filter(|values| values.len() == 3)
            .ok_or(Unavailable::Origin)?;
        let mut center = [0.0; 3];
        for (dst, value) in center.iter_mut().zip(origin) {
            let value = value.as_f64().ok_or(Unavailable::Origin)? as f32;
            if !value.is_finite() {
                return Err(Unavailable::Origin);
            }
            *dst = value;
        }
        if !camera_eye.is_finite() {
            return Err(Unavailable::Camera);
        }
        // Exact inverse of native_region's local=(-wowY+centerY,
        // wowZ-centerZ,-wowX+centerX), after source camera collision seat has committed.
        let camera_wow = [
            center[0] - camera_eye.z,
            center[1] - camera_eye.x,
            center[2] + camera_eye.y,
        ];
        if !camera_wow.iter().all(|v| v.is_finite()) {
            return Err(Unavailable::Camera);
        }
        Ok(Self {
            catalog,
            map,
            camera_wow,
        })
    }

    /// The existing explicit noon/clear policy, queried at the actual eye.
    /// `Dry` describes this named reference profile, not an EyeLiquid verdict.
    pub fn clear_dry_reference(&self) -> Atmosphere {
        self.catalog.sample_blended(
            self.map,
            self.camera_wow,
            REFERENCE_MINUTE * 2,
            false,
            Submersion::Dry,
            false,
        )
    }

    pub fn diagnostics(&self) -> Value {
        let atmosphere = self.clear_dry_reference();
        json!({
            "scope": "clear_dry_reference",
            "status": "sampled",
            "map_id": self.map,
            "camera_wow": self.camera_wow,
            "minute_of_day": REFERENCE_MINUTE,
            "weather": "clear",
            "profile": "dry_non_ghost",
            "used_by_renderer": false,
            "environment_classification": "not_wired",
            "color_domain": "authored_gamma",
            "ambient": atmosphere.ambient,
            "sun_diffuse": atmosphere.sun_diffuse,
            "sun_color": atmosphere.sun_color,
            "fog_color": atmosphere.fog_color,
            "fog_end_raw": atmosphere.fog_end,
            "fog_start_fraction_raw": atmosphere.fog_start_frac,
            "sky": atmosphere.sky,
            "water_river": atmosphere.water_river,
            "water_ocean": atmosphere.water_ocean,
            "water_river_alpha": atmosphere.water_river_alpha,
            "water_ocean_alpha": atmosphere.water_ocean_alpha,
            "glow_raw": atmosphere.glow,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Serialized catalog fixture exercises the public transported format. The
    // reference below invokes the original sampler directly, independently of
    // the camera adapter. Param 1 is global; param 2 is a local sphere.
    fn catalog() -> LightCatalog {
        let mut ints = serde_json::Map::new();
        for (param, color) in [(1u32, 0x102030u32), (2, 0xC08040)] {
            for row in 0..18 {
                ints.insert(
                    ((param - 1) * 18 + row + 1).to_string(),
                    json!({"times":[0,1440],"values":[color / 2,color]}),
                );
            }
        }
        let catalog: LightCatalog = serde_json::from_value(json!({
            "lights":[
                {"id":1,"map":1,"pos":[0.,0.,0.],"falloff_start":0.,
                    "falloff_end":0.,"global":true,"params":[1,0,0,0,0]},
                {"id":2,"map":1,"pos":[94.,-204.,55.],"falloff_start":0.,
                    "falloff_end":30.,"global":false,"params":[2,0,0,0,0]}
            ],
            "int_bands":ints,
            "float_bands":{
                "1":{"times":[0],"values":[18000.]},
                "2":{"times":[0],"values":[0.25]},
                "7":{"times":[0],"values":[10008.]},
                "8":{"times":[0],"values":[-0.5]}
            },
            "light_params_glow":{},"light_params_highlight":{},
            "light_params_water_alpha":{},"light_params_skybox":{},"skyboxes":{}
        }))
        .unwrap();
        catalog.validate_transport().unwrap();
        catalog
    }

    fn region() -> Value {
        json!({"map_id":1,"center_wow":[100.,-200.,50.]})
    }

    #[test]
    fn eye_uses_all_source_axes_and_nonzero_origin() {
        let catalog = catalog();
        let query =
            CameraLightingQuery::new(Some(&catalog), &region(), Vec3::new(4., 5., 6.)).unwrap();
        assert_eq!(query.camera_wow, [94., -204., 55.]);
        let sampled = query.clear_dry_reference();
        let direct =
            catalog.sample_blended(1, [94., -204., 55.], 1440, false, Submersion::Dry, false);
        assert_eq!(
            sampled.ambient.map(f32::to_bits),
            direct.ambient.map(f32::to_bits)
        );
        assert_eq!(
            sampled.sun_diffuse.map(f32::to_bits),
            direct.sun_diffuse.map(f32::to_bits)
        );
        assert_eq!(sampled.fog_end.to_bits(), direct.fog_end.to_bits());
        assert_eq!(
            sampled.fog_start_frac.to_bits(),
            direct.fog_start_frac.to_bits()
        );
        assert_eq!(sampled.fog_start_frac, -0.5, "no compatibility fog clamp");
    }

    #[test]
    fn each_query_reads_current_eye_without_animation_or_hero_state() {
        let catalog = catalog();
        let region = region();
        let read = |eye| {
            CameraLightingQuery::new(Some(&catalog), &region, eye)
                .unwrap()
                .diagnostics()
        };
        let near = read(Vec3::new(4., 5., 6.));
        let moved_or_inspection = read(Vec3::new(104., 5., 6.));
        assert_ne!(near["camera_wow"], moved_or_inspection["camera_wow"]);
        assert_ne!(near["ambient"], moved_or_inspection["ambient"]);
        assert_eq!(
            near,
            read(Vec3::new(4., 5., 6.)),
            "no cached previous query"
        );
        assert_eq!(moved_or_inspection["minute_of_day"], 720);
        assert_eq!(moved_or_inspection["used_by_renderer"], false);
        assert_eq!(
            moved_or_inspection["environment_classification"],
            "not_wired"
        );
        assert!(moved_or_inspection.get("model_light_header").is_none());
    }

    #[test]
    fn missing_catalog_or_invalid_coordinate_contract_is_explicit() {
        let catalog = catalog();
        assert!(matches!(
            CameraLightingQuery::new(None, &region(), Vec3::ZERO),
            Err(Unavailable::Catalog)
        ));
        for bad in [
            json!({}),
            json!({"map_id":-1}),
            json!({"map_id":4294967296u64}),
        ] {
            assert!(matches!(
                CameraLightingQuery::new(Some(&catalog), &bad, Vec3::ZERO),
                Err(Unavailable::Map)
            ));
        }
        for origin in [
            json!([0., 0.]),
            json!([0., 0., 0., 0.]),
            json!([0., 1e100, 0.]),
        ] {
            assert!(matches!(
                CameraLightingQuery::new(
                    Some(&catalog),
                    &json!({"map_id":1,"center_wow":origin}),
                    Vec3::ZERO
                ),
                Err(Unavailable::Origin)
            ));
        }
        assert!(matches!(
            CameraLightingQuery::new(Some(&catalog), &region(), Vec3::splat(f32::NAN)),
            Err(Unavailable::Camera)
        ));
        assert_eq!(Unavailable::Catalog.diagnostics()["status"], "unavailable");
    }
}
