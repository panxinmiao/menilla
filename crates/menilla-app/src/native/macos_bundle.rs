//! The Finder-launched test client mounts personal archives beside its own first-run notices.
use super::Options;
use anyhow::{Context, Result, bail, ensure};
use std::{
    env, fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::ErrorKind,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};

const NOTICES: [&str; 4] = ["eula.html", "tos.html", "scan.html", "contest.html"];

pub(super) fn resolve(mut options: Options) -> Result<Options> {
    let executable = env::current_exe()?;
    let Some(bundle) = executable.ancestors().nth(3) else {
        return Ok(options);
    };
    if bundle.extension().is_none_or(|ext| ext != "app")
        || executable.parent() != Some(bundle.join("Contents/MacOS").as_path())
    {
        return Ok(options);
    }
    let notices = bundle.join("Contents/Resources/TestClient");
    if !NOTICES.iter().all(|name| notices.join(name).is_file()) {
        return Ok(options);
    }
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .context("missing macOS home directory")?;
    ensure!(
        home.is_absolute(),
        "the macOS home directory must be absolute"
    );
    let support = home.join("Library/Application Support/Menilla/TestClient");
    if options.data.is_none() {
        let beside = bundle.parent().context("app has no parent directory")?;
        let data = match env::var_os("WOW_DATA") {
            Some(path) => PathBuf::from(path),
            None => [beside.join("WoW/Data"), beside.join("Data"), home.join("Games/WoW-1.12.1/Data")]
                .into_iter()
                .find(|path| path.is_dir())
                .context("找不到 WoW 1.12.1 Data。请把 Data 放在 Menilla.app 旁边，或放入 ~/Games/WoW-1.12.1/")?,
        };
        ensure!(
            data.is_dir(),
            "WoW Data directory not found: {}",
            data.display()
        );
        options.data = Some(mount(&support, &notices, &data.canonicalize()?)?);
    }
    if options.state.is_none() && options.capture.is_none() && options.check == 0. {
        options.state = Some(support.join("State"));
    }
    Ok(options)
}

fn mount(support: &Path, notices: &Path, data: &Path) -> Result<PathBuf> {
    // Each installation and app location gets its own links so switching copies
    // or starting both simultaneously cannot retarget a running client's reader.
    let mut id = DefaultHasher::new();
    (data, notices).hash(&mut id);
    let root = support.join("Mounts").join(format!("{:016x}", id.finish()));
    crate::worldview::guard_output_path(&root, data)?;
    fs::create_dir_all(&root)?;
    for (name, target) in NOTICES
        .map(|name| (name, notices.join(name)))
        .into_iter()
        .chain(std::iter::once(("Data", data.to_path_buf())))
    {
        let link = root.join(name);
        match symlink(&target, &link) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                if fs::read_link(&link).ok().as_ref() != Some(&target) {
                    bail!(
                        "existing test mount entry points elsewhere: {}",
                        link.display()
                    );
                }
            }
            Err(e) => return Err(e).with_context(|| format!("create {}", link.display())),
        }
    }
    Ok(root.join("Data"))
}
