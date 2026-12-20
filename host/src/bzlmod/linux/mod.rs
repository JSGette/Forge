//! Native Bzlmod bootstrap for the self-contained Linux Agent distribution.
use super::*;
use std::os::unix::fs::PermissionsExt;
mod fetch;
pub mod sandbox;
const MODULE: &str = include_str!("MODULE.bazel");
const LOCK: &str = include_str!("debian.lock");
const ENGINE: &[u8] = include_bytes!("../../../../engine");

pub fn defaults(cfg: &mut Config) {
    cfg.cache = ".forge/cache".into();
    cfg.tools = ".forge/tools".into();
    cfg.src = PathBuf::new();
}
pub fn paths(cfg: &mut Config) -> Result<()> {
    ensure!(
        cfg.target == "//cmd/agent:agent" || cfg.modules.command.is_some(),
        "standalone Forge supports //cmd/agent:agent"
    );
    ensure!(
        !cfg.modules.prepared_go
            && cfg.plan.is_none()
            && !cfg.stop
            && cfg.modules.overrides.is_empty()
            && cfg.modules.repos.is_empty(),
        "standalone mode requires native Agent resolution"
    );
    ensure!(
        cfg.modules
            .registry
            .iter()
            .all(|u| u.starts_with("https://")),
        "standalone registries require HTTPS"
    );
    if !cfg.src.as_os_str().is_empty() {
        cfg.src = cfg.src.canonicalize()?;
    }
    for path in [&mut cfg.cache, &mut cfg.tools] {
        fs::create_dir_all(&*path)?;
        *path = path.canonicalize()?;
        ensure!(
            path.parent().is_some(),
            "refusing filesystem root for writable storage"
        );
    }
    cfg.modules.native_agent =
        !cfg.inspect && matches!(cfg.modules.command.as_deref(), None | Some("resolve"));
    if cfg.modules.native_agent && cfg.modules.lock.is_empty() {
        cfg.modules.lock = "error".into();
    }
    Ok(())
}

fn toolset(events: &[J]) -> Result<&J> {
    let ext = "@forge//bootstrap:linux.bzl%linux";
    for registration in events
        .iter()
        .filter(|e| e["op"] == "register_toolchains")
        .flat_map(|e| strings(&e["args"]))
    {
        let Some(repo) = registration
            .strip_prefix('@')
            .and_then(|s| s.strip_suffix("//:all"))
        else {
            continue;
        };
        if !events.iter().any(|e| {
            e["op"] == "use_repo" && e["ext"] == ext && list(&e["args"]).iter().any(|r| r == repo)
        }) {
            continue;
        }
        if let Some(tag) = events.iter().find(|e| {
            e["ext"] == ext
                && e["tag"] == "sysroot"
                && e["attrs"]["name"] == repo
                && e["attrs"]["os"] == std::env::consts::OS
                && e["attrs"]["cpu"] == std::env::consts::ARCH
        }) {
            return Ok(&tag["attrs"]);
        }
    }
    bail!("no registered bootstrap toolchain for this platform")
}
fn stage(dir: &Path, build: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let tmp = tempfile::tempdir_in(dir.parent().unwrap())?;
    build(tmp.path())?;
    fs::rename(tmp.path(), dir)?;
    Ok(())
}
fn install(
    sys: &Path,
    tag: &J,
    downloads: &fetch::Downloads,
    packages: &[(&str, &str)],
) -> Result<()> {
    telemetry::report(
        "bootstrap",
        format_args!("bootstrap: {} pinned Linux packages", packages.len()),
    );
    downloads.packages(s(&tag["mirror"]), packages)?;
    stage(sys, |dest| {
        for &(pin, path) in packages {
            downloads
                .unpack(pin, dest)
                .with_context(|| format!("unpacking {path}"))?;
        }
        let bin = dest.join("usr/bin");
        if !bin.join("awk").exists() {
            std::os::unix::fs::symlink("gawk", bin.join("awk"))?;
        }
        let mut roots = fs::File::create(dest.join("roots.pem"))?;
        for entry in fs::read_dir(dest.join("usr/share/ca-certificates/mozilla"))? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "crt") {
                roots.write_all(&fs::read(path)?)?;
                roots.write_all(b"\n")?;
            }
        }
        fs::write(dest.join("debian.lock"), LOCK)?;
        Ok(())
    })
}
pub fn enter(cfg: &mut Config) -> Result<()> {
    telemetry::phase("forge.bzlmod.bootstrap");
    let events = eval("forge_linux/MODULE.bazel", MODULE.into())?;
    let tag = toolset(&events)?;
    ensure!(
        tag["lock"] == "//:debian.lock" && tag["sha256"] == sha(LOCK),
        "invalid bootstrap package lock"
    );
    let packages = LOCK
        .lines()
        .map(|line| line.split_once(' ').context("invalid package pin"))
        .collect::<Result<Vec<_>>>()?;
    let root = cfg.cache.join("bzlmod/bootstrap");
    fs::create_dir_all(&root)?;
    let guard = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join(".lock"))?;
    guard.lock()?;
    let pem = sandbox::CA.get().map(Vec::as_slice);
    let downloads = fetch::Downloads::new(root.join("downloads"), cfg.modules.offline, pem)?;
    let sys = root.join(s(&tag["sha256"]));
    if !sys.is_dir() {
        install(&sys, tag, &downloads, &packages)?;
    }
    ensure!(
        fs::read(sys.join("debian.lock"))? == LOCK.as_bytes(),
        "corrupted sysroot lock"
    );
    let engine = root.join(sha(ENGINE));
    if !engine.exists() {
        let mut tmp = tempfile::NamedTempFile::new_in(&root)?;
        tmp.write_all(ENGINE)?;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o755))?;
        tmp.persist(&engine)?;
    }
    ensure!(fs::read(&engine)? == ENGINE, "corrupted Rattle engine");
    let mut origin = json!({"local":true});
    if cfg.src.as_os_str().is_empty() {
        let archive = &events
            .iter()
            .find(|e| {
                e["op"] == "repository"
                    && e["rule"] == "http_archive"
                    && e["attrs"]["name"] == "datadog_agent"
            })
            .context("missing Agent source")?["attrs"];
        let dest = root.join(format!("src-{}", s(&archive["sha256"])));
        if !dest.is_dir() {
            telemetry::report(
                "bootstrap",
                format_args!("bootstrap: fetching {}", s(&archive["strip_prefix"])),
            );
            let tar = downloads.get(s(&archive["url"]), s(&archive["sha256"]))?;
            stage(&dest, |tmp| {
                tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(tar)?))
                    .unpack(tmp)?;
                Ok(())
            })?;
        }
        cfg.src = dest.join(relative(s(&archive["strip_prefix"]))?);
        origin = archive.clone();
    }
    ensure!(
        cfg.src.join("deps/go.MODULE.bazel").is_file() && cfg.src.join("go.work").is_file(),
        "expected a Datadog Agent checkout"
    );
    cfg.bootstrap = json!({
        "registration": format!("@{}//:all",s(&tag["name"])),
        "extension": tag,
        "packages": packages,
        "source": origin,
        "engine_sha256": sha(ENGINE)
    });
    drop(downloads);
    drop(guard);
    sandbox::enter(cfg, &root, &sys, &engine, pem)
}
