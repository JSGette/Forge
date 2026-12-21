//! Recreate a source workspace and install the registered Rust distribution.
use super::*;
use rules_rs::TRIPLE;
const SOURCES: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/sources.rs"));
const PINS: &str = match (platform::MACOS, platform::ARM) {
    (true, true) => include_str!("rust-aarch64-apple-darwin.lock"),
    (true, false) => include_str!("rust-x86_64-apple-darwin.lock"),
    (false, true) => include_str!("rust-aarch64-unknown-linux-gnu.lock"),
    (false, false) => include_str!("rust.lock"),
};

pub fn sources(root: &Path) -> Result<(PathBuf, J)> {
    let digest = sha(serde_json::to_vec(SOURCES)?);
    let path = root.join(format!("forge-{digest}"));
    if !path.is_dir() {
        stage(&path, |dir| {
            for &(name, content) in SOURCES {
                let file = dir.join(relative(name)?);
                fs::create_dir_all(file.parent().unwrap())?;
                fs::write(file, content)?;
            }
            Ok(())
        })?;
    }
    for &(name, content) in SOURCES {
        ensure!(
            fs::read(path.join(name))? == content.as_bytes(),
            "corrupt embedded source {name}"
        );
    }
    Ok((
        path,
        json!({"name":"forge","embedded":true,"sha256":digest,"files":SOURCES.len()}),
    ))
}

fn extract(file: &Path, archive: &str, component: &str, dir: &Path) -> Result<()> {
    let reader = lzma_rust2::XzReader::new(std::io::BufReader::new(fs::File::open(file)?), false);
    let mut tar = tar::Archive::new(reader);
    let prefix = Path::new(archive).join(component);
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?;
        let Ok(name) = path.strip_prefix(&prefix) else {
            continue;
        };
        if name.as_os_str().is_empty() || name == Path::new("manifest.in") {
            continue;
        }
        let target = dir.join(relative(name.to_str().context("non-UTF8 Rust path")?)?);
        fs::create_dir_all(target.parent().unwrap())?;
        entry.unpack(&target)?;
    }
    Ok(())
}

pub fn provision(cfg: &mut Config) -> Result<()> {
    telemetry::phase("forge.toolchains.rust");
    let events = super::super::root(cfg, &mut BTreeMap::new())?;
    let (registration, tc) = rules_rs::select(cfg, &events)?;
    let version = s(&tc["version"]);
    let mut components = json!({});
    for line in PINS.lines() {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        let [v, date, component, digest] = fields.as_slice() else {
            bail!("invalid rust.lock")
        };
        if *v != version {
            continue;
        }
        let archive = format!("{component}-{v}-{TRIPLE}");
        let url = format!("https://static.rust-lang.org/dist/{date}/{archive}.tar.xz");
        components[*component] = json!({"archive":archive,"url":url,"sha256":digest});
    }
    ensure!(
        components.as_object().unwrap().len() == 3,
        "no pinned Rust toolchain for {version} on {TRIPLE}"
    );
    let info = json!({"registration":registration,"version":version,"triple":TRIPLE,"components":components});
    let key = sha(serde_json::to_vec(&components)?);
    let base = cfg.tools.join("rules_rs");
    cfg.tools = base.join(&key);
    fs::create_dir_all(&cfg.tools)?;
    let guard = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(cfg.tools.join(".lock"))?;
    guard.lock()?;
    let dest = cfg.tools.join("rust");
    if !dest.is_dir() {
        let downloads = fetch::Downloads::new(
            base.join("downloads"),
            cfg.modules.offline,
            sandbox::CA.get().map(Vec::as_slice),
        )?;
        telemetry::report(
            "bootstrap",
            format_args!("bootstrap: {registration} Rust {version} for {TRIPLE}"),
        );
        stage(&dest, |dir| {
            for (name, component) in components.as_object().unwrap() {
                let file = downloads.get(s(&component["url"]), s(&component["sha256"]))?;
                let prefix = if name == "rust-std" {
                    format!("rust-std-{TRIPLE}")
                } else {
                    name.clone()
                };
                extract(&file, s(&component["archive"]), &prefix, dir)
                    .with_context(|| format!("installing {name}"))?;
            }
            #[cfg(target_os = "linux")]
            for (alias, target) in [("cc", "/usr/bin/gcc"), ("c++", "/usr/bin/g++")] {
                std::os::unix::fs::symlink(target, dir.join("bin").join(alias))?;
            }
            fs::write(dir.join("distribution.sha256"), &key)?;
            Ok(())
        })?;
    }
    ensure!(
        fs::read_to_string(dest.join("distribution.sha256"))? == key,
        "Rust distribution mismatch"
    );
    cfg.bootstrap["rust"] = info;
    Ok(())
}

