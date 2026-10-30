//! Reusable WebGPU host: versioned MPQ file reads and verified immutable static releases.
//! The caller owns bundle policy; this crate has no game marker or content catalogue.
mod http;
mod release;
mod routing;

use anyhow::{ensure, Context, Result};
use benilla_formats::Chain;
use http::{Body, Request, Response};
use release::StaticRelease;
use routing::{Route, RouteError};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
    time::Duration,
};

const WORKERS: usize = 4;

pub struct Config {
    pub www: PathBuf,
    pub bind: SocketAddr,
}

/// A read-only patch chain and the caller's stable content identity.
/// Additional release attributes must describe this same chain (e.g. inventory SHA256).
pub struct AssetSource {
    pub chain: Chain,
    pub version: String,
    pub attributes: serde_json::Map<String, serde_json::Value>,
}

fn asset_attributes(
    version: &str,
    mut values: serde_json::Map<String, serde_json::Value>,
) -> serde_json::Value {
    values.insert("version".into(), version.into());
    serde_json::Value::Object(values)
}

struct Host {
    chain: Chain,
    root: PathBuf,
    index: Arc<[u8]>,
    etag: String,
    asset_version: String,
    release: StaticRelease,
    release_json: Arc<[u8]>,
    release_etag: String,
}

impl Host {
    fn open(source: AssetSource, www: &Path) -> Result<Self> {
        let root = www.canonicalize().with_context(|| {
            format!(
                "opening web root {}; build the Web client first",
                www.display()
            )
        })?;
        ensure!(root.is_dir(), "--www must be a directory");
        let release = StaticRelease::open(&root)?;
        let AssetSource {
            chain,
            version: asset_version,
            attributes,
        } = source;
        ensure!(
            !asset_version.is_empty()
                && asset_version
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-'),
            "invalid asset version"
        );
        let mut entries = chain.list()?;
        ensure!(
            !entries.is_empty(),
            "standalone bundle has no readable file index"
        );
        entries.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        });
        let index = serde_json::to_vec(
            &entries
                .into_iter()
                .map(|entry| json!({"name":entry.name.replace('/',"\\"),"size":entry.size}))
                .collect::<Vec<_>>(),
        )?;
        let etag = format!("\"{asset_version}\"");
        let release_json = serde_json::to_vec(&json!({
            "schema_version": 1,
            "release": release.id,
            "static_base": format!("releases/{}/", release.id),
            "data_base": format!("packs/{asset_version}/data"),
            "assets": asset_attributes(&asset_version, attributes),
            "files": release.files,
        }))?;
        let release_etag = format!("\"{:x}\"", Sha256::digest(&release_json));
        Ok(Self {
            chain,
            root,
            index: index.into(),
            etag,
            asset_version,
            release,
            release_json: release_json.into(),
            release_etag,
        })
    }

    fn response(&self, request: &Request) -> Response {
        match routing::route(&request.target) {
            Err(RouteError::Malformed) => Response::error(400),
            Err(RouteError::Forbidden) => Response::error(403),
            Ok(Route::Release) => {
                let mut response = Response::bytes(
                    200,
                    "application/json; charset=utf-8",
                    self.release_json.clone(),
                );
                response.etag = Some(self.release_etag.clone());
                conditional(response, request)
            }
            Ok(Route::Index) => self.index(request, false),
            Ok(Route::Asset(name)) => self.asset(&name, request, false),
            Ok(Route::Static(relative)) => self.release.response(&relative, request, false),
            Ok(Route::VersionedStatic(version, relative)) => {
                versioned(&self.release.id, &version, || {
                    self.release.response(&relative, request, true)
                })
            }
            Ok(Route::VersionedIndex(version)) => {
                versioned(&self.asset_version, &version, || self.index(request, true))
            }
            Ok(Route::VersionedAsset(version, name)) => {
                versioned(&self.asset_version, &version, || {
                    self.asset(&name, request, true)
                })
            }
        }
    }

    fn index(&self, request: &Request, immutable: bool) -> Response {
        let mut response =
            Response::bytes(200, "application/json; charset=utf-8", self.index.clone());
        response.etag = Some(self.etag.clone());
        response.cache_control = cache_control(immutable);
        conditional(response, request)
    }

    fn asset(&self, name: &str, request: &Request, immutable: bool) -> Response {
        let archive = match self.chain.archive_for(name) {
            Ok(archive) => archive,
            Err(_) => return Response::error(404),
        };
        let Some(size) = archive.file_size(name) else {
            return Response::error(404);
        };
        let response = Response {
            status: 200,
            content_type: "application/octet-stream",
            length: u64::from(size),
            body: Body::Empty,
            etag: Some(self.etag.clone()),
            cache_control: cache_control(immutable),
        };
        let mut response = conditional(response, request);
        if request.head || response.status == 304 {
            return response;
        }
        match archive.read_file(name) {
            Ok(bytes) => {
                response.length = bytes.len() as u64;
                response.body = Body::Bytes(bytes.into());
                response
            }
            Err(error) => {
                eprintln!("Asset read failed for {name}: {error}");
                Response::error(500)
            }
        }
    }
}

