//! HTTP transport adapted from the pinned community wenilla implementation.
//! See the package README and UPSTREAM.json for source provenance.

/// Encode one complete MPQ name exactly like JavaScript `encodeURIComponent`.
/// Backslashes stay part of this one encoded URL component, not URL directories.
pub fn encode_name(name: &str) -> String {
    const UNRESERVED: &[u8] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_.!~*'()";
    let mut out = String::with_capacity(name.len());
    for &byte in name.as_bytes() {
        if UNRESERVED.contains(&byte) {
            out.push(byte as char);
        } else {
            use std::fmt::Write;
            write!(out, "%{byte:02X}").expect("write into String");
        }
    }
    out
}

/// Build-time manifest capture only. With the feature off (the runtime default),
/// the native Chain contains no environment lookup, filesystem write or branch.
#[cfg(all(feature = "asset-trace", not(target_arch = "wasm32")))]
pub(crate) fn trace_native_read(name: &str) {
    use std::io::Write;
    let Some(path) = std::env::var_os("MYTH_WEB_ASSET_TRACE").filter(|path| !path.is_empty())
    else {
        return;
    };
    let write = || -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        writeln!(file, "{}", name.replace('/', "\\").to_ascii_lowercase())
    };
    if let Err(error) = write() {
        // Capturing a manifest must never change whether a real asset read succeeds.
        eprintln!("web asset read trace could not append a name: {error}");
    }
}

#[cfg(target_arch = "wasm32")]
mod wasm {
    use anyhow::{ensure, Context, Result};
    use std::path::Path;
    use wasm_bindgen::JsValue;
    use web_sys::{Url, XmlHttpRequest};

    /// Resolve a data-service URL relative to the page, including its subpath.
    /// Callers pass a URL or URL-relative path, never a native filesystem path.
    pub fn data_base(path: &Path) -> Result<String> {
        let page = if let Some(window) = web_sys::window() {
            window
                .document()
                .context("browser document is unavailable")?
                .base_uri()
                .map_err(js_err)?
                .context("document.baseURI is unavailable")?
        } else {
            // Dedicated workers have no Window/Document. The request uses an
            // absolute data URL, while location remains a valid URL fallback.
            let location = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("location"))
                .map_err(js_err)?;
            js_sys::Reflect::get(&location, &JsValue::from_str("href"))
                .map_err(js_err)?
                .as_string()
                .context("worker location.href is unavailable")?
        };
        let requested = path.to_str().context("asset data URL must be UTF-8")?;
        let requested = if requested.is_empty() || requested == "." {
            "./data/"
        } else {
            requested
        };
        ensure!(
            !requested.contains('\\'),
            "asset data source must be a URL, not a Windows path"
        );
        let url = Url::new_with_base(requested, &page).map_err(js_err)?;
        ensure!(
            matches!(url.protocol().as_str(), "http:" | "https:"),
            "asset data source must use HTTP(S)"
        );
        ensure!(
            url.search().is_empty() && url.hash().is_empty(),
            "asset data source must not have a query or fragment; version it in the URL path"
        );
        let base = url.href();
        Ok(base.trim_end_matches('/').to_string())
    }

    /// Return raw file bytes without converting their non-ASCII bytes to UTF-8.
    /// Sync XHR cannot use responseType=arraybuffer on the main browser thread.
    pub fn fetch_sync(url: &str) -> std::io::Result<Vec<u8>> {
        // Worker-only optional read-set capture. It is a scheduling hint, never
        // a substitute for the authoritative index or an asset failure.
        if let Ok(callback) = js_sys::Reflect::get(&js_sys::global(), &"__myth_asset_read".into()) {
            if let Some(callback) = wasm_bindgen::JsCast::dyn_ref::<js_sys::Function>(&callback) {
                let _ = callback.call1(&JsValue::NULL, &url.into());
            }
        }
        let xhr = XmlHttpRequest::new().map_err(js_err)?;
        xhr.open_with_async("GET", url, false).map_err(js_err)?;
        let worker = web_sys::window().is_none();
        if worker {
            // Dedicated Workers support binary synchronous responses. Avoid
            // building and iterating a UTF-16 string for every texture/model.
            xhr.set_response_type(web_sys::XmlHttpRequestResponseType::Arraybuffer);
            xhr.set_timeout(30_000);
        } else {
            xhr.override_mime_type("text/plain; charset=x-user-defined")
                .map_err(js_err)?;
        }
        xhr.send().map_err(js_err)?;
        match xhr.status().map_err(js_err)? {
            200 if worker => Ok(js_sys::Uint8Array::new(&xhr.response().map_err(js_err)?).to_vec()),
            200 => {
                let text = xhr.response_text().map_err(js_err)?.unwrap_or_default();
                Ok(text
                    .chars()
                    .map(|value| (value as u32 & 0xff) as u8)
                    .collect())
            }
            404 => Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("asset not found: {url}"),
            )),
            status => Err(std::io::Error::other(format!(
                "asset request {url}: HTTP {status}"
            ))),
        }
    }

    fn js_err(value: JsValue) -> std::io::Error {
        std::io::Error::other(format!("browser asset transport: {value:?}"))
    }
}

#[cfg(target_arch = "wasm32")]
pub use wasm::{data_base, fetch_sync};

#[cfg(test)]
mod tests {
    use super::encode_name;

    #[test]
    fn names_are_one_binary_safe_url_component() {
        assert_eq!(
            encode_name("Interface\\Icons\\a b.blp"),
            "Interface%5CIcons%5Ca%20b.blp"
        );
        assert_eq!(
            encode_name("地图/中文.blp"),
            "%E5%9C%B0%E5%9B%BE%2F%E4%B8%AD%E6%96%87.blp"
        );
        assert_eq!(encode_name("a%?#\0"), "a%25%3F%23%00");
        assert_eq!(encode_name("AZaz09-_.!~*'()"), "AZaz09-_.!~*'()");
    }
}
