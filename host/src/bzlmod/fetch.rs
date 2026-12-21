//! Fetch pinned bootstrap bytes without a system TLS library or package manager.
use super::*;
use std::io::Read;
use ureq::tls::{Certificate, RootCerts, TlsConfig};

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
            let _ = rustls::crypto::ring::default_provider().install_default();
            let mut tls = TlsConfig::builder();
            if let Some(mut bytes) = pem {
                let roots = rustls_pemfile::certs(&mut bytes)
                    .map(|cert| Ok(Certificate::from_der(&cert?).to_owned()))
                    .collect::<Result<Vec<_>>>()?;
                ensure!(!roots.is_empty(), "no CA certificates in SSL_CERT_FILE");
                tls = tls.root_certs(RootCerts::new_with_certs(&roots));
            }
            Some(
                ureq::Agent::config_builder()
                    .https_only(true)
                    .tls_config(tls.build())
                    .timeout_global(Some(std::time::Duration::from_secs(900)))
                    .build()
                    .new_agent(),
            )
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
            let mut response = agent.get(url).call()?;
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
        for pause in [1, 3] {
            if attempt().is_ok() {
                return Ok(path);
            }
            std::thread::sleep(std::time::Duration::from_secs(pause));
        }
        attempt().with_context(|| format!("fetching {url}"))?;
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
    let mut ar = data
        .strip_prefix(b"!<arch>\n")
        .context("invalid Debian archive")?;
    while let Some(header) = ar.get(..60) {
        ensure!(&header[58..] == b"`\n", "invalid ar header");
        let len = std::str::from_utf8(&header[48..58])?
            .trim()
            .parse::<usize>()?;
        let body = ar[60..].get(..len).context("truncated ar member")?;
        if std::str::from_utf8(&header[..16])?
            .trim()
            .trim_end_matches('/')
            == "data.tar.xz"
        {
            return Ok(body);
        }
        ar = ar[60..]
            .get(len + (len % 2)..)
            .context("truncated ar padding")?;
    }
    bail!("expected a data.tar.xz member")
}
