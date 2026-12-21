//! Bazel credential helper protocol. Headers stay in memory and out of action keys.
use super::*;
use std::io::Read;
use std::os::unix::{fs::PermissionsExt, process::CommandExt};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use ureq::http::{HeaderMap, HeaderName, HeaderValue, Uri};

mod broker;

#[derive(Default)]
pub struct Options {
    pub helpers: Vec<String>,
    pub timeout: Option<Duration>,
    pub ttl: Option<Duration>,
}
pub fn duration(s: &str) -> Result<Duration> {
    if s == "0" {
        return Ok(Duration::ZERO);
    }
    let i = s
        .find(|c: char| !c.is_ascii_digit())
        .context("credential helper duration requires a unit")?;
    let (n, unit) = s.split_at(i);
    let scale: u64 = match unit {
        "ns" => 1,
        "us" => 1000,
        "ms" => 1_000_000,
        "s" => 1_000_000_000,
        "m" => 60_000_000_000,
        "h" => 3_600_000_000_000,
        "d" => 86_400_000_000_000,
        _ => bail!("invalid credential helper duration unit"),
    };
    Ok(Duration::from_nanos(
        n.parse::<u64>()?
            .checked_mul(scale)
            .context("credential helper duration overflow")?,
    ))
}

type Headers = Vec<(String, String)>;
#[derive(Default)]
struct Helpers {
    workspace: PathBuf,
    exact: HashMap<String, PathBuf>,
    wildcard: HashMap<String, PathBuf>,
    fallback: Option<PathBuf>,
    timeout: Duration,
    ttl: Duration,
    cache: HashMap<String, (SystemTime, Headers)>,
}
static HELPERS: OnceLock<Mutex<Helpers>> = OnceLock::new();
pub fn enabled() -> bool {
    HELPERS.get().is_some() || broker::connected()
}

fn executable(workspace: &Path, path: &str) -> Result<PathBuf> {
    ensure!(!path.is_empty(), "empty credential helper path");
    let runnable = |p: &Path| {
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    let file = if let Some(rel) = path.strip_prefix("%workspace%/") {
        ensure!(
            !Path::new(rel).is_absolute(),
            "invalid workspace-relative credential helper"
        );
        workspace.join(rel)
    } else if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        ensure!(
            !path.contains('/'),
            "use an absolute helper path or %workspace%/path"
        );
        env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .map(|dir| dir.join(path))
            .find(|p| runnable(p))
            .context("credential helper not found in PATH")?
    };
    ensure!(
        runnable(&file),
        "credential helper missing or not executable"
    );
    Ok(std::path::absolute(file)?)
}
impl Helpers {
    fn add(&mut self, spec: &str) -> Result<()> {
        let Some((scope, path)) = spec.split_once('=') else {
            self.fallback = Some(executable(&self.workspace, spec)?);
            return Ok(());
        };
        let (domain, map) = if let Some(domain) = scope.strip_prefix("*.") {
            (domain, &mut self.wildcard)
        } else {
            (scope, &mut self.exact)
        };
        let domain = domain.trim_end_matches('.').to_ascii_lowercase();
        ensure!(
            domain.len() <= 253
                && domain
                    .split('.')
                    .all(|label| (1..=63).contains(&label.len())
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'-')),
            "invalid credential helper scope"
        );
        map.insert(domain, executable(&self.workspace, path)?);
        Ok(())
    }
    fn select(&self, host: &str) -> Option<&PathBuf> {
        let mut suffix = host;
        if let Some(p) = self.exact.get(host) {
            return Some(p);
        }
        loop {
            if let Some(p) = self.wildcard.get(suffix) {
                return Some(p);
            }
            let Some((_, parent)) = suffix.split_once('.') else {
                break;
            };
            suffix = parent;
        }
        self.fallback.as_ref()
    }
    fn get(&mut self, uri: &str) -> Result<Headers> {
        let parsed: Uri = uri.parse().context("invalid credential request URI")?;
        let host = parsed
            .host()
            .context("missing credential request host")?
            .trim_end_matches('.')
            .to_ascii_lowercase();
        let Some(path) = self.select(&host) else {
            return Ok(vec![]);
        };
        if let Some((end, values)) = self.cache.get(uri)
            && *end > SystemTime::now()
        {
            return Ok(values.clone());
        }
        let reply = invoke(path, &self.workspace, uri, self.timeout)?;
        let (values, end) = parse(&reply, self.ttl)?;
        self.cache.retain(|_, (end, _)| *end > SystemTime::now());
        if end > SystemTime::now() {
            self.cache.insert(uri.to_owned(), (end, values.clone()));
        }
        Ok(values)
    }
}
pub fn init(opts: &Options, src: &Path) -> Result<()> {
    if opts.helpers.is_empty() {
        return Ok(());
    }
    let mut helpers = Helpers {
        workspace: if src.as_os_str().is_empty() {
            env::current_dir()?
        } else {
            src.canonicalize()?
        },
        timeout: opts.timeout.unwrap_or(Duration::from_secs(10)),
        ttl: opts.ttl.unwrap_or(Duration::from_secs(1800)),
        ..Default::default()
    };
    for spec in &opts.helpers {
        helpers.add(spec)?;
    }
    HELPERS
        .set(Mutex::new(helpers))
        .map_err(|_| anyhow!("duplicate credential configuration"))?;
    #[cfg(all(feature = "standalone", target_os = "linux"))]
    broker::outside_sandbox()?;
    Ok(())
}

