//! Only the driver may invoke helpers. Standalone Linux keeps the helper and its
//! environment outside the build root. REAPI subprocesses get a private socket
//! restricted to the configured endpoint. Local actions inherit neither socket.
use super::*;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;

static SOCKET: OnceLock<Mutex<UnixStream>> = OnceLock::new();
pub fn connected() -> bool {
    SOCKET.get().is_some()
}
fn connect(socket: UnixStream) -> Result<()> {
    SOCKET
        .set(Mutex::new(socket))
        .map_err(|_| anyhow!("duplicate credential connection"))
}

fn send(socket: &mut UnixStream, body: &[u8]) -> Result<()> {
    socket.write_all(&u32::try_from(body.len())?.to_be_bytes())?;
    socket.write_all(body)?;
    Ok(())
}
fn receive(socket: &mut UnixStream, limit: usize) -> Result<Vec<u8>> {
    let mut size = [0; 4];
    socket.read_exact(&mut size)?;
    let len = u32::from_be_bytes(size) as usize;
    ensure!(len <= limit, "oversized credential message");
    let mut buf = vec![0; len];
    socket.read_exact(&mut buf)?;
    Ok(buf)
}
pub fn request(uri: &str, refresh: bool) -> Result<Headers> {
    let mut stream = SOCKET
        .get()
        .unwrap()
        .lock()
        .map_err(|_| anyhow!("credential connection failed"))?;
    send(&mut stream, &serde_json::to_vec(&(uri, refresh))?)?;
    let data = receive(&mut stream, 8 << 20)?;
    let result: std::result::Result<Headers, String> =
        serde_json::from_slice(&data).map_err(|_| anyhow!("invalid credential message"))?;
    result.map_err(|e| anyhow!("{e}"))
}
fn serve(mut stream: UnixStream, authority: Option<String>) -> Result<()> {
    while let Ok(buf) = receive(&mut stream, 64 * 1024) {
        let (uri, refresh): (&str, bool) = serde_json::from_slice(&buf)?;
        if let Some(host) = &authority {
            let parsed: Uri = uri.parse()?;
            ensure!(
                parsed.scheme_str() == Some("https")
                    && parsed.authority().is_some_and(|a| a.as_str() == host),
                "unexpected credential authority"
            );
        }
        let result = headers(uri, refresh).map_err(|e| format!("{e:#}"));
        send(&mut stream, &serde_json::to_vec(&result)?)?;
    }
    Ok(())
}

pub fn attach(cmd: &mut Command, endpoint: &str) -> Result<()> {
    if !enabled() {
        return Ok(());
    }
    let authority = endpoint
        .parse::<Uri>()?
        .authority()
        .context("missing remote authority")?
        .to_string();
    let (parent, child) = UnixStream::pair()?;
    cmd.stdin(Stdio::from(OwnedFd::from(child)))
        .arg("--credential-channel");
    std::thread::spawn(move || {
        let _ = serve(parent, Some(authority));
    });
    Ok(())
}
pub fn worker() -> Result<()> {
    if env::args().nth(2).as_deref() == Some("--credential-channel") {
        connect(UnixStream::from(
            std::io::stdin().as_fd().try_clone_to_owned()?,
        ))?;
    }
    Ok(())
}

#[cfg(all(feature = "standalone", target_os = "linux"))]
pub fn outside_sandbox() -> Result<()> {
    let (outer, inner) = UnixStream::pair()?;
    // Called at dispatch, before any worker threads or namespace changes.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    if pid == 0 {
        drop(outer);
        namespace::check(unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) })?;
        return connect(inner);
    }
    drop(inner);
    let status = serve(outer, None);
    let mut code = 0;
    while unsafe { libc::waitpid(pid, &mut code, 0) } < 0 {
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error.into());
        }
    }
    status?;
    std::process::exit(if libc::WIFEXITED(code) {
        libc::WEXITSTATUS(code)
    } else {
        128 + libc::WTERMSIG(code)
    })
}
