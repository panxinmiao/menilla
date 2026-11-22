//! Immutable per-collider preparation, like the source's entity-owned colliders.
//! A GO epoch must not rebuild unchanged resident terrain/WMO triangle BVHs.
use super::{BodyMesh, BodyShape, GeometryError};
use crate::Vec3;
use parry3d::shape::{SharedShape, TriMesh};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, OnceLock, Weak},
};

pub(super) struct PreparedBody {
    source: BodyMesh,
    pub shape: SharedShape,
    digest: OnceLock<u64>,
}
impl PreparedBody {
    pub(super) fn shape_digest(&self) -> u64 {
        *self.digest.get_or_init(|| shape_digest(&self.source.shape))
    }
}
pub(super) type Cache = HashMap<u64, Vec<Weak<PreparedBody>>>;

pub(super) fn lock_cache() -> MutexGuard<'static, Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Cache::new())).lock().unwrap()
}

pub(super) fn cache() -> MutexGuard<'static, Cache> {
    let mut cache = lock_cache();
    // Only live BodyWorlds retain shapes or source vertices. Dead publications
    // leave at most their weak metadata until the next preparation begins.
    cache.retain(|_, bucket| {
        bucket.retain(|entry| entry.strong_count() != 0);
        !bucket.is_empty()
    });
    cache
}

pub(super) fn prepare(
    mesh: &BodyMesh,
    cache: &mut Cache,
) -> Result<(Arc<PreparedBody>, bool), GeometryError> {
    let key = fingerprint(mesh);
    if let Some(found) = lookup(cache, key, mesh) {
        return Ok((found, true));
    }
    let prepared = build(mesh)?;
    publish(cache, key, &prepared);
    Ok((prepared, false))
}

pub(super) fn lookup(cache: &Cache, key: u64, mesh: &BodyMesh) -> Option<Arc<PreparedBody>> {
    cache.get(&key)?.iter().find_map(|entry| {
        let entry = entry.upgrade()?;
        // Bucket hashes are only a lookup aid. Keep the full source comparison.
        (entry.source == *mesh).then_some(entry)
    })
}

pub(super) fn build(mesh: &BodyMesh) -> Result<Arc<PreparedBody>, GeometryError> {
    let shape = match &mesh.shape {
        BodyShape::Triangles(triangles) => {
            let vertices = triangles
                .iter()
                .flatten()
                .map(|p| Vec3::from_array(*p))
                .collect();
            let indices = (0..triangles.len())
                .map(|i| {
                    let i = i as u32 * 3;
                    [i, i + 1, i + 2]
                })
                .collect();
            SharedShape::new(
                TriMesh::new(vertices, indices)
                    .map_err(|e| GeometryError(format!("body {}: {e}", mesh.source_id)))?,
            )
        }
        BodyShape::ConvexHull(points) => {
            let points: Vec<_> = points.iter().map(|p| Vec3::from_array(*p)).collect();
            SharedShape::convex_hull(&points).ok_or_else(|| {
                GeometryError(format!("body {} has no convex hull", mesh.source_id))
            })?
        }
    };
    Ok(Arc::new(PreparedBody {
        source: mesh.clone(),
        shape,
        digest: OnceLock::new(),
    }))
}

pub(super) fn publish(cache: &mut Cache, key: u64, prepared: &Arc<PreparedBody>) {
    cache.entry(key).or_default().push(Arc::downgrade(prepared));
}

pub(super) fn fingerprint(mesh: &BodyMesh) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut word = |value: u64| {
        for byte in value.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
    };
    word(mesh.source_id);
    word(mesh.audience as u64);
    word(shape_digest(&mesh.shape));
    hash
}

fn shape_digest(shape: &BodyShape) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut word = |value: u64| {
        for byte in value.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
    };
    hash_shape(shape, &mut word);
    hash
}

pub(super) fn hash_shape(shape: &BodyShape, word: &mut impl FnMut(u64)) {
    match shape {
        BodyShape::Triangles(triangles) => {
            word(0);
            word(triangles.len() as u64);
            for value in triangles.iter().flatten().flatten() {
                word(u64::from(value.to_bits()));
            }
        }
        BodyShape::ConvexHull(points) => {
            word(1);
            word(points.len() as u64);
            for value in points.iter().flatten() {
                word(u64::from(value.to_bits()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collision::BodyAudience;

    #[test]
    fn a_hash_bucket_never_substitutes_a_different_face_identity_or_transform() {
        let mesh = BodyMesh {
            source_id: 7,
            audience: BodyAudience::WmoWalk,
            shape: BodyShape::Triangles(vec![[[0., 0., 0.], [0., 0., 1.], [1., 0., 0.]]].into()),
        };
        let mut cache = Cache::new();
        let (first, reused) = prepare(&mesh, &mut cache).unwrap();
        assert!(!reused);
        let (same, reused) = prepare(&mesh, &mut cache).unwrap();
        assert!(reused && Arc::ptr_eq(&first, &same));
        let mut moved = mesh.clone();
        let BodyShape::Triangles(faces) = &mut moved.shape else {
            unreachable!()
        };
        Arc::make_mut(faces)[0][0][0] = 2.;
        // Deliberately force an unrelated entry into the wanted hash bucket.
        cache
            .entry(fingerprint(&moved))
            .or_default()
            .push(Arc::downgrade(&first));
        let (other, reused) = prepare(&moved, &mut cache).unwrap();
        assert!(!reused && !Arc::ptr_eq(&first, &other));
        let mut reversed = mesh.clone();
        let BodyShape::Triangles(faces) = &mut reversed.shape else {
            unreachable!()
        };
        Arc::make_mut(faces)[0].swap(1, 2);
        assert!(
            !prepare(&reversed, &mut cache).unwrap().1,
            "backface order is authoritative"
        );
        let mut renamed = mesh;
        renamed.source_id += 1;
        assert!(
            !prepare(&renamed, &mut cache).unwrap().1,
            "source tie identity is authoritative"
        );
    }
}
