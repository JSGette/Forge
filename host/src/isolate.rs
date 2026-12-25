//! Run before starting any threads in the action subprocess.
use super::*;

pub fn enter() -> Result<()> {
    let reads: BTreeSet<PathBuf> = serde_json::from_slice(&fs::read("sandbox.json")?)?;
    for p in &reads {
        ensure!(
            p.is_absolute()
                && p.parent().is_some()
                && !p.components().any(|c| c == std::path::Component::ParentDir),
            "invalid sandbox input {}",
            p.display()
        );
    }
    restrict(&env::current_dir()?, reads)
}

#[cfg(target_os = "linux")]
fn restrict(work: &Path, mut reads: BTreeSet<PathBuf>) -> Result<()> {
    use crate::namespace::*;
    use std::os::unix::fs::symlink;
    start(true, 0)?;
    let root = work.join(".root");
    fs::create_dir(&root)?;
    mount(
        Path::new("tmpfs"),
        &root,
        Some("tmpfs"),
        libc::MS_NOSUID | libc::MS_NODEV,
    )?;
    for dir in ["tmp", "dev/shm", "proc", "etc"] {
        fs::create_dir_all(root.join(dir))?;
    }
    mount(
        Path::new("proc"),
        &root.join("proc"),
        Some("proc"),
        libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC,
    )?;
    for name in ["null", "zero", "urandom", "random"] {
        bind(
            &Path::new("/dev").join(name),
            &root.join("dev").join(name),
            false,
        )?;
    }
    symlink("/proc/self/fd", root.join("dev/fd"))?;
    for p in [
        "/usr",
        "/lib",
        "/lib64",
        "/bin",
        "/etc/ld.so.cache",
        "/etc/passwd",
        "/etc/group",
    ] {
        if Path::new(p).exists() {
            reads.insert(p.into());
        }
    }
    // Never create a mount point underneath an already bound input.
    let mut mounted = BTreeSet::new();
    for p in reads {
        if p.ancestors().skip(1).any(|a| mounted.contains(a)) {
            continue;
        }
        ensure!(
            !work.starts_with(&p) && !p.starts_with(work),
            "input overlaps scratch space"
        );
        bind(&p, &root.join(p.strip_prefix("/")?), true)?;
        mounted.insert(p);
    }
    bind(work, &root.join(work.strip_prefix("/")?), false)?;
    env::set_current_dir(&root)?;
    check(unsafe { libc::chroot(c".".as_ptr()) })?;
    env::set_current_dir(work)?;
    drop_caps()
}

#[cfg(target_os = "macos")]
fn restrict(work: &Path, reads: BTreeSet<PathBuf>) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let mut profile = String::from(
        r#"(version 1)
(deny default)
(allow process-fork process-exec sysctl-read file-read-metadata)
(allow file-read* (subpath "/usr") (subpath "/bin") (subpath "/System") (subpath "/dev") (subpath "/private/etc"))
(allow file-write* (literal "/dev/null"))
"#,
    );
    let literal = |p: &Path| -> Result<String> {
        Ok(serde_json::to_string(
            p.canonicalize()?
                .to_str()
                .context("non-UTF8 Seatbelt path")?,
        )?)
    };
    profile.push_str(&format!(
        "(allow file-read* file-write* (subpath {}))\n",
        literal(work)?
    ));
    for path in reads {
        let filter = if path.is_dir() { "subpath" } else { "literal" };
        profile.push_str(&format!(
            "(allow file-read* ({filter} {}))\n",
            literal(&path)?
        ));
    }
    let program = env::args().nth(1).as_deref() == Some("__program");
    let repo = env::args().nth(1).as_deref() == Some("__repo");
    let mut launch = Command::new("/usr/bin/sandbox-exec");
    if repo {
        launch.arg("-p").arg(profile);
    } else {
        fs::write("action.sb", profile)?;
        launch.args(["-f", "action.sb"]);
    }
    Err(launch
        .arg(env::current_exe()?)
        .arg(if repo {
            "__repo_inner"
        } else if program {
            "__program_inner"
        } else {
            "__execute"
        })
        .args(env::args().skip(if repo || program { 2 } else { 3 }))
        .exec()
        .into())
}

pub fn repository() -> Result<()> {
    use std::os::unix::process::CommandExt;
    let work = env::current_dir()?;
    let mut args = env::args().skip(2);
    let mut reads: BTreeSet<PathBuf> =
        serde_json::from_str(&args.next().context("missing repository inputs")?)?;
    reads.insert(env::current_exe()?);
    if env::args().nth(1).as_deref() == Some("__repo")
        && let Err(e) = restrict(&work, reads)
    {
        eprintln!("repository sandbox: {e:#}");
        std::process::exit(125);
    }

    let cwd = args
        .next()
        .context("missing repository working directory")?;
    let timeout = args
        .next()
        .context("missing repository timeout")?
        .parse::<u32>()?;
    let mut cmd = Command::new(args.next().context("missing program")?);
    cmd.current_dir(cwd);
    // Linux repository commands have a private tmpfs. Keep incidental
    // writes (e.g. tool telemetry) outside the published repository tree.
    // Explicit environment settings below still take precedence.
    #[cfg(target_os = "linux")]
    cmd.env("HOME", "/tmp").env("TMPDIR", "/tmp");
    // The alarm survives exec and only applies to this isolated process.
    unsafe {
        libc::alarm(timeout);
    }
    let vars: std::collections::BTreeMap<String, String> =
        serde_json::from_reader(std::io::stdin().lock())?;
    Err(cmd.args(args).envs(vars).exec().into())
}
