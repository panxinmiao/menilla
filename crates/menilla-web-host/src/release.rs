//! A verified, in-memory static release. Rebuilding dist cannot change bytes
//! behind a URL the running host has already advertised as immutable.
use crate::{
    conditional,
    http::{Request, Response},
    routing,
};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) struct StaticRelease {
    pub id: String,
    pub files: Value,
    entries: BTreeMap<PathBuf, Entry>,
}

struct Entry {
    bytes: Arc<[u8]>,
    etag: String,
}

impl StaticRelease {
    pub fn open(root: &Path) -> Result<Self> {
        let manifest: Value = serde_json::from_slice(
            &fs::read(root.join("release-manifest.json"))
                .context("missing Web release manifest; run scripts/Build-Web.ps1")?,
        )?;
        ensure!(
            manifest["schema_version"] == 1,
            "unsupported Web release manifest"
        );
        let id = manifest["release"]
            .as_str()
            .context("release id missing")?
            .to_owned();
        let files = manifest["files"]
            .as_object()
            .context("release files missing")?;
        ensure!(
            files.contains_key("index.html")
                && files.contains_key("boot.js")
                && files.keys().any(|name| name.ends_with("_bg.wasm")
                    && files.contains_key(&format!("{}.js", name.trim_end_matches("_bg.wasm")))),
            "incomplete Web release"
        );
        let mut entries = BTreeMap::new();
        let mut identities = BTreeMap::new();
        for (name, record) in files {
            // Use the same traversal and symlink rules as ordinary HTTP reads.
            let routing::Route::Static(relative) = routing::route(&format!("/{name}"))
                .map_err(|_| anyhow::anyhow!("invalid release path: {name}"))?
            else {
                anyhow::bail!("invalid release path: {name}");
            };
            ensure!(
                relative.to_string_lossy().replace('\\', "/") == *name
                    && !name.contains(['?', '%'])
                    && name != "release-manifest.json",
                "noncanonical release path: {name}"
            );
            let path = routing::static_file(root, &relative)?;
            let bytes = fs::read(path)?;
            let hash = format!("{:x}", Sha256::digest(&bytes));
            ensure!(
                record["sha256"].as_str() == Some(hash.as_str())
                    && record["size"].as_u64() == Some(bytes.len() as u64),
                "release file changed after build: {name}; rebuild before starting the host"
            );
            if name != "index.html" {
                identities.insert(name.clone(), format!("{name}\t{hash}\t{}\n", bytes.len()));
            }
            entries.insert(
                relative,
                Entry {
                    bytes: bytes.into(),
                    etag: format!("\"{hash}\""),
                },
            );
        }
        let canonical = identities.into_values().collect::<String>();
        ensure!(
            format!("{:x}", Sha256::digest(canonical.as_bytes())) == id,
            "Web release id does not match its file manifest"
        );
        Ok(Self {
            id,
            files: manifest["files"].clone(),
            entries,
        })
    }

    pub fn response(&self, path: &Path, request: &Request, immutable: bool) -> Response {
        // The entry embeds the ID and is intentionally excluded from that ID's
        // hash. It must never be exposed through an immutable release URL.
        if immutable && path == Path::new("index.html") {
            return Response::error(404);
        }
        let Some(entry) = self.entries.get(path) else {
            return Response::error(404);
        };
        let mut response = Response::bytes(200, routing::mime(path), entry.bytes.clone());
        response.etag = Some(entry.etag.clone());
        if immutable {
            response.cache_control = "public, max-age=31536000, immutable";
        }
        conditional(response, request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "myth-web-release-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path.canonicalize().unwrap())
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn fixture() -> (Fixture, String) {
        let dir = Fixture::new();
        let mut files = serde_json::Map::new();
        let mut canonical = String::new();
        for (path, bytes) in [
            ("boot.js", "boot"),
            ("index.html", "index"),
            ("myth_survivors.js", "glue"),
            ("myth_survivors_bg.wasm", "wasm"),
        ] {
            fs::write(dir.0.join(path), bytes).unwrap();
            let hash = format!("{:x}", Sha256::digest(bytes.as_bytes()));
            files.insert(
                path.into(),
                serde_json::json!({"sha256":hash,"size":bytes.len()}),
            );
            if path != "index.html" {
                canonical.push_str(&format!("{path}\t{hash}\t{}\n", bytes.len()));
            }
        }
        let id = format!("{:x}", Sha256::digest(canonical.as_bytes()));
        fs::write(
            dir.0.join("release-manifest.json"),
            serde_json::to_vec(&serde_json::json!({"schema_version":1,"release":id,"files":files}))
                .unwrap(),
        )
        .unwrap();
        (dir, id)
    }
    #[test]
    fn validates_manifest_and_keeps_advertised_bytes_stable_after_disk_rebuild() {
        let (dir, id) = fixture();
        let release = StaticRelease::open(&dir.0).unwrap();
        assert_eq!(release.id, id);
        fs::write(dir.0.join("boot.js"), "new build").unwrap();
        assert!(StaticRelease::open(&dir.0).is_err());
        let request = Request {
            head: false,
            target: "/boot.js".into(),
            if_none_match: None,
        };
        let response = release.response(Path::new("boot.js"), &request, true);
        assert_eq!(response.status, 200);
        assert!(response.cache_control.contains("immutable"));
        let crate::http::Body::Bytes(bytes) = response.body else {
            panic!("expected frozen bytes")
        };
        assert_eq!(&*bytes, b"boot");
    }
    #[test]
    fn unversioned_files_revalidate_and_head_uses_the_same_etag() {
        let (dir, _) = fixture();
        let release = StaticRelease::open(&dir.0).unwrap();
        let mut request = Request {
            head: true,
            target: "/boot.js".into(),
            if_none_match: None,
        };
        let response = release.response(Path::new("boot.js"), &request, false);
        assert_eq!(response.cache_control, "no-cache");
        assert_eq!(response.length, 4);
        request.if_none_match = response.etag;
        let response = release.response(Path::new("boot.js"), &request, false);
        assert_eq!(response.status, 304);
        assert!(matches!(response.body, crate::http::Body::Empty));
        assert_eq!(
            release
                .response(Path::new("missing.js"), &request, true)
                .status,
            404
        );
        assert_eq!(
            release
                .response(Path::new("index.html"), &request, true)
                .status,
            404
        );
    }
}
