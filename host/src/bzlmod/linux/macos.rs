//! Native Darwin bootstrap. The Apple SDK comes from the registered LLVM toolchain.
//! No chroot or namespace isolation is provided on Darwin.
use super::*;

pub static CA: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
pub fn start(offline: bool, _nested: bool) -> Result<()> {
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
    let events = eval("bootstrap/MODULE.bazel", MODULE.into())?;
    llvm::provision(cfg, &events, CA.get().map(Vec::as_slice))?;
    rust::provision(cfg)
}
