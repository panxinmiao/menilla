use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Route {
    Release,
    Index,
    Asset(String),
    Static(PathBuf),
    VersionedIndex(String),
    VersionedAsset(String, String),
    VersionedStatic(String, PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RouteError {
    Malformed,
    Forbidden,
}

fn percent_decode(text: &str) -> Result<String, RouteError> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = |byte: u8| (byte as char).to_digit(16).map(|digit| digit as u8);
            let high = bytes
                .get(i + 1)
                .copied()
                .and_then(hex)
                .ok_or(RouteError::Malformed)?;
            let low = bytes
                .get(i + 2)
                .copied()
                .and_then(hex)
                .ok_or(RouteError::Malformed)?;
            decoded.push((high << 4) | low);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    let decoded = String::from_utf8(decoded).map_err(|_| RouteError::Malformed)?;
    if decoded.chars().any(char::is_control) {
        return Err(RouteError::Malformed);
    }
    Ok(decoded)
}

pub(crate) fn route(target: &str) -> Result<Route, RouteError> {
    if target.len() > 4096
        || !target.starts_with('/')
        || target.starts_with("//")
        || target.contains('#')
    {
        return Err(RouteError::Malformed);
    }
    let path = percent_decode(target.split('?').next().unwrap_or(target))?;
    if path == "/release.json" {
        return Ok(Route::Release);
    }
    if let Some(versioned) = path.strip_prefix("/releases/") {
        let (version, rest) = versioned.split_once('/').ok_or(RouteError::Malformed)?;
        validate_version(version)?;
        return Ok(Route::VersionedStatic(
            version.to_owned(),
            static_path(rest)?,
        ));
    }
    if let Some(versioned) = path.strip_prefix("/packs/") {
        let (version, rest) = versioned.split_once('/').ok_or(RouteError::Malformed)?;
        validate_version(version)?;
        if rest == "data/__index" {
            return Ok(Route::VersionedIndex(version.to_owned()));
        }
        let name = rest.strip_prefix("data/").ok_or(RouteError::Forbidden)?;
        return Ok(Route::VersionedAsset(version.to_owned(), asset_name(name)?));
    }
    if path == "/data/__index" {
        return Ok(Route::Index);
    }
    if let Some(name) = path.strip_prefix("/data/") {
        return Ok(Route::Asset(asset_name(name)?));
    }
    if path == "/data" || path.contains(['\\', ':']) {
        return Err(RouteError::Forbidden);
    }
    Ok(Route::Static(static_path(
        path.strip_prefix('/').ok_or(RouteError::Malformed)?,
    )?))
}

fn validate_version(version: &str) -> Result<(), RouteError> {
    if version.len() == 64
        && version
            .bytes()
            .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase())
    {
        Ok(())
    } else {
        Err(RouteError::Malformed)
    }
}

fn asset_name(name: &str) -> Result<String, RouteError> {
    let name = name.replace('/', "\\");
    if name.is_empty()
        || name.contains(':')
        || name.split('\\').any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(RouteError::Forbidden);
    }
    Ok(name)
}

fn static_path(relative: &str) -> Result<PathBuf, RouteError> {
    if relative.contains(['\\', ':']) {
        return Err(RouteError::Forbidden);
    }
    let relative = if relative.is_empty() {
        "index.html"
    } else {
        relative
    };
    let mut file = PathBuf::new();
    for part in relative.split('/') {
        if matches!(part, "" | "." | "..") {
            return Err(RouteError::Forbidden);
        }
        file.push(part);
    }
    Ok(file)
}

/// The root has already been canonicalized at startup. Canonicalizing the
/// existing leaf also rejects symlinks/junctions that escape the web root.
pub(crate) fn static_file(root: &Path, relative: &Path) -> std::io::Result<PathBuf> {
    let file = root.join(relative).canonicalize()?;
    if !file.starts_with(root) || !file.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "static path outside web root or not a file",
        ));
    }
    Ok(file)
}