fn invoke(path: &Path, cwd: &Path, uri: &str, timeout: Duration) -> Result<Vec<u8>> {
    let request = serde_json::to_vec(&json!({"uri":uri}))?;
    let mut child = Command::new(path)
        .arg("get")
        .current_dir(cwd)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("starting credential helper")?;
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let start = Instant::now();
    std::thread::spawn(move || {
        // Static helpers can exit without reading the request.
        let _ = stdin.write_all(&request);
        drop(stdin);
        let mut buf = vec![];
        let result = stdout
            .take(1024 * 1024 + 1)
            .read_to_end(&mut buf)
            .map(|_| buf);
        let _ = tx.send(result);
    });
    let result = (|| -> Result<_> {
        let reply = rx
            .recv_timeout(timeout)
            .context("credential helper timed out")??;
        ensure!(
            reply.len() <= 1024 * 1024,
            "credential helper response too large"
        );
        loop {
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "credential helper exited with {status}");
                return Ok(reply);
            }
            ensure!(start.elapsed() < timeout, "credential helper timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
    })();
    if result.is_err() && child.try_wait()?.is_none() {
        // The helper leads a private process group, including shell children.
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        let _ = child.wait();
    }
    result
}

fn expires(text: &str) -> Result<SystemTime> {
    let format = regex::Regex::new(
        r"^([0-9]{4})-([0-9]{2})-([0-9]{2})[Tt]([0-9]{2}):([0-9]{2}):([0-9]{2})(?:\.([0-9]{1,9}))?([Zz]|[+-][0-9]{2}:[0-9]{2})$",
    )?;
    let fields = format
        .captures(text)
        .context("invalid credential helper expiration")?;
    let n = |i: usize| fields[i].parse::<i32>().unwrap();
    let date = [n(1) - 1900, n(2) - 1, n(3), n(4), n(5), n(6)];
    let mut time: libc::tm = unsafe { std::mem::zeroed() };
    [
        time.tm_year,
        time.tm_mon,
        time.tm_mday,
        time.tm_hour,
        time.tm_min,
        time.tm_sec,
    ] = date;
    let mut seconds = unsafe { libc::timegm(&mut time) };
    ensure!(
        [
            time.tm_year,
            time.tm_mon,
            time.tm_mday,
            time.tm_hour,
            time.tm_min,
            time.tm_sec
        ] == date,
        "invalid credential helper date"
    );
    let zone = &fields[8];
    if zone.len() > 1 {
        let hours = zone[1..3].parse::<i64>()?;
        let mins = zone[4..].parse::<i64>()?;
        ensure!(hours < 24 && mins < 60, "invalid credential helper offset");
        seconds -= if zone.starts_with('+') { 1 } else { -1 } * (hours * 3600 + mins * 60);
    }
    let fraction = fields.get(7).map(|v| v.as_str()).unwrap_or("");
    let nanos = format!("{fraction:0<9}").parse::<u32>()?;
    if seconds < 0 {
        return Ok(UNIX_EPOCH);
    }
    Ok(UNIX_EPOCH + Duration::new(seconds as u64, nanos))
}

fn parse(data: &[u8], ttl: Duration) -> Result<(Headers, SystemTime)> {
    // Do not include untrusted response data in diagnostics or telemetry.
    let response: J =
        serde_json::from_slice(data).map_err(|_| anyhow!("invalid credential helper JSON"))?;
    ensure!(
        response.is_object(),
        "expected credential helper response object"
    );
    let end = if response["expires"].is_null() {
        SystemTime::now()
            .checked_add(ttl)
            .context("credential cache duration overflow")?
    } else {
        expires(
            response["expires"]
                .as_str()
                .context("expected credential expiration string")?,
        )?
    };
    let mut headers = vec![];
    if !response["headers"].is_null() {
        for (name, values) in response["headers"]
            .as_object()
            .context("expected credential headers object")?
        {
            let key = HeaderName::from_bytes(name.as_bytes())
                .context("invalid credential header name")?;
            ensure!(
                !matches!(
                    key.as_str(),
                    "host"
                        | "content-length"
                        | "transfer-encoding"
                        | "connection"
                        | "proxy-authorization"
                        | "upgrade"
                        | "te"
                        | "trailer"
                ),
                "unsafe credential header"
            );
            for v in values
                .as_array()
                .context("expected credential header array")?
            {
                let v = v.as_str().context("expected credential header string")?;
                HeaderValue::from_str(v).context("invalid credential header value")?;
                headers.push((key.as_str().into(), v.into()));
            }
        }
    }
    Ok((headers, end))
}

