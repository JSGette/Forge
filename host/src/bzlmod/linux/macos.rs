//! Native Darwin bootstrap. Uses a pinned Zig distribution for C, ar and linking.
//! No chroot or namespace isolation is provided on Darwin.
use super::*;

pub static CA: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
pub fn start(offline: bool) -> Result<()> {
    if !offline && let Some(file) = env::var_os("SSL_CERT_FILE") {
        CA.set(fs::read(file).context("reading SSL_CERT_FILE")?)
            .map_err(|_| anyhow!("duplicate CA setup"))?;
    }
    Ok(())
}

pub fn enter(cfg: &mut Config) -> Result<()> {
    telemetry::phase("forge.bzlmod.bootstrap");
    let root = cfg.cache.join("bzlmod/bootstrap");
    fs::create_dir_all(&root)?;
    let guard = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join(".lock"))?;
    guard.lock()?;
    let mut origin = json!({"local":true});
    if cfg.src.as_os_str().is_empty() {
        (cfg.src, origin) = rust::sources(&root)?;
    }
    ensure!(
        cfg.src.join("MODULE.bazel").is_file(),
        "expected a Rust workspace"
    );
    cfg.bootstrap = json!({"source":origin});
    rust::provision(cfg)?;
    let events = eval("bootstrap/MODULE.bazel", MODULE.into())?;
    let tag = toolset(&events)?;
    let arch = s(&tag["cpu"]);
    let pin = s(&tag["sha256"]);
    let url = s(&tag["url"]);
    let archive = url
        .rsplit('/')
        .next()
        .and_then(|f| f.strip_suffix(".tar.xz"))
        .context("invalid Zig distribution URL")?;
    let driver = include_str!("zig-driver.sh").replace("@ARCH@", arch);
    let key = sha(format!("{pin}{driver}"));
    let dest = cfg.tools.join(format!("zig-{key}"));
    let lock = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(cfg.tools.join(".lock"))?;
    lock.lock()?;
    if !dest.is_dir() {
        let downloads = fetch::Downloads::new(
            cfg.tools.join("downloads"),
            cfg.modules.offline,
            CA.get().map(Vec::as_slice),
        )?;
        let file = downloads.get(url, pin)?;
        stage(&dest, |tmp| {
            let reader =
                lzma_rust2::XzReader::new(std::io::BufReader::new(fs::File::open(&file)?), false);
            tar::Archive::new(reader).unpack(tmp)?;
            fs::rename(tmp.join(archive), tmp.join("dist"))?;
            let bin = tmp.join("bin");
            fs::create_dir(&bin)?;
            for name in ["cc", "c++", "ar", "ranlib"] {
                let script = bin.join(name);
                fs::write(&script, &driver)?;
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&script, fs::Permissions::from_mode(0o755))?;
            }
            fs::write(tmp.join("sha256"), pin)?;
            Ok(())
        })?;
    }
    ensure!(
        fs::read_to_string(dest.join("sha256"))? == pin,
        "invalid Darwin C toolchain"
    );
    cfg.bootstrap["registration"] = json!(format!("@{}//:all", s(&tag["name"])));
    cfg.bootstrap["extension"] = tag.clone();
    cfg.bootstrap["zig"] = json!({"url":url,"sha256":pin,"directory":dest});
    Ok(())
}

pub fn action(cmd: &mut Command, cfg: &Config) {
    let t = cfg.tools.display();
    let zig = s(&cfg.bootstrap["zig"]["directory"]);
    cmd.env("PATH", format!("{t}/rust/bin:{zig}/bin:/usr/bin:/bin"))
        .env("CC", "cc")
        .env("CXX", "c++")
        .env("AR", "ar")
        .env("LIBZ_SYS_STATIC", "1")
        .env("MACOSX_DEPLOYMENT_TARGET", "13.0")
        .env("SDKROOT", Path::new(zig).join("dist/lib/libc/darwin"))
        .env("ZIG_GLOBAL_CACHE_DIR", cfg.cache.join("zig-cache"));
}
