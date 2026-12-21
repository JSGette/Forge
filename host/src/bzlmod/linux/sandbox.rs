//! Unprivileged Linux namespaces. No host /usr, libraries, home or PATH.
use super::*;
use std::ffi::CString;
use std::os::unix::fs::symlink;
use std::ptr::null;
fn check(n: i32) -> Result<()> {
    if n < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}
fn mount(src: &Path, to: &Path, kind: Option<&str>, flags: libc::c_ulong) -> Result<()> {
    let source = CString::new(src.as_os_str().as_encoded_bytes())?;
    let target = CString::new(to.as_os_str().as_encoded_bytes())?;
    let fs = kind.map(CString::new).transpose()?;
    // The string buffers remain live across this synchronous syscall.
    check(unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            fs.as_ref().map_or(null(), |s| s.as_ptr()),
            flags,
            null(),
        )
    })
    .with_context(|| format!("mounting {} at {}", src.display(), to.display()))
}
fn bind(src: &Path, to: &Path, readonly: bool) -> Result<()> {
    if src.is_dir() {
        fs::create_dir_all(to)?;
    } else {
        fs::create_dir_all(to.parent().unwrap())?;
        fs::File::create(to)?;
    }
    mount(src, to, None, libc::MS_BIND)?;
    if readonly {
        mount(
            src,
            to,
            None,
            libc::MS_BIND | libc::MS_REMOUNT | libc::MS_RDONLY | libc::MS_NOSUID | libc::MS_NODEV,
        )?;
    }
    Ok(())
}

// Called before any runtime or download threads exist. The parent only waits.
// A private PID namespace lets us mount proc without exposing host process roots.
pub fn start(offline: bool) -> Result<()> {
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    check(unsafe { libc::unshare(libc::CLONE_NEWUSER) })
        .context("standalone Forge requires unprivileged user namespaces")?;
    fs::write("/proc/self/setgroups", "deny")?;
    fs::write("/proc/self/uid_map", format!("0 {uid} 1\n"))?;
    fs::write("/proc/self/gid_map", format!("0 {gid} 1\n"))?;
    let mut flags = libc::CLONE_NEWNS | libc::CLONE_NEWPID;
    if offline {
        flags |= libc::CLONE_NEWNET;
    }
    check(unsafe { libc::unshare(flags) }).context("creating Linux build namespaces")?;
    mount(
        Path::new("none"),
        Path::new("/"),
        None,
        libc::MS_REC | libc::MS_PRIVATE,
    )?;
    let pid = unsafe { libc::fork() };
    check(pid)?;
    if pid > 0 {
        let mut status = 0;
        loop {
            let rc = unsafe { libc::waitpid(pid, &mut status, 0) };
            if rc >= 0 {
                break;
            }
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                check(rc)?;
            }
        }
        let code = if libc::WIFEXITED(status) {
            libc::WEXITSTATUS(status)
        } else {
            128 + libc::WTERMSIG(status)
        };
        std::process::exit(code);
    }
    check(unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) })?;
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
    // No directory descriptors from the old root are needed by build workers.
    check(unsafe { libc::chroot(c".".as_ptr()) })?;
    std::env::set_current_dir("/")?;
    check(unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) })?;
    // Avoid regaining namespace capabilities on exec as uid zero.
    check(unsafe { libc::prctl(libc::PR_SET_SECUREBITS, 3, 0, 0, 0) })?;
    let header = [0x20080522u32, 0];
    let clear = [0u32; 6];
    check(unsafe { libc::syscall(libc::SYS_capset, header.as_ptr(), clear.as_ptr()) as i32 })?;
    telemetry::relocate(&cfg.telemetry);
    Ok(())
}
