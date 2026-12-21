//! Repository files are private to the evaluation until it completes successfully.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::os::unix::fs::PermissionsExt;

pub fn write(dir: &Path, files: &J) -> Result<()> {
    for (name, file) in files.as_object().context("repository files")? {
        let path = dir.join(relative(name)?);
        fs::create_dir_all(path.parent().unwrap())?;
        let data = bytes(file)?;
        fs::write(&path, data)?;
        fs::set_permissions(
            path,
            fs::Permissions::from_mode(if file["executable"] == true {
                0o755
            } else {
                0o644
            }),
        )?;
    }
    Ok(())
}
fn bytes(file: &J) -> Result<Vec<u8>> {
    if let Some(data) = file["base64"].as_str() {
        return Ok(STANDARD.decode(data)?);
    }
    Ok(file["content"]
        .as_str()
        .context("missing file content")?
        .as_bytes()
        .to_vec())
}
fn snapshot(root: &Path, prefix: &str) -> Result<J> {
    let mut files = json!({});
    let prefix = if prefix.is_empty() {
        PathBuf::new()
    } else {
        relative(prefix)?
    };
    for entry in walkdir::WalkDir::new(root).sort_by_file_name() {
        let e = entry?;
        if e.file_type().is_dir() {
            continue;
        }
        ensure!(
            e.file_type().is_file(),
            "repository outputs must be regular files"
        );
        let path = prefix.join(e.path().strip_prefix(root)?);
        files[path.to_str().context("repository path")?] = json!({"base64":STANDARD.encode(fs::read(e.path())?),"executable":e.metadata()?.permissions().mode()&0o111 != 0});
    }
    Ok(files)
}

pub fn op(cfg: &Config, inputs: &mut BTreeMap<PathBuf, String>, op: &str, spec: &J) -> Result<J> {
    let reg = registry::Registry {
        cfg,
        lock: &J::Null,
    };
    let path = s(&spec["path"]);
    match op {
        "read" => {
            if let Some(input) = spec["files"].get(path) {
                return Ok(json!(String::from_utf8(bytes(input)?)?));
            }
            let file = cfg.src.join(file_label(path)?).canonicalize()?;
            ensure!(
                file.starts_with(&cfg.src),
                "repository input escaped workspace"
            );
            let data = fs::read_to_string(&file)?;
            inputs.insert(file, sha(&data));
            Ok(json!(data))
        }
        "download" => {
            let hash = s(&spec["sha256"]);
            ensure!(
                hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
                "download requires sha256"
            );
            let mut last = anyhow!("no download URLs");
            for url in strings(&spec["urls"]) {
                match reg.read(&url, Some(hash)) {
                    Ok(file) => {
                        let data = fs::read(file)?;
                        ensure!(sha(&data) == hash, "download changed during read");
                        inputs.insert(url.into(), hash.into());
                        return Ok(
                            json!({"base64":STANDARD.encode(data),"executable":spec["executable"]}),
                        );
                    }
                    Err(e) => last = e,
                }
            }
            Err(last)
        }
        "extract" => {
            let root = reg.archive(spec, "", inputs)?;
            snapshot(&root, path)
        }
        "execute" => {
            let dir = tempfile::tempdir_in(&cfg.cache)?;
            let repo = dir.path().join("repo");
            fs::create_dir(&repo)?;
            write(&repo, &spec["files"])?;
            let argv = strings(&spec["arguments"]);
            ensure!(!argv.is_empty(), "empty repository command");
            let mut cmd = Command::new(&cfg.host);
            cmd.current_dir(&repo)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", &repo)
                .env("TMPDIR", &repo)
                .arg("__repo")
                .args(argv)
                .arg(serde_json::to_string(&spec["environment"])?);
            let result = cmd.output()?;
            ensure!(
                result.status.code() != Some(125),
                "repository sandbox failed: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            let files = snapshot(&repo, "")?;
            Ok(
                json!({"files":files,"return_code":result.status.code().unwrap_or(-1),"stdout":String::from_utf8_lossy(&result.stdout),"stderr":String::from_utf8_lossy(&result.stderr)}),
            )
        }
        _ => bail!("unknown repository operation {op}"),
    }
}
