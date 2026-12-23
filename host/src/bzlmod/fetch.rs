//! Fetch pinned bootstrap bytes without a system TLS library or package manager.
use super::*;
use std::io::Read;
use ureq::tls::{Certificate, RootCerts, TlsConfig};

fn client(secure: bool, pem: Option<&[u8]>, seconds: u64) -> Result<ureq::Agent> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut tls = TlsConfig::builder();
    if let Some(mut bytes) = pem {
        let roots = rustls_pemfile::certs(&mut bytes)
            .map(|cert| Ok(Certificate::from_der(&cert?).to_owned()))
            .collect::<Result<Vec<_>>>()?;
        ensure!(!roots.is_empty(), "no CA certificates in SSL_CERT_FILE");
        tls = tls.root_certs(RootCerts::new_with_certs(&roots));
    }

    Ok(ureq::Agent::config_builder()
        .https_only(secure)
        .max_redirects(0)
        .tls_config(tls.build())
        .timeout_global(Some(std::time::Duration::from_secs(seconds)))
        .build()
        .new_agent())
}

fn get(agent: &ureq::Agent, url: &str) -> Result<ureq::http::Response<ureq::Body>> {
    use ureq::http::Uri;
    let mut next = url.to_owned();
    for _ in 0..=10 {
        let uri: Uri = next.parse()?;
        let scheme = uri.scheme_str().context("missing URL scheme")?;
        ensure!(
            matches!(scheme, "http" | "https")
                && !uri
                    .authority()
                    .context("missing authority")?
                    .as_str()
                    .contains('@'),
            "invalid download URL"
        );
        // A redirect must never forward headers selected for the previous URI.
        let response = credentials::http(&next, |headers| {
            let mut req = agent.get(&next);
            req.headers_mut()
                .context("invalid download request")?
                .extend(headers);
            Ok(req.call()?)
        })?;
        if response.status().is_success() {
            return Ok(response);
        }
        ensure!(
            matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308),
            "unexpected download status"
        );
        let location = response
            .headers()
            .get("location")
            .context("missing redirect location")?
            .to_str()?
            .split('#')
            .next()
            .unwrap();
        let base = format!("{scheme}://{}", uri.authority().unwrap());
        next = if location.starts_with("//") {
            format!("{scheme}:{location}")
        } else if location.starts_with('/') {
            format!("{base}{location}")
        } else if location.contains("://") {
            location.into()
        } else if location.starts_with('?') {
            format!("{base}{}{location}", uri.path())
        } else {
            format!(
                "{base}{}/{location}",
                uri.path().rsplit_once('/').map(|x| x.0).unwrap_or("")
            )
        };
        ensure!(
            scheme != "https" || next.starts_with("https://"),
            "refusing insecure download redirect"
        );
    }
    bail!("too many download redirects")
}

