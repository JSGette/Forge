//! Test status and logs are private to the local driver. They do not enter the
//! action cache. Each shard and repetition may succeed or fail independently.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::io::{Read, Seek};

#[derive(Default, Clone, Copy, PartialEq)]
pub enum CacheMode {
    #[default]
    Auto,
    Yes,
    No,
}
impl CacheMode {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "auto" => Ok(Self::Auto),
            "yes" | "1" | "true" => Ok(Self::Yes),
            "no" | "0" | "false" => Ok(Self::No),
            _ => bail!("expected --cache_test_results=auto, yes or no"),
        }
    }
}

#[derive(Default, Clone, Copy, PartialEq)]
pub enum Output {
    #[default]
    All,
    Errors,
    Summary,
    Streamed,
}
impl Output {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "all" => Ok(Self::All),
            "errors" => Ok(Self::Errors),
            "summary" => Ok(Self::Summary),
            "streamed" => Ok(Self::Streamed),
            _ => bail!("expected --test_output=all, errors, summary or streamed"),
        }
    }

    fn show(self, passed: bool) -> bool {
        self == Self::All || (self == Self::Errors && !passed)
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Record {
    passed: bool,
    stdout: String,
    stderr: String,
}

pub(super) struct Outcome {
    pub passed: bool,
    pub record: Option<Record>,
}

// Spool output to avoid retaining unbounded logs in memory. A large log
// remains visible even when the result is ineligible for local caching.
pub(super) fn execute(cmd: &mut Command, cfg: &Config, seconds: u32) -> Result<Outcome> {
    let output = cfg.test_output;
    let capture = cfg.test
        && output != Output::Streamed
        && (cfg.test_cache != CacheMode::No || output != Output::All);
    let mut logs = None;
    if capture {
        let stdout = tempfile::tempfile_in(&cfg.cache)?;
        let stderr = tempfile::tempfile_in(&cfg.cache)?;
        cmd.stdout(stdout.try_clone()?).stderr(stderr.try_clone()?);
        logs = Some((stdout, stderr));
    }
    let (status, timed_out) = if cfg.test {
        wait_test(cmd, seconds)?
    } else {
        (
            cmd.status()
                .with_context(|| format!("starting {:?}", cmd.get_program()))?,
            false,
        )
    };
    let passed = !timed_out && status.success();
    if timed_out {
        eprintln!("{} timed out after {seconds}s", cfg.target);
    } else if !passed {
        eprintln!("{:?} exited with {status}", cmd.get_program());
    }
    let mut record = None;
    if let Some((mut stdout, mut stderr)) = logs {
        if output.show(passed) {
            stdout.rewind()?;
            stderr.rewind()?;
            std::io::copy(&mut stdout, &mut std::io::stdout().lock())?;
            std::io::copy(&mut stderr, &mut std::io::stderr().lock())?;
        }
        const LIMIT: u64 = 1024 * 1024;
        if !timed_out
            && status.code().is_some()
            && stdout.metadata()?.len() + stderr.metadata()?.len() <= LIMIT
        {
            let encode = |mut f: fs::File| -> Result<String> {
                f.rewind()?;
                let mut bytes = vec![];
                f.take(LIMIT + 1).read_to_end(&mut bytes)?;
                Ok(STANDARD.encode(bytes))
            };
            record = Some(Record {
                passed,
                stdout: encode(stdout)?,
                stderr: encode(stderr)?,
            });
        }
    }
    Ok(Outcome { passed, record })
}

pub(super) struct Cache<'a> {
    index: &'a mut Index,
    inputs: Vec<PathBuf>,
    digest: String,
    key: String,
    enabled: bool,
}

