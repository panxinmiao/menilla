use super::*;

#[path = "fixture.rs"]
mod fixture;

use fixture::fixture_mpq;
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_TREE: AtomicU64 = AtomicU64::new(0);

struct Tree(PathBuf);

impl Tree {
    fn new() -> Self {
        let base = std::env::temp_dir().join(format!(
            "menilla-scoped-ui-{}-{}-{:?}",
            std::process::id(),
            NEXT_TREE.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        std::fs::create_dir(&base).unwrap();
        Self(base)
    }

    fn put(&self, path: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn archive(&self, path: &str, files: &[(&str, &[u8])]) -> PathBuf {
        self.put(path, &fixture_mpq(files))
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const GLUE_TOC: &str = r"Interface\GlueXML\GlueXML.toc";
const WORLD_TOC: &str = r"Interface\FrameXML\FrameXML.toc";

#[test]
fn scoped_ui_files_use_the_winning_stock_chain_and_source_loose_priority() {
    let tree = Tree::new();
    for base in benilla_formats::VANILLA_BASE_ORDER {
        tree.archive(&format!("Selected/Data/{base}"), &[]);
    }
    tree.archive(
        "Selected/Data/interface.MPQ",
        &[(GLUE_TOC, b"base.xml"), ("archive.html", b"base archive")],
    );
    tree.archive(
        "Selected/Data/patch-2.MPQ",
        &[
            (GLUE_TOC, b"patched.xml"),
            ("archive.html", b"selected patch"),
        ],
    );
    tree.put("Selected/EULA.html", b"selected install document");
    tree.put("Selected/Data/eula.html", b"lower-priority data document");
    tree.put("Selected/Data/Credits.html", b"selected data document");
    let selected = Arc::new(Chain::open(&tree.0.join("Selected/Data")).unwrap());
    let files = StockFiles::for_stock(selected, true);
    assert_eq!(
        files.data_dir(),
        Some(
            std::path::absolute(tree.0.join("Selected/Data"))
                .unwrap()
                .as_path()
        ),
    );
    assert_eq!(files.read(GLUE_TOC).as_deref(), Some(&b"patched.xml"[..]));
    assert_eq!(
        files.read("EULA.html").as_deref(),
        Some(&b"selected install document"[..])
    );
    assert_eq!(
        files.read("credits.HTML").as_deref(),
        Some(&b"selected data document"[..])
    );
    assert_eq!(
        files.read("archive.html").as_deref(),
        Some(&b"selected patch"[..])
    );
    assert_eq!(files.read("missing.html"), None);

    let other = tree.archive(
        "Other/Data/selected.MPQ",
        &[(GLUE_TOC, b"other.xml"), ("archive.html", b"other archive")],
    );
    tree.put("Other/eula.html", b"other install document");
    let other = StockFiles::for_stock(Arc::new(Chain::open(&other).unwrap()), true);
    assert_eq!(
        other.read("eula.html").as_deref(),
        Some(&b"other install document"[..])
    );
    assert_eq!(
        other.read("archive.html").as_deref(),
        Some(&b"other archive"[..])
    );
    assert_eq!(
        other.read("Credits.html"),
        None,
        "no crossover to the first installation"
    );
}

#[test]
fn scoped_single_mpq_keeps_its_mount_and_a_failed_loose_hit_owns_the_answer() {
    let tree = Tree::new();
    let path = tree.archive(
        "Data/selected.MPQ",
        &[
            (WORLD_TOC, b"selected.xml"),
            ("blocked.html", b"archive fallback"),
        ],
    );
    tree.archive("Data/unselected.MPQ", &[("neighbour.html", b"not mounted")]);
    // Source loose archives are keyed without .MPQ. A present but corrupt one must not
    // reveal the lower archive copy, just as an indexed file that fails to open cannot.
    tree.put("blocked.html.MPQ", b"not an MPQ");
    tree.put(
        "Data/Interface/FrameXML/selected.xml",
        b"selected loose XML",
    );
    let chain = Arc::new(Chain::open(&path).unwrap());
    assert_eq!(chain.read("blocked.html").unwrap(), b"archive fallback");
    let files = StockFiles::for_stock(chain, false);
    assert_eq!(files.read("blocked.html"), None);
    assert!(files
        .read_result("blocked.html")
        .unwrap_err()
        .to_string()
        .contains("loose interface file"));
    assert_eq!(files.read("neighbour.html"), None);
    assert_eq!(
        files.read("interface/framexml/SELECTED.xml").as_deref(),
        Some(&b"selected loose XML"[..]),
    );
    tree.put("missing.html", b"only a sibling installation could answer");
    let no_toc = tree.archive("Elsewhere/unknown.MPQ", &[("data.bin", b"other")]);
    let no_toc = StockFiles::for_stock(Arc::new(Chain::open(&no_toc).unwrap()), false);
    assert_eq!(no_toc.data_dir(), None);
    assert_eq!(no_toc.read("missing.html"), None);
}

#[test]
fn scoped_ui_mount_alias_keeps_the_selected_install_documents() {
    let tree = Tree::new();
    let original = tree.archive(
        "Original/Data/selected.MPQ",
        &[
            (GLUE_TOC, b"reader.xml"),
            ("archive.html", b"original archive"),
        ],
    );
    tree.put("Original/eula.html", b"original install document");
    tree.put("Original/Data/eula.html", b"shared data document");
    tree.put("Mirror/eula.html", b"selected test document");
    let target = original.parent().unwrap();
    let alias = tree.0.join("Mirror/Data");
    #[cfg(windows)]
    {
        // PowerShell accepts PathBuf's mixed separators; cmd's mklink parses a forward
        // slash in the target as an option. Pass paths as data, without shell interpolation.
        let output = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path $env:MENILLA_UI_FIXTURE_ALIAS -Target $env:MENILLA_UI_FIXTURE_TARGET | Out-Null",
            ])
            .env("MENILLA_UI_FIXTURE_ALIAS", &alias)
            .env("MENILLA_UI_FIXTURE_TARGET", target)
            .output()
            .unwrap();
        assert!(output.status.success(), "junction fixture: {:?}", output);
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, &alias).unwrap();
    let mounted = Arc::new(Chain::open(&alias.join("selected.MPQ")).unwrap());
    let files = StockFiles::for_stock(mounted, true);
    assert_eq!(
        files.data_dir(),
        Some(std::path::absolute(&alias).unwrap().as_path()),
        "the selected mount path owns loose-file lookup",
    );
    assert_eq!(
        files.read("eula.html").as_deref(),
        Some(&b"selected test document"[..])
    );
    assert_eq!(
        files.read("archive.html").as_deref(),
        Some(&b"original archive"[..])
    );
    assert_eq!(
        std::fs::read(tree.0.join("Original/eula.html")).unwrap(),
        b"original install document"
    );
}

#[test]
fn scoped_ui_provider_loads_loose_simplehtml_without_accepting_an_agreement() {
    use benilla_ui::script::{GlueNotice, UiScript};

    let tree = Tree::new();
    let path = tree.archive("Data/selected.MPQ", &[(GLUE_TOC, b"reader.xml")]);
    tree.put(
        "eula.html",
        b"<html><body><p>Scoped reader document</p></body></html>",
    );
    let files = StockFiles::for_stock(Arc::new(Chain::open(&path).unwrap()), true);
    let mut script = UiScript::new_glue().unwrap();
    script.register_cvars([("readEULA", "0")]);
    let before = GlueNotice::ALL.map(|notice| script.glue_notice(notice));
    let document = benilla_ui::framexml::parse(
        r#"<Ui>
        <Font name="ReaderFont" font="Fonts\FRIZQT__.TTF"><FontHeight val="12"/></Font>
        <SimpleHTML name="ScopedDocument" file="eula.html">
            <Size><AbsDimension x="530" y="407"/></Size>
            <FontString inherits="ReaderFont"/>
        </SimpleHTML>
    </Ui>"#,
    )
    .unwrap();
    let report = benilla_ui::loader::load_in(
        &script,
        &document,
        "Interface/GlueXML/reader.xml",
        &|name| files.read(name),
    );
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(
        script
            .eval::<String>("local r=ScopedDocument:GetRegions(); return r:GetText()")
            .unwrap(),
        "Scoped reader document",
    );
    assert_eq!(
        GlueNotice::ALL.map(|notice| script.glue_notice(notice)),
        before
    );
    assert_eq!(script.cvar("readEULA").as_deref(), Some("0"));
    assert!(script.take_errors().is_empty());
}
