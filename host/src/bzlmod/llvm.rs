//! Native adapter for hermeticbuild/hermetic-llvm's minimal prebuilt extension.
use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};

pub const MODULE: &str = include_str!("linux/MODULE.bazel");
const LOCK: &str = include_str!("llvm.lock.json");
const DRIVER: &str = include_str!("llvm-driver.sh");
const EXT: &str = "@llvm//extensions:toolchain.bzl%toolchain";
const REGISTRATION: &str = "@llvm_toolchains//:all";

fn select(events: &[J], os: &str, cpu: &str) -> Result<J> {
    let pins: J = serde_json::from_str(LOCK)?;
    ensure!(
        events.iter().any(|e| e["op"] == "bazel_dep"
            && e["attrs"]["name"] == "llvm"
            && e["attrs"]["version"] == pins["module"]),
        "missing or unpinned hermetic-llvm dependency"
    );
    ensure!(
        events.iter().any(|e| e["op"] == "use_repo"
            && e["ext"] == EXT
            && list(&e["args"]).iter().any(|x| x == "llvm_toolchains"))
            && events.iter().any(|e| e["op"] == "register_toolchains"
                && list(&e["args"]).iter().any(|x| x == REGISTRATION)),
        "missing LLVM toolchain registration"
    );
    for kind in ["exec", "target"] {
        ensure!(
            events.iter().any(|e| e["ext"] == EXT
                && e["tag"] == kind
                && e["attrs"]["os"] == os
                && e["attrs"]["arch"] == cpu),
            "no LLVM {kind} for {os}/{cpu}"
        );
    }
    let arch = match cpu {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        _ => bail!("unsupported LLVM CPU {cpu}"),
    };
    let host = match os {
        "macos" => format!("darwin-{arch}"),
        "linux" => format!("linux-{arch}-musl"),
        _ => bail!("unsupported LLVM OS {os}"),
    };
    let mut archives = pins["hosts"]
        .get(&host)
        .context("unlocked LLVM host")?
        .clone();
    if os == "macos" {
        archives["sdk"] = pins["sdk"].clone();
    }
    Ok(
        json!({"registration":REGISTRATION, "module":pins["module"],"version":pins["version"],
        "release":pins["release"], "host":host,"os":os,"cpu":cpu, "archives":archives,
        "driver_sha256":sha(DRIVER)}),
    )
}

fn unpack(downloads: &fetch::Downloads, archive: &J, dest: &Path) -> Result<()> {
    let file = downloads.get(s(&archive["url"]), s(&archive["sha256"]))?;
    // The pinned minimal releases use 128 MiB Zstandard windows.
    let reader = std::io::BufReader::new(fs::File::open(file)?);
    let stream = ruzstd::decoding::StreamingDecoder::new_with_max_window_size(reader, 128 << 20)
        .map_err(|e| anyhow!("LLVM archive: {e}"))?;
    tar::Archive::new(stream).unpack(dest)?;
    Ok(())
}

fn install_sdk(downloads: &fetch::Downloads, archives: &J, dir: &Path) -> Result<()> {
    let extra = tempfile::tempdir_in(dir)?;
    unpack(downloads, &archives["extras"], extra.path())?;
    let sdk = &archives["sdk"];
    let file = downloads.get(s(&sdk["url"]), s(&sdk["sha256"]))?;
    let prefix = s(&sdk["prefix"]);
    let mut cmd = Command::new(extra.path().join("bin/pkgutil"));
    cmd.env_clear().env("TMPDIR", extra.path());
    for pattern in [
        "SDKSettings.json",
        "usr/include/**",
        "usr/lib/*.tbd",
        "System/Library/Frameworks/Kernel.framework/**",
        "System/Library/Frameworks/CoreFoundation.framework/**",
        "System/Library/Frameworks/Security.framework/**",
    ] {
        cmd.arg("--include").arg(format!("{prefix}/{pattern}"));
    }
    let dest = dir.join("sdk");
    fs::create_dir(&dest)?;
    run(cmd
        .arg("--strip-components")
        .arg(prefix.split('/').count().to_string())
        .arg("--expand-full")
        .arg(file)
        .arg(dest))?;
    Ok(())
}

fn verify(dir: &Path, macos: bool) -> Result<()> {
    for f in [
        "bin/llvm",
        "bin/clang",
        "bin/clang++",
        "bin/cc",
        "bin/c++",
        "bin/llvm-ar",
        "bin/ar",
        "bin/ranlib",
        if macos { "bin/ld64.lld" } else { "bin/ld.lld" },
    ] {
        let path = dir.join(f);
        ensure!(
            path.is_file() && path.metadata()?.permissions().mode() & 0o111 != 0,
            "incomplete hermetic-llvm installation: {}",
            path.display()
        );
    }
    if macos {
        for f in [
            "sdk/usr/include/stdio.h",
            "sdk/usr/lib/libSystem.tbd",
            "sdk/usr/lib/libiconv.tbd",
        ] {
            ensure!(dir.join(f).is_file(), "incomplete Apple SDK: {f}");
        }
    }
    Ok(())
}

