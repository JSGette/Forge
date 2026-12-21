//! Optional HTTP action cache and gRPC REAPI execution.
use super::*;
use prost::Message;
use std::os::unix::fs::PermissionsExt;
mod executor;
mod wire;
pub use executor::execute;
use wire::{ActionResult, Digest, File};

fn digest(data: &[u8]) -> Digest {
    Digest {
        hash: sha(data),
        size: data.len() as i64,
    }
}
fn output<'a>(result: &'a ActionResult, path: &str) -> Result<&'a File> {
    ensure!(
        result.code == 0,
        "remote action failed with exit code {}",
        result.code
    );
    let [file] = result.files.as_slice() else {
        bail!("expected a single remote output")
    };
    ensure!(
        file.path == path && !matches!(basename(path), "" | "." | ".."),
        "unexpected remote output path"
    );
    ensure!(
        file.digest.hash.len() == 64
            && file.digest.hash.bytes().all(|c| c.is_ascii_hexdigit())
            && (0..=128 * 1024 * 1024).contains(&file.digest.size),
        "invalid remote output digest or size"
    );
    Ok(file)
}
fn save(dir: &Path, file: &File, data: &[u8]) -> Result<()> {
    ensure!(file.digest == digest(data), "remote CAS digest mismatch");
    let path = dir.join(basename(&file.path));
    let mut f = fs::File::create_new(path)?;
    f.write_all(data)?;
    f.set_permissions(fs::Permissions::from_mode(if file.executable {
        0o755
    } else {
        0o644
    }))?;
    Ok(())
}

pub struct Cache {
    base: String,
    client: ureq::Agent,
}
impl Cache {
    pub fn new(base: &str) -> Result<Self> {
        ensure!(
            base.starts_with("https://") || base.starts_with("http://"),
            "expected HTTP(S) remote cache"
        );
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(std::time::Duration::from_secs(60)))
            .build()
            .new_agent();
        Ok(Self {
            base: base.trim_end_matches('/').into(),
            client,
        })
    }
    fn get(&self, kind: &str, key: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        let result = credentials::http(&self.base, |headers| {
            let mut req = self.client.get(format!("{}/{kind}/{key}", self.base));
            req.headers_mut()
                .context("invalid cache request")?
                .extend(headers);
            Ok(req.call()?)
        });
        match result {
            Ok(mut response) => {
                ensure!(response.status().is_success(), "remote cache GET failed");
                Ok(Some(
                    response
                        .body_mut()
                        .with_config()
                        .limit(limit)
                        .read_to_vec()?,
                ))
            }
            Err(e)
                if matches!(
                    e.downcast_ref::<ureq::Error>(),
                    Some(ureq::Error::StatusCode(404))
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
    fn put(&self, kind: &str, key: &str, data: &[u8]) -> Result<()> {
        let r = credentials::http(&self.base, |headers| {
            let mut req = self.client.put(format!("{}/{kind}/{key}", self.base));
            req.headers_mut()
                .context("invalid cache request")?
                .extend(headers);
            Ok(req.send(data)?)
        })?;
        ensure!(r.status().is_success(), "remote cache PUT failed");
        Ok(())
    }
    pub fn restore(&self, entry: &Path, key: &str, action: &J, index: &mut Index) -> Result<()> {
        let Some(data) = self.get("ac", key, 1024 * 1024)? else {
            return Ok(());
        };
        let result = ActionResult::decode(&*data)?;
        let file = output(&result, s(&action["out"]))?;
        let Some(bytes) = self.get("cas", &file.digest.hash, file.digest.size as u64 + 1)? else {
            return Ok(());
        };
        let stage = tempfile::tempdir_in(entry.parent().unwrap())?;
        let out = stage.path().join("out");
        fs::create_dir(&out)?;
        save(&out, file, &bytes)?;
        fs::write(stage.path().join("digest"), index.digest(&[out], "")?)?;
        fs::rename(stage.path(), entry)?;
        telemetry::info("cache", "remote cache hit");
        Ok(())
    }
    pub fn upload(&self, dir: &Path, key: &str, action: &J) -> Result<()> {
        let path = s(&action["out"]);
        let full = dir.join(basename(path));
        if !full.is_file() || full.is_symlink() || fs::read_dir(dir)?.count() != 1 {
            return Ok(());
        }
        let meta = full.metadata()?;
        if meta.len() > 128 * 1024 * 1024 {
            return Ok(());
        }
        let data = fs::read(full)?;
        let file = File {
            path: path.into(),
            digest: digest(&data),
            executable: meta.permissions().mode() & 0o111 != 0,
        };
        self.put("cas", &file.digest.hash, &data)?;
        let result = ActionResult {
            files: vec![file],
            ..Default::default()
        };
        self.put("ac", key, &result.encode_to_vec())
    }
}
