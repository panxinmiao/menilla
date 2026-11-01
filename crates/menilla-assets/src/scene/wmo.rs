//! One source WMO read owner for render batches, rooms and both collision audiences.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::*;
use anyhow::ensure;
use benilla_formats::{self as bf, RenderSubmesh, WmoGroupHeader, WmoRoot};
use serde_json::{json, Value};
use std::sync::Arc;

pub struct PreparedWmoGroup {
    pub bytes: Arc<[u8]>,
    pub header: Option<WmoGroupHeader>,
    pub physical: CollisionMesh,
    pub camera: CollisionMesh,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn chunk(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
        [tag.as_slice(), &(data.len() as u32).to_le_bytes(), data].concat()
    }
    fn root_bytes() -> Vec<u8> {
        let mut header = [0; 64];
        header[4..8].copy_from_slice(&2u32.to_le_bytes());
        chunk(b"DHOM", &header)
    }
    fn group(x: f32, flags: u8) -> Vec<u8> {
        let mut bytes = vec![0; 68];
        let positions = [x, 0., 0., x + 1., 0., 0., x, 1., 0.];
        let positions: Vec<_> = positions.into_iter().flat_map(f32::to_le_bytes).collect();
        bytes.extend(chunk(b"TVOM", &positions));
        bytes.extend(chunk(b"IVOM", &[0, 0, 1, 0, 2, 0]));
        bytes.extend(chunk(b"YPOM", &[flags, 0]));
        chunk(b"PGOM", &bytes)
    }