pub fn provision(cfg: &mut Config, events: &[J], pem: Option<&[u8]>) -> Result<()> {
    telemetry::phase("forge.toolchains.llvm");
    let info = select(events, env::consts::OS, env::consts::ARCH)?;
    let digest = sha(serde_json::to_vec(&info)?);
    let base = cfg.tools.join("hermetic-llvm");
    fs::create_dir_all(&base)?;
    let guard = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(base.join(".lock"))?;
    guard.lock()?;
    let dest = base.join(&digest);
    if !dest.is_dir() {
        let downloads = fetch::Downloads::new(base.join("downloads"), cfg.modules.offline, pem)?;
        let tmp = tempfile::tempdir_in(&base)?;
        let dir = tmp.path();
        let archives = &info["archives"];
        telemetry::report(
            "bootstrap",
            format_args!(
                "bootstrap: hermetic-llvm {} for {}",
                s(&info["version"]),
                platform::TRIPLE
            ),
        );
        unpack(&downloads, &archives["compiler"], dir)?;
        if platform::MACOS {
            install_sdk(&downloads, archives, dir)?;
        }
        let bin = dir.join("bin");
        let driver = DRIVER.replace("@TARGET@", platform::TRIPLE);
        for name in ["cc", "c++"] {
            let path = bin.join(name);
            fs::write(&path, &driver)?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
        }
        for name in ["ar", "ranlib", "nm", "objcopy", "strip"] {
            symlink(format!("llvm-{name}"), bin.join(name))?;
        }
        verify(dir, platform::MACOS)?;
        fs::write(dir.join("distribution.sha256"), &digest)?;
        fs::rename(dir, &dest)?;
    }
    ensure!(
        fs::read_to_string(dest.join("distribution.sha256"))? == digest,
        "LLVM distribution mismatch"
    );
    verify(&dest, platform::MACOS)?;
    cfg.llvm = Some(dest);
    cfg.bootstrap["llvm"] = info;
    Ok(())
}

pub fn action(cmd: &mut Command, cfg: &Config) -> Result<()> {
    cmd.env("PATH", cfg.action_path()?);
    let Some(dir) = &cfg.llvm else { return Ok(()) };
    let bin = dir.join("bin");
    cmd.env("CC", bin.join("cc"))
        .env("CXX", bin.join("c++"))
        .env("AR", bin.join("llvm-ar"))
        .env("RANLIB", bin.join("llvm-ranlib"));
    if platform::MACOS {
        cmd.env("SDKROOT", dir.join("sdk"))
            .env("MACOSX_DEPLOYMENT_TARGET", "13.0")
            .env("LIBZ_SYS_STATIC", "1");
    }
    Ok(())
}

#[cfg(not(feature = "standalone"))]
pub fn development_info() -> Result<J> {
    let events = eval("bootstrap/MODULE.bazel", MODULE.into())?;
    select(&events, env::consts::OS, env::consts::ARCH)
}

#[cfg(not(feature = "standalone"))]
pub fn development(cfg: &mut Config) -> Result<()> {
    let events = eval("bootstrap/MODULE.bazel", MODULE.into())?;
    let pem = env::var_os("SSL_CERT_FILE")
        .filter(|_| !cfg.modules.offline)
        .map(fs::read)
        .transpose()?;
    provision(cfg, &events, pem.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_matrix_requires_registered_pairs() -> Result<()> {
        let events = eval("bootstrap/MODULE.bazel", MODULE.into())?;
        let mut digests = BTreeSet::new();
        for (os, cpu, host) in [
            ("linux", "x86_64", "linux-amd64-musl"),
            ("linux", "aarch64", "linux-arm64-musl"),
            ("macos", "x86_64", "darwin-amd64"),
            ("macos", "aarch64", "darwin-arm64"),
        ] {
            let selected = select(&events, os, cpu)?;
            assert_eq!(selected["host"], host);
            let archives = &selected["archives"];
            assert_eq!(archives["sdk"].is_object(), os == "macos");
            assert_eq!(archives["extras"].is_object(), os == "macos");
            assert!(s(&archives["compiler"]["url"]).ends_with(&format!("-{host}.tar.zst")));
            assert!(digests.insert(s(&archives["compiler"]["sha256"]).to_owned()));
        }
        for item in [
            "exec",
            "target",
            "use_repo",
            "register_toolchains",
            "bazel_dep",
        ] {
            let mut bad = events.clone();
            bad.retain(|e| e["tag"] != item && e["op"] != item);
            assert!(select(&bad, "linux", "x86_64").is_err(), "{item}");
        }
        Ok(())
    }
}
