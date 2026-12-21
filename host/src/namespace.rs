//! Linux namespace setup shared by the standalone bootstrap and action workers.
use super::*;
use std::ffi::CString;
use std::ptr::null;
pub fn check(n: i32) -> Result<()> {
    if n < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}
pub fn mount(src: &Path, to: &Path, kind: Option<&str>, flags: libc::c_ulong) -> Result<()> {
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
pub fn bind(src: &Path, to: &Path, readonly: bool) -> Result<()> {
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
pub fn start(offline: bool, inside: u32) -> Result<()> {
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    check(unsafe { libc::unshare(libc::CLONE_NEWUSER) })
        .context("Forge isolation requires unprivileged user namespaces")?;
    fs::write("/proc/self/setgroups", "deny")?;
    fs::write("/proc/self/uid_map", format!("{inside} {uid} 1\n"))?;
    fs::write("/proc/self/gid_map", format!("{inside} {gid} 1\n"))?;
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
    Ok(())
}
pub fn drop_caps() -> Result<()> {
    check(unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) })?;
    // Avoid regaining namespace capabilities on exec as uid zero.
    check(unsafe { libc::prctl(libc::PR_SET_SECUREBITS, 3, 0, 0, 0) })?;
    let header = [0x20080522u32, 0];
    let clear = [0u32; 6];
    check(unsafe { libc::syscall(libc::SYS_capset, header.as_ptr(), clear.as_ptr()) as i32 })?;
    Ok(())
}