fn headers(uri: &str, refresh: bool) -> Result<Headers> {
    if broker::connected() {
        return broker::request(uri, refresh);
    }
    let Some(helpers) = HELPERS.get() else {
        return Ok(vec![]);
    };
    let mut helpers = helpers
        .lock()
        .map_err(|_| anyhow!("credential helper unavailable"))?;
    if refresh {
        helpers.cache.remove(uri);
    }
    helpers.get(uri)
}

#[derive(Debug)]
struct AuthFailure(String);
impl std::fmt::Display for AuthFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "credential helper failed: {}", self.0)
    }
}

/// GET and PUT requests are replayable. Refresh once when a server rejects credentials.
pub fn http<T>(uri: &str, mut send: impl FnMut(HeaderMap) -> Result<T>) -> Result<T> {
    let mut refresh = false;
    loop {
        let mut map = HeaderMap::new();
        for (name, value) in
            headers(uri, refresh).map_err(|e| anyhow!(AuthFailure(format!("{e:#}"))))?
        {
            let mut value = HeaderValue::from_str(&value)?;
            value.set_sensitive(true);
            map.append(HeaderName::from_bytes(name.as_bytes())?, value);
        }
        let authenticated = !map.is_empty();
        match send(map) {
            Err(e)
                if authenticated
                    && !refresh
                    && matches!(
                        e.downcast_ref::<ureq::Error>(),
                        Some(ureq::Error::StatusCode(401))
                    ) =>
            {
                refresh = true;
            }
            result => return result,
        }
    }
}
pub fn grpc<T>(endpoint: &str, service: &str, payload: T) -> Result<tonic::Request<T>> {
    let mut request = tonic::Request::new(payload);
    if enabled() {
        let uri: Uri = endpoint.parse()?;
        let authority = uri.authority().context("missing gRPC authority")?;
        for (key, value) in headers(&format!("https://{authority}/{service}"), false)? {
            let key = tonic::metadata::MetadataKey::from_bytes(key.as_bytes())
                .context("invalid credential metadata key")?;
            let mut value = tonic::metadata::MetadataValue::try_from(value.as_str())
                .context("invalid credential metadata value")?;
            value.set_sensitive(true);
            request.metadata_mut().append(key, value);
        }
    }
    Ok(request)
}
pub use broker::{attach, worker};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn specificity_and_overrides() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = Helpers {
            workspace: temp.path().into(),
            ..Default::default()
        };
        for file in ["false", "true", "sh"] {
            let path = temp.path().join(file);
            fs::write(&path, "")?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
        for arg in [
            "%workspace%/false",
            "*.example.org=%workspace%/true",
            "*.dept.example.org=%workspace%/sh",
            "cache.dept.example.org=%workspace%/true",
            "cache.dept.example.org=%workspace%/false",
        ] {
            h.add(arg)?;
        }
        for (domain, helper) in [
            ("example.org", "true"),
            ("a.b.example.org", "true"),
            ("dept.example.org", "sh"),
            ("cache.dept.example.org", "false"),
            ("notexample.org", "false"),
        ] {
            assert_eq!(h.select(domain).unwrap().file_name().unwrap(), helper);
        }
        Ok(())
    }
    #[test]
    fn dates_and_validation() -> Result<()> {
        let epoch = UNIX_EPOCH + Duration::from_millis(1500);
        assert_eq!(expires("1970-01-01T01:00:01.5+01:00")?, epoch);
        assert_eq!(expires("1969-12-31T19:00:01.500-05:00")?, epoch);
        assert!(expires("2025-02-29T00:00:00Z").is_err());
        for data in [
            r#"{"headers":{"X":"scalar"}}"#,
            r#"{"headers":{"X":["a\rb"]}}"#,
            r#"{"headers":{"Host":["abc"]}}"#,
            r#"{"expires":1}"#,
        ] {
            assert!(parse(data.as_bytes(), Duration::ZERO).is_err());
        }
        Ok(())
    }
}