pub(crate) fn mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "wasm" => "application/wasm",
        "json" | "map" => "application/json; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_encoded_mpq_names_preserve_backslashes_and_utf8_without_query_aliases() {
        assert_eq!(
            route("/data/World%5CMaps%5CAzeroth%5CAzeroth.wdt?v=1"),
            Ok(Route::Asset(r"World\Maps\Azeroth\Azeroth.wdt".into()))
        );
        assert_eq!(
            route("/data/Interface%2FIcons%2FSpell_Fire.blp"),
            Ok(Route::Asset(r"Interface\Icons\Spell_Fire.blp".into()))
        );
        assert_eq!(
            route("/data/%E4%B8%AD%E6%96%87.blp"),
            Ok(Route::Asset("中文.blp".into()))
        );
        assert_eq!(route("/data/a+b.blp"), Ok(Route::Asset("a+b.blp".into())));
        assert_eq!(route("/data/__index"), Ok(Route::Index));
    }

    #[test]
    fn malformed_encodings_and_cross_platform_traversal_are_rejected() {
        for target in [
            "/%",
            "/%0",
            "/%GG",
            "/%FF",
            "/data/a%00b",
            "/a%0d%0ab",
            "http://example.org/a",
            "//server/file",
        ] {
            assert_eq!(route(target), Err(RouteError::Malformed), "{target}");
        }
        for target in [
            "/../secret",
            "/%2e%2e/secret",
            "/a/./b",
            "/a%5C..%5Csecret",
            "/C%3A/secret",
            "/data/..%5Csecret",
            "/data/a%5C%5Cb",
            "/data/C%3A%5Csecret",
            "/data/",
        ] {
            assert_eq!(route(target), Err(RouteError::Forbidden), "{target}");
        }
    }

    #[test]
    fn root_and_nested_files_are_exact_routes_without_spa_fallback() {
        assert_eq!(route("/?v=2"), Ok(Route::Static("index.html".into())));
        assert_eq!(
            route("/pkg/game_bg.wasm"),
            Ok(Route::Static("pkg/game_bg.wasm".into()))
        );
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .canonicalize()
            .unwrap();
        assert!(static_file(&root, Path::new("Cargo.toml"))
            .unwrap()
            .ends_with("Cargo.toml"));
        assert_eq!(
            static_file(&root, Path::new("this-file-does-not-exist.wasm"))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotFound
        );
        assert_eq!(
            static_file(&root, Path::new("../menilla-app/Cargo.toml"))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn browser_code_and_asset_mimes_are_explicit() {
        for (name, expected) in [
            ("GAME.WASM", "application/wasm"),
            ("game.js", "text/javascript; charset=utf-8"),
            ("index.html", "text/html; charset=utf-8"),
            ("a.blp", "application/octet-stream"),
        ] {
            assert_eq!(mime(Path::new(name)), expected);
        }
    }

    #[test]
    fn versioned_routes_preserve_resource_identity_and_reject_traversal() {
        let id = "a".repeat(64);
        assert_eq!(
            route(&format!("/releases/{id}/snippets/test/inline0.js")),
            Ok(Route::VersionedStatic(
                id.clone(),
                "snippets/test/inline0.js".into()
            ))
        );
        assert_eq!(
            route(&format!("/packs/{id}/data/World%5CMaps%5CAzeroth.wdt")),
            Ok(Route::VersionedAsset(
                id.clone(),
                r"World\Maps\Azeroth.wdt".into()
            ))
        );
        assert_eq!(
            route(&format!("/packs/{id}/data/__index")),
            Ok(Route::VersionedIndex(id.clone()))
        );
        assert_eq!(route("/release.json"), Ok(Route::Release));
        for path in [
            format!("/releases/{id}/%2e%2e/secret"),
            format!("/packs/{id}/data/a%5C..%5Cb"),
            format!("/releases/{id}/C%3A/secret"),
        ] {
            assert_eq!(route(&path), Err(RouteError::Forbidden));
        }
        assert_eq!(route("/releases/stale/boot.js"), Err(RouteError::Malformed));
    }
}
