//! Unprivileged Linux namespaces. No host /usr, libraries, home or PATH.
use super::*;
use crate::namespace::{self, bind, check, mount};
use std::os::unix::fs::symlink;

pub fn start(offline: bool, nested: bool) -> Result<()> {
    // Linux requires CAP_SETFCAP to map parent UID 0 in a nested namespace.
    namespace::start(offline, if nested { 1000 } else { 0 })?;
    // Discard variables that could influence subprocess discovery or compiler flags.
    // The forked process is still single threaded here.
    for (name, _) in env::vars_os() {
        if !matches!(
            name.to_str(),
            Some(
                "http_proxy"
                    | "https_proxy"
                    | "no_proxy"
                    | "HTTP_PROXY"
                    | "HTTPS_PROXY"
                    | "NO_PROXY"
                    | "SSL_CERT_FILE"
                    | "GOPROXY"
                    | "TRACEPARENT"
            )
        ) {
            unsafe { env::remove_var(name) };
        }
    }
    // Normalize the CA path before starting any worker threads.
    if let Some(path) = env::var_os("SSL_CERT_FILE").filter(|_| !offline) {
        CA.set(fs::read(path).context("reading SSL_CERT_FILE")?)
            .map_err(|_| anyhow!("duplicate CA setup"))?;
    }
    unsafe {
        env::set_var("SSL_CERT_FILE", "/etc/ssl/certs/ca-certificates.crt");
        env::set_var("PATH", "/usr/bin:/bin");
        env::set_var("LC_ALL", "C");
        env::set_var("TZ", "UTC");
        env::set_var("HOME", "/tmp");
        env::set_var("TMPDIR", "/tmp");
        env::set_var("PYTHONDONTWRITEBYTECODE", "1");
    }
    Ok(())
}

pub static CA: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();

// Resolve only explicit proxy hosts before removing the outer resolver view.
// Some managed networks keep the proxy address exclusively in /etc/hosts.
fn hosts(offline: bool) -> String {
    use std::net::ToSocketAddrs;
    let mut text = String::from("127.0.0.1 localhost\n::1 localhost\n");
    if !offline {
        let mut seen = BTreeSet::new();
        for key in ["HTTPS_PROXY", "HTTP_PROXY", "https_proxy", "http_proxy"] {
            let Some(uri) = env::var(key)
                .ok()
                .and_then(|v| v.parse::<ureq::http::Uri>().ok())
            else {
                continue;
            };
            let Some(host) = uri.host() else { continue };
            if !seen.insert(host.to_owned()) || host.parse::<std::net::IpAddr>().is_ok() {
                continue;
            }
            if let Ok(addrs) = (host, 0).to_socket_addrs() {
                for a in addrs {
                    text += &format!("{} {host}\n", a.ip());
                }
            }
        }
    }
    text
}

pub fn enter(cfg: &mut Config, path: &Path, sys: &Path, pem: Option<&[u8]>) -> Result<()> {
    let root = path.join("mount");
    fs::create_dir_all(&root)?;
    mount(
        Path::new("tmpfs"),
        &root,
        Some("tmpfs"),
        libc::MS_NOSUID | libc::MS_NODEV,
    )?;
    for dir in [
        "tmp",
        "dev/shm",
        "etc/ssl/certs",
        "proc",
        "opt/forge",
        "reports",
    ] {
        fs::create_dir_all(root.join(dir))?;
    }
    mount(
        Path::new("proc"),
        &root.join("proc"),
        Some("proc"),
        libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC,
    )?;
    for name in ["null", "zero", "random", "urandom"] {
        bind(
            &Path::new("/dev").join(name),
            &root.join("dev").join(name),
            false,
        )?;
    }
    symlink("/proc/self/fd", root.join("dev/fd"))?;
    for name in ["lib", "lib64", "bin", "sbin"] {
        symlink(format!("usr/{name}"), root.join(name))?;
    }
    bind(&sys.join("usr"), &root.join("usr"), true)?;
    bind(
        &sys.join("debian.lock"),
        &root.join("var/lib/dpkg/status"),
        true,
    )?;
    fs::write(root.join("etc/passwd"), "root:x:0:0:forge:/tmp:/bin/sh\n")?;
    fs::write(root.join("etc/group"), "root:x:0:\n")?;
    fs::write(root.join("etc/hosts"), hosts(cfg.modules.offline))?;
    fs::write(root.join("etc/nsswitch.conf"), "hosts: files dns\n")?;
    if !cfg.modules.offline {
        fs::copy("/etc/resolv.conf", root.join("etc/resolv.conf"))?;
    }
    let ca = root.join("etc/ssl/certs/ca-certificates.crt");
    if let Some(bytes) = pem {
        fs::write(&ca, bytes)?;
    } else {
        fs::copy(sys.join("roots.pem"), &ca)?;
    }
    symlink("certs/ca-certificates.crt", root.join("etc/ssl/cert.pem"))?;
    let llvm = cfg.llvm.as_mut().context("missing LLVM bootstrap")?;
    bind(llvm, &root.join("opt/forge/llvm"), true)?;
    *llvm = "/opt/forge/llvm".into();
    bind(&cfg.host, &root.join("opt/forge/forge-host"), true)?;
    bind(&cfg.src, &root.join("src"), true)?;
    bind(&cfg.tools, &root.join("tools"), false)?;
    bind(&cfg.cache, &root.join("cache"), false)?;
    // Hide the writable backing directories for /src and /usr.
    mount(
        Path::new("tmpfs"),
        &root.join("cache/bzlmod/bootstrap"),
        Some("tmpfs"),
        libc::MS_RDONLY | libc::MS_NOSUID | libc::MS_NODEV,
    )?;
    cfg.output_cache = Some(cfg.cache.clone());
    cfg.cache = "/cache".into();
    cfg.src = "/src".into();
    cfg.tools = "/tools".into();
    cfg.root = "/opt/forge".into();
    cfg.host = cfg.root.join("forge-host");
    let o = &mut cfg.telemetry;
    for (i, p) in [
        &mut cfg.dump,
        &mut o.trace,
        &mut o.logs,
        &mut o.profile,
        &mut o.bep,
        &mut o.binary,
    ]
    .into_iter()
    .enumerate()
    {
        if let Some(file) = p {
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&*file)?;
            ensure!(file.is_file(), "report must be a regular file");
            bind(file, &root.join(format!("reports/{i}")), false)?;
            *file = format!("/reports/{i}").into();
        }
    }
    std::env::set_current_dir(&root)?;
    if cfg.sandbox {
        // A chroot prevents workers from creating nested user namespaces.
        check(unsafe { libc::syscall(libc::SYS_pivot_root, c".".as_ptr(), c".".as_ptr()) as i32 })
            .context("pivot to bootstrap root")?;
        check(unsafe { libc::umount2(c".".as_ptr(), libc::MNT_DETACH) })?;
    } else {
        check(unsafe { libc::chroot(c".".as_ptr()) })?;
    }
    std::env::set_current_dir("/")?;
    namespace::drop_caps()?;
    telemetry::relocate(&cfg.telemetry);
    Ok(())
}