// Only retry transient failures. In particular, credentials::http owns the
// single refresh on 401 and an unsuccessful helper must not be run again.
fn retry(mut attempt: impl FnMut() -> Result<()>, delays: &[u64]) -> Result<()> {
    for &delay in delays {
        match attempt() {
            Ok(()) => return Ok(()),
            Err(e) => {
                let transient = match e.downcast_ref::<ureq::Error>() {
                    Some(ureq::Error::StatusCode(code)) => {
                        matches!(code, 408 | 429 | 500 | 502 | 503 | 504)
                    }
                    Some(_) => true,
                    None => e.is::<std::io::Error>(),
                };
                if !transient {
                    return Err(e);
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(delay));
    }
    attempt()
}

pub(super) fn registry_file(url: &str, dest: &mut fs::File) -> Result<()> {
    let pem = env::var_os("SSL_CERT_FILE").map(fs::read).transpose()?;
    let agent = client(false, pem.as_deref(), 120)?;
    retry(
        || {
            use std::io::Seek;
            let mut response = get(&agent, url)?;
            dest.rewind()?;
            dest.set_len(0)?;
            std::io::copy(&mut response.body_mut().as_reader(), dest)?;
            Ok(())
        },
        &[1, 2, 4],
    )
}

pub struct Downloads {
    dir: PathBuf,
    client: Option<ureq::Agent>,
}
impl Downloads {
    pub fn new(dir: PathBuf, offline: bool, pem: Option<&[u8]>) -> Result<Self> {
        fs::create_dir_all(&dir)?;
        let client = if offline {
            None
        } else {
            Some(client(true, pem, 900)?)
        };
        Ok(Self { dir, client })
    }
    pub fn get(&self, url: &str, pin: &str) -> Result<PathBuf> {
        ensure!(
            pin.len() == 64 && pin.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid SHA-256 pin for {url}"
        );
        let path = self.dir.join(pin);
        if path.exists() {
            ensure!(
                sha(fs::read(&path)?) == pin,
                "bootstrap checksum mismatch for {url}"
            );
            return Ok(path);
        }
        let agent = self
            .client
            .as_ref()
            .with_context(|| format!("offline bootstrap cache miss for {url}"))?;
        let attempt = || -> Result<()> {
            let mut tmp = tempfile::NamedTempFile::new_in(&self.dir)?;
            let mut response = get(agent, url)?;
            std::io::copy(
                &mut response.body_mut().as_reader().take(256 << 20),
                &mut tmp,
            )?;
            ensure!(
                sha(fs::read(tmp.path())?) == pin,
                "bootstrap checksum mismatch for {url}"
            );
            tmp.persist(&path)?;
            Ok(())
        };
        retry(attempt, &[1, 3]).with_context(|| format!("fetching {url}"))?;
        Ok(path)
    }
    pub fn packages(&self, base: &str, packages: &[(&str, &str)]) -> Result<()> {
        let queue = std::sync::Mutex::new(packages.iter());
        std::thread::scope(|scope| -> Result<()> {
            let mut workers = vec![];
            for _ in 0..8 {
                workers.push(scope.spawn(|| -> Result<()> {
                    loop {
                        let Some(&(pin, file)) = queue.lock().unwrap().next() else {
                            return Ok(());
                        };
                        self.get(&format!("{base}/{file}"), pin)?;
                    }
                }));
            }
            for w in workers {
                w.join().map_err(|_| anyhow!("bootstrap worker failed"))??;
            }
            Ok(())
        })
    }
    #[cfg(all(feature = "standalone", target_os = "linux"))]
    pub fn unpack(&self, pin: &str, dest: &Path) -> Result<()> {
        let file = fs::read(self.dir.join(pin))?;
        let payload = deb_payload(&file)?;
        let decoder = lzma_rust2::XzReader::new(payload, false);
        tar::Archive::new(decoder).unpack(dest)?;
        Ok(())
    }
}

// The locked Debian packages are ar containers with XZ-compressed tar payloads.
// Maintainer scripts and host package databases are deliberately unused.
#[cfg(all(feature = "standalone", target_os = "linux"))]
fn deb_payload(data: &[u8]) -> Result<&[u8]> {
    deb_members(data)?
        .into_iter()
        .find(|(name, _)| *name == "data.tar.xz")
        .map(|(_, data)| data)
        .context("expected a data.tar.xz member")
}

pub(super) fn ar_members(data: &[u8]) -> Result<Vec<(&str, &[u8])>> {
    let mut members = vec![];
    let mut ar = data
        .strip_prefix(b"!<arch>\n")
        .context("invalid ar archive")?;
    while let Some(header) = ar.get(..60) {
        ensure!(&header[58..] == b"`\n", "invalid ar header");
        let len = std::str::from_utf8(&header[48..58])?
            .trim()
            .parse::<usize>()?;
        let body = ar[60..].get(..len).context("truncated ar member")?;
        let name = std::str::from_utf8(&header[..16])?
            .trim()
            .trim_end_matches('/');
        ensure!(
            !name.is_empty() && !name.contains('/') && !matches!(name, "." | ".."),
            "invalid ar member name"
        );
        members.push((name, body));
        ar = ar[60..]
            .get(len + (len % 2)..)
            .context("truncated ar padding")?;
    }
    ensure!(ar.is_empty(), "truncated ar header");
    Ok(members)
}

pub(super) fn deb_members(data: &[u8]) -> Result<Vec<(&str, &[u8])>> {
    let members = ar_members(data)?;
    ensure!(
        members
            .first()
            .is_some_and(|(name, bytes)| *name == "debian-binary" && *bytes == b"2.0\n"),
        "unsupported Debian archive"
    );
    Ok(members)
}