// A Cargo directory source is materialized from pinned archives, without consulting
// the mutable sparse index. Cargo still evaluates the manifests and features.
pub fn registry(cfg: &Config, lock: &Path, cmd: &mut Command) -> Result<J> {
    let bytes = fs::read_to_string(lock)?;
    let parsed: J = toml::from_str(&bytes).context("parsing Cargo.lock")?;
    let mut crates = BTreeMap::new();
    for p in list(&parsed["package"]) {
        let Some(source) = p["source"].as_str() else {
            continue;
        };
        if source != "registry+https://github.com/rust-lang/crates.io-index" {
            // Cargo handles git databases and custom registries.
            return Ok(json!({"mode":"cargo"}));
        }
        let name = s(&p["name"]);
        let version = s(&p["version"]);
        valid_name(name)?;
        valid_name(version)?;
        let id = format!("{name}-{version}");
        let pin = p["checksum"]
            .as_str()
            .context("missing crate checksum in Cargo.lock")?;
        ensure!(
            crates
                .insert(id.clone(), (pin, format!("{name}/{id}.crate")))
                .is_none(),
            "duplicate crate {id}"
        );
    }
    let base = cfg.tools.join("registry");
    fs::create_dir_all(&base)?;
    let key = sha(serde_json::to_vec(&crates)?);
    let dest = base.join(&key);
    let guard = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(base.join(".lock"))?;
    guard.lock()?;
    if !dest.is_dir() {
        telemetry::phase("forge.bzlmod.crates");
        telemetry::report(
            "bootstrap",
            format_args!("bootstrap: {} locked crates", crates.len()),
        );
        let archive_dir = base.join("downloads");
        let downloads = fetch::Downloads::new(
            archive_dir.clone(),
            cfg.modules.offline,
            sandbox::CA.get().map(Vec::as_slice),
        )?;
        let packages = crates
            .values()
            .map(|(pin, path)| (*pin, path.as_str()))
            .collect::<Vec<_>>();
        downloads.packages("https://static.crates.io/crates", &packages)?;
        stage(&dest, |dir| {
            for (id, (pin, _)) in &crates {
                let input = fs::File::open(archive_dir.join(pin))?;
                let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(input));
                for file in tar.entries()? {
                    let mut file = file?;
                    ensure!(
                        file.path()?.starts_with(id)
                            && (file.header().entry_type().is_file()
                                || file.header().entry_type().is_dir()),
                        "invalid member in crate {id}"
                    );
                    ensure!(file.unpack_in(dir)?, "escaping archive path in {id}");
                }
                let folder = dir.join(id);
                ensure!(
                    folder.join("Cargo.toml").is_file(),
                    "missing manifest in {id}"
                );
                fs::write(
                    folder.join(".cargo-checksum.json"),
                    serde_json::to_vec(&json!({"files":{},"package":pin}))?,
                )?;
            }
            Ok(())
        })?;
    }
    cmd.args([
        "--offline",
        "--config",
        "source.crates-io.replace-with=\"forge\"",
        "--config",
    ])
    .arg(format!("source.forge.directory={:?}", dest));
    Ok(json!({"mode":"locked-directory","crates":crates.len(),"sha256":key}))
}