fn cache_control(immutable: bool) -> &'static str {
    if immutable {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    }
}

fn versioned(current: &str, requested: &str, make_response: impl FnOnce() -> Response) -> Response {
    if current != requested {
        return Response::error(409);
    }
    make_response()
}

fn conditional(mut response: Response, request: &Request) -> Response {
    if let (Some(current), Some(received)) = (&response.etag, &request.if_none_match) {
        if received.split(',').map(str::trim).any(|etag| {
            etag.strip_prefix("W/").unwrap_or(etag) == current.strip_prefix("W/").unwrap_or(current)
                || etag == "*"
        }) {
            response.status = 304;
            response.body = Body::Empty;
            // 304 is bodyless. Content-Length, if sent, still describes the
            // selected representation, not the omitted response body.
        }
    }
    response
}

fn handle(mut stream: TcpStream, host: &Host) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let (response, head) = match http::read_request(&mut stream) {
        Ok(request) => (host.response(&request), request.head),
        Err(status) => (Response::error(status), false),
    };
    if let Err(error) = response.send(&mut stream, head) {
        if !matches!(
            error.kind(),
            std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
        ) {
            eprintln!("HTTP connection failed: {error}");
        }
    }
}

pub fn serve(config: Config, source: AssetSource) -> Result<()> {
    let host = Arc::new(Host::open(source, &config.www)?);
    let listener =
        TcpListener::bind(config.bind).with_context(|| format!("binding {}", config.bind))?;
    let (send, receive) = mpsc::sync_channel::<TcpStream>(WORKERS * 4);
    let receive = Arc::new(Mutex::new(receive));
    for worker in 0..WORKERS {
        let receive = receive.clone();
        let host = host.clone();
        std::thread::Builder::new()
            .name(format!("web-host-{worker}"))
            .spawn(move || {
                while let Some(stream) = next_request(&receive) {
                    handle(stream, &host);
                }
            })?;
    }
    println!("Menilla Web: http://{}/", listener.local_addr()?);
    println!(
        "Static root: {}; assets: /data/__index and /data/<encoded MPQ name>",
        host.root.display()
    );
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => send.send(stream).context("HTTP worker queue stopped")?,
            Err(error) => eprintln!("HTTP accept failed: {error}"),
        }
    }
    Ok(())
}

fn next_request(queue: &Mutex<mpsc::Receiver<TcpStream>>) -> Option<TcpStream> {
    // Drop the receiver mutex before servicing a socket; holding a temporary
    // guard in a while-let condition would serialize the entire worker pool.
    queue.lock().expect("request queue lock").recv().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conditional_reads_are_bodyless_without_changing_asset_mime_or_cache_identity() {
        let request = Request {
            head: false,
            target: "/data/a.blp".into(),
            if_none_match: Some("\"old\", W/\"snapshot\"".into()),
        };
        let mut response = Response::bytes(200, "application/octet-stream", b"payload".as_slice());
        response.etag = Some("W/\"snapshot\"".into());
        let response = conditional(response, &request);
        assert_eq!(response.status, 304);
        assert!(matches!(response.body, Body::Empty));
        assert_eq!(response.content_type, "application/octet-stream");
        assert_eq!(response.etag.as_deref(), Some("W/\"snapshot\""));
    }
    #[test]
    fn old_versions_never_return_new_bytes_or_cache_the_mismatch() {
        let response = versioned("current", "previous", || {
            panic!("must not read the new representation")
        });
        assert_eq!(response.status, 409);
        assert_eq!(response.cache_control, "no-store");
        let response = versioned("current", "current", || {
            Response::bytes(200, "application/wasm", b"current".as_slice())
        });
        assert_eq!(response.status, 200);
    }
}