    #[test]
    fn navigation_admission_reuses_groups_without_reordering_collision_audiences() {
        let root = root_bytes();
        let mut prepared =
            PreparedWmo::root_data("test.wmo", root.clone(), parse_wmo_root(&root).unwrap());
        let reads = RefCell::new(Vec::new());
        let read = |path: &str| {
            reads.borrow_mut().push(path.to_owned());
            Ok(if path.ends_with("_000.wmo") {
                group(10., 0x02)
            } else {
                group(20., 0x04)
            })
        };
        // A navigation query can request group 1 first. Full residency must read
        // only group 0 and still publish the authored group-index order.
        prepared.load_group(1, &read, false).unwrap();
        prepared.load_group(1, &read, false).unwrap();
        prepared.complete_with(&read, false).unwrap();
        prepared.complete_with(&read, false).unwrap();
        assert_eq!(*reads.borrow(), ["test_001.wmo", "test_000.wmo"]);
        assert_eq!(prepared.physical.positions[0], [10., 0., 0.]);
        assert_eq!(prepared.camera.positions[0], [20., 0., 0.]);
        assert_eq!(prepared.physical.indices, [0, 1, 2]);
        assert_eq!(prepared.camera.indices, [0, 1, 2]);
        assert_eq!(prepared.environment.groups.len(), 2);
    }
}
pub struct PreparedWmo {
    pub source: String,
    pub root_bytes: Arc<[u8]>,
    pub root: WmoRoot,
    pub groups: Vec<Option<PreparedWmoGroup>>,
    pub meshes: Vec<RenderSubmesh>,
    pub environment: crate::environment_data::WmoEnvironmentModel,
    pub physical: CollisionMesh,
    pub camera: CollisionMesh,
    pub missing_groups: Vec<String>,
    loaded: Vec<bool>,
    complete: bool,
}
fn append(to: &mut CollisionMesh, from: &CollisionMesh) {
    let base = to.positions.len() as u32;
    to.positions.extend_from_slice(&from.positions);
    to.indices.extend(from.indices.iter().map(|i| base + i));
}
impl PreparedWmo {
    /// Strict residency, matching hosts which require every authored physical/camera group.
    pub fn read(chain: &mut Chain, source: &str) -> Result<Self> {
        let bytes = chain.read(source)?;
        let root = parse_wmo_root(&bytes)?;
        Self::from_root(chain, source, bytes, root)
    }
    /// Hosts may examine original root bounds before deciding to read the groups.
    pub fn from_root(
        chain: &mut Chain,
        source: &str,
        bytes: Vec<u8>,
        root: WmoRoot,
    ) -> Result<Self> {
        Self::prepare(source, bytes, root, &|path| chain.read(path), false)
    }
    /// Pinned standalone-viewer missing-group policy; absence remains explicit.
    pub fn read_permissive(chain: &mut Chain, source: &str) -> Result<Self> {
        let bytes = chain.read(source)?;
        let root = parse_wmo_root(&bytes)?;
        Self::prepare(source, bytes, root, &|path| chain.read(path), true)
    }
    /// Root-only cold stage, so a host can retain its existing bounds/nav admission before group I/O.
    pub fn root(chain: &mut Chain, source: &str) -> Result<Self> {
        let bytes = chain.read(source)?;
        let root = parse_wmo_root(&bytes)?;
        Ok(Self::root_data(source, bytes, root))
    }
    fn root_data(source: &str, bytes: Vec<u8>, root: WmoRoot) -> Self {
        let environment = environment_extract::model(source, &bytes, &root);
        let count = root.group_count() as usize;
        Self {
            source: source.into(),
            root_bytes: bytes.into(),
            root,
            groups: (0..count).map(|_| None).collect(),
            meshes: vec![],
            environment,
            physical: CollisionMesh {
                positions: vec![],
                indices: vec![],
            },
            camera: CollisionMesh {
                positions: vec![],
                indices: vec![],
            },
            missing_groups: vec![],
            loaded: vec![false; count],
            complete: false,
        }
    }
    fn prepare(
        source: &str,
        bytes: Vec<u8>,
        root: WmoRoot,
        read: &dyn Fn(&str) -> Result<Vec<u8>>,
        allow_missing: bool,
    ) -> Result<Self> {
        let mut result = Self::root_data(source, bytes, root);
        result.complete_with(read, allow_missing)?;
        Ok(result)
    }
    pub fn ensure_group(&mut self, chain: &mut Chain, index: usize) -> Result<&PreparedWmoGroup> {
        self.load_group(index, &|path| chain.read(path), false)?;
        self.groups[index]
            .as_ref()
            .context("required WMO group missing")
    }
    fn load_group(
        &mut self,
        index: usize,
        read: &dyn Fn(&str) -> Result<Vec<u8>>,
        allow_missing: bool,
    ) -> Result<()> {
        ensure!(index < self.groups.len(), "WMO group index outside root");
        if self.loaded[index] {
            return Ok(());
        }
        let stem = self
            .source
            .get(..self.source.len().saturating_sub(4))
            .context("WMO suffix missing")?;
        ensure!(
            self.source.to_ascii_lowercase().ends_with(".wmo"),
            "not a WMO source: {}",
            self.source
        );
        let path = format!("{stem}_{index:03}.wmo");
        let data = match read(&path) {
            Ok(data) => data,
            Err(_error) if allow_missing => {
                self.missing_groups.push(path);
                self.loaded[index] = true;
                return Ok(());
            }
            Err(error) => return Err(error).with_context(|| format!("source WMO group {path}")),
        };
        environment_extract::group(&mut self.environment, index as u32, &data);
        let mut physical = CollisionMesh {
            positions: vec![],
            indices: vec![],
        };
        let mut camera = CollisionMesh {
            positions: vec![],
            indices: vec![],
        };
        accumulate_wmo_group_collision(&data, &mut physical.positions, &mut physical.indices);
        accumulate_wmo_group_camera_collision(&data, &mut camera.positions, &mut camera.indices);
        self.groups[index] = Some(PreparedWmoGroup {
            header: bf::wmo_group_header(&data),
            bytes: data.into(),
            physical,
            camera,
        });
        self.loaded[index] = true;
        Ok(())
    }
    pub fn complete(&mut self, chain: &mut Chain) -> Result<()> {
        self.complete_with(&|path| chain.read(path), false)
    }
    fn complete_with(
        &mut self,
        read: &dyn Fn(&str) -> Result<Vec<u8>>,
        allow_missing: bool,
    ) -> Result<()> {
        if self.complete {
            return Ok(());
        }
        for index in 0..self.groups.len() {
            self.load_group(index, read, allow_missing)?;
        }
        self.meshes.clear();
        self.physical.positions.clear();
        self.physical.indices.clear();
        self.camera.positions.clear();
        self.camera.indices.clear();
        for (index, group) in self.groups.iter().enumerate() {
            let Some(group) = group else { continue };
            let mut batches = bf::wmo_group_submeshes(&group.bytes, &self.root)?;
            for batch in &mut batches {
                batch.wmo_group = Some(index as u16)
            }
            self.meshes.extend(batches);
            append(&mut self.physical, &group.physical);
            append(&mut self.camera, &group.camera);
        }
        environment_extract::finish_model(&mut self.environment);
        self.complete = true;
        Ok(())
    }
    pub fn append_rooms(&self, placement: &RoomPlacement<'_>, rooms: &mut Vec<Value>) {
        for (index, group) in self.groups.iter().enumerate() {
            if let Some(group) = group {
                if let Some(room) = placement.group(index as u32, &group.bytes, &self.root) {
                    rooms.push(room)
                }
            }
        }
    }
    pub fn decode_model(&self, chain: &mut Chain) -> Result<crate::DecodedModel> {
        ensure!(
            self.complete,
            "WMO groups must complete before model decode"
        );
        crate::model_prepare::decode_wmo_meshes(chain, &self.source, &self.meshes)
    }
    pub fn diagnostics(&self) -> Value {
        json!({"source":self.source,"root_reads":1,"group_reads":self.groups.iter().flatten().count(),
        "source_bytes":self.root_bytes.len()+self.groups.iter().flatten().map(|g|g.bytes.len()).sum::<usize>(),"render_batches":self.meshes.len(),
        "physical_triangles":self.physical.indices.len()/3,"camera_triangles":self.camera.indices.len()/3,"missing_groups":self.missing_groups})
    }
}