impl<'a> Cache<'a> {
    pub fn new(program: &Program, action: &J, index: &'a mut Index, attempts: u32) -> Result<Self> {
        let cfg = program.cfg;
        let mut env_hash = Sha256::new();
        if !cfg.sandbox {
            // Unsandboxed tests inherit the host environment, including non-UTF8 values.
            let vars: std::collections::BTreeMap<_, _> = env::vars_os().collect();
            for (name, value) in vars {
                env_hash.update(name.as_encoded_bytes());
                env_hash.update([0]);
                env_hash.update(value.as_encoded_bytes());
                env_hash.update([0]);
            }
        }
        let inputs: Vec<_> = program.reads.iter().cloned().collect();
        let digest = index.digest(&inputs, "")?;
        let key = sha(serde_json::to_vec(&(
            "test-v2",
            &cfg.src,
            &cfg.target,
            action,
            &inputs,
            &program.files,
            &digest,
            cfg.sandbox,
            &program.args,
            &cfg.args,
            &program.env,
            &cfg.test_env,
            format!("{:x}", env_hash.finalize()),
            &program.settings,
            cfg.runs.unwrap_or(1),
            attempts,
        ))?);
        let enabled = cfg.test_cache != CacheMode::No
            && cfg.test_output != Output::Streamed
            && (cfg.test_cache == CacheMode::Yes || cfg.runs.unwrap_or(1) == 1)
            && !list(&action["attrs"]["tags"])
                .iter()
                .any(|tag| tag == "external" || tag == "no-cache");
        Ok(Self {
            index,
            inputs,
            digest,
            key,
            enabled,
        })
    }

    fn path(&self, cfg: &Config, run: u32, shard: u32) -> PathBuf {
        cfg.cache
            .join("test-results")
            .join(format!("{}-{run}-{shard}", self.key))
    }

    pub fn lookup(&self, cfg: &Config, run: u32, shard: u32) -> Result<Option<bool>> {
        let path = self.path(cfg, run, shard);
        if self.enabled
            && let Some(record) = state::load::<Record>(&path)
            && (record.passed || cfg.test_cache == CacheMode::Yes)
            && let (Ok(stdout), Ok(stderr)) = (
                STANDARD.decode(record.stdout),
                STANDARD.decode(record.stderr),
            )
        {
            if cfg.test_output.show(record.passed) {
                std::io::stdout().write_all(&stdout)?;
                std::io::stderr().write_all(&stderr)?;
            }
            eprintln!(
                "{} run {run}, shard {shard}: {} (cached)",
                cfg.target,
                if record.passed { "PASSED" } else { "FAILED" }
            );
            return Ok(Some(record.passed));
        }
        // A forced rerun must not leave a stale success behind on failure.
        if let Err(e) = fs::remove_file(path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(e.into());
        }
        Ok(None)
    }

    pub fn store(&mut self, cfg: &Config, run: u32, shard: u32, outcome: Outcome) -> Result<()> {
        if !self.enabled || (!outcome.passed && cfg.test_cache != CacheMode::Yes) {
            return Ok(());
        }
        if let Some(record) = outcome.record {
            ensure!(
                self.index.digest(&self.inputs, "")? == self.digest,
                "inputs changed during test {}",
                cfg.target
            );
            let path = self.path(cfg, run, shard);
            fs::create_dir_all(path.parent().unwrap())?;
            state::save(path, &record)?;
        }
        Ok(())
    }
}

// Keep the child unreaped until after signaling its process group so the
// kernel cannot reuse its PID for another group between the check and kill.
fn wait_test(cmd: &mut Command, seconds: u32) -> Result<(std::process::ExitStatus, bool)> {
    use std::os::unix::process::CommandExt;
    use std::time::Duration;
    let mut child = cmd
        .process_group(0)
        .spawn()
        .with_context(|| format!("starting {:?}", cmd.get_program()))?;
    let deadline = Instant::now() + Duration::from_secs(u64::from(seconds));
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok((status, false));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            if unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) } != 0 {
                child.kill()?;
            }
            return Ok((child.wait()?, true));
        }
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
    }
}
