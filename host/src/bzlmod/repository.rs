//! Repository files are private to the evaluation until it completes successfully.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::os::unix::fs::PermissionsExt;

use starlark::values::{Heap, StarlarkPagablePanic, StarlarkValue, Value, starlark_value};

// Retain the original label for reads, including the caller's repository mapping.
#[derive(
    Debug,
    starlark::any::ProvidesStaticType,
    allocative::Allocative,
    StarlarkPagablePanic,
    serde::Serialize,
)]
#[serde(transparent)]
pub(super) struct RepoPath {
    pub path: String,
    #[serde(skip)]
    pub exists: bool,
}
impl std::fmt::Display for RepoPath {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.path)
    }
}
#[starlark_value(type = "path")]
impl<'v> StarlarkValue<'v> for RepoPath {
    fn get_attr(&self, name: &str, heap: Heap<'v>) -> Option<Value<'v>> {
        match name {
            "exists" => Some(heap.alloc(self.exists)),
            "basename" => Some(heap.alloc(loader::name(&self.path).rsplit('/').next()?)),
            _ => None,
        }
    }
    fn dir_attr(&self) -> Vec<String> {
        vec!["exists".into(), "basename".into()]
    }
}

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
    let text = file["content"].as_str().context("missing file content")?;
    if file["legacy_utf8"] == false {
        return text
            .chars()
            .map(|ch| u8::try_from(ch as u32).context("expected byte string"))
            .collect();
    }
    Ok(text.as_bytes().to_vec())
}

// Keep binary repository inputs reversible for file(legacy_utf8 = False).
// Each byte maps to one character so Starlark slicing preserves byte offsets.
fn read_content(data: Vec<u8>) -> String {
    String::from_utf8(data)
        .unwrap_or_else(|err| err.into_bytes().into_iter().map(char::from).collect())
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

pub fn op(
    cfg: &Config,
    inputs: &mut BTreeMap<PathBuf, String>,
    operation: &str,
    spec: &J,
) -> Result<J> {
    let reg = registry::Registry {
        cfg,
        lock: &J::Null,
    };
    let path = s(&spec["path"]);
    match operation {
        "parse_netrc" => {
            let words = shlex::split(spec["contents"].as_str().context("expected netrc text")?)
                .context("invalid netrc syntax")?;
            let mut fields = words.into_iter();
            let mut machines = json!({});
            let mut current = None;
            while let Some(key) = fields.next() {
                match key.as_str() {
                    "machine" | "default" => {
                        let name = if key == "default" {
                            String::new()
                        } else {
                            fields.next().context("missing netrc machine")?
                        };
                        machines[&name] = json!({});
                        current = Some(name);
                    }
                    "login" | "password" | "account" => {
                        let machine = current.as_ref().context("missing netrc machine")?;
                        machines[machine][&key] =
                            json!(fields.next().context("missing netrc value")?);
                    }
                    _ => bail!("unsupported netrc field"),
                }
            }
            Ok(machines)
        }
        "getenv" => {
            let value = json!(cfg.modules.repo_env.get(path));
            inputs.insert(format!("repo_env:{path}").into(), sha(value.to_string()));
            Ok(value)
        }
        "os" => Ok(json!({
            "environ": cfg.modules.repo_env,
            "name": if platform::MACOS { "mac os x" } else { "linux" },
            "arch": if platform::ARM { "aarch64" } else { "amd64" },
        })),
        "which" => {
            ensure!(
                !path.is_empty() && !path.contains('/') && !matches!(path, "." | ".."),
                "which expects an executable name"
            );
            let search = cfg
                .modules
                .repo_env
                .get("PATH")
                .map(String::as_str)
                .unwrap_or("/usr/bin:/bin");
            for dir in std::env::split_paths(search).filter(|p| p.is_absolute()) {
                let tool = dir.join(path);
                if let Ok(meta) = tool.metadata()
                    && meta.is_file()
                    && meta.permissions().mode() & 0o111 != 0
                {
                    inputs.insert(tool.clone(), sha(fs::read(&tool)?));
                    return Ok(json!(tool));
                }
            }
            Ok(J::Null)
        }
        "read" | "watch" | "exists" => {
            if let Some(input) = spec["files"].get(path) {
                return Ok(json!(read_content(bytes(input)?)));
            }
            // The repository sandbox exposes release metadata for local tool
            // discovery. Other absolute paths must not grant host file access.
            let (root, file) = if matches!(path, "/etc/os-release" | "/usr/lib/os-release") {
                (None, PathBuf::from(path))
            } else {
                if operation == "exists" && !path.starts_with('@') && !path.starts_with("//") {
                    relative(path)?;
                    return Ok(json!(false));
                }
                let resolved = cfg.resolved.remap("", path)?;
                let (root, label) = match external_path(loader::pkg(&resolved)) {
                    Some((repo, rest)) if path.starts_with('@') => (
                        cfg.resolved
                            .roots
                            .get(repo)
                            .with_context(|| format!("unknown input repository {repo}"))?,
                        format!("//{rest}:{}", loader::name(&resolved)),
                    ),
                    _ => (&cfg.src, resolved),
                };
                (Some(root), root.join(file_label(&label)?))
            };
            if operation != "read" && !file.try_exists()? {
                inputs.insert(file, "missing".into());
                return Ok(json!(false));
            }
            let file = file
                .canonicalize()
                .with_context(|| format!("reading repository input {path}"))?;
            ensure!(
                match root {
                    Some(root) => file.starts_with(root),
                    None => matches!(
                        file.to_str(),
                        Some("/etc/os-release" | "/usr/lib/os-release")
                    ),
                },
                "repository input escaped workspace"
            );
            if operation == "exists" {
                inputs.entry(file).or_insert_with(|| "present".into());
                return Ok(json!(true));
            }
            let data = fs::read(&file)?;
            inputs.insert(file, sha(&data));
            if operation == "watch" {
                return Ok(J::Null);
            }
            Ok(json!(read_content(data)))
        }
        "metadata_download" => {
            relative(path)?;
            let hash = s(&spec["sha256"]);
            let mut last = anyhow!("no metadata URLs");
            for url in strings(&spec["urls"]) {
                let read = if hash.is_empty() {
                    ensure!(
                        url.starts_with("https://"),
                        "unpinned metadata requires HTTPS"
                    );
                    reg.metadata(&url, inputs)
                } else {
                    ensure!(
                        hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
                        "invalid metadata sha256"
                    );
                    reg.read(&url, Some(hash)).and_then(|p| {
                        let data = fs::read_to_string(p)?;
                        ensure!(sha(&data) == hash, "metadata checksum mismatch for {url}");
                        inputs.insert(url.clone().into(), hash.into());
                        Ok(data)
                    })
                };
                match read {
                    Ok(text) => return Ok(json!({"content":text, "sha256":sha(&text)})),
                    Err(error) => last = error,
                }
            }
            if spec["allow_fail"] == true {
                return Ok(J::Null);
            }
            Err(last)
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
        "extract_zip" => {
            ensure!(path.ends_with(".zip"), "ctx.extract requires a ZIP archive");
            // Keep the unpacker inside the same isolated scratch tree as
            // ctx.execute. Only regular files may leave the sandbox.
            let mut result = op(
                cfg,
                inputs,
                "execute",
                &json!({
                    "files":{"archive.zip":spec["archive"]},
                    "arguments":["unzip","-q","-o","archive.zip","-d","contents"],
                    "environment":{},
                }),
            )?;
            ensure!(
                result["return_code"] == 0,
                "ZIP extraction failed: {}",
                result["stderr"]
            );
            let mut out = json!({});
            for (file, data) in result["files"]
                .as_object_mut()
                .context("missing extracted files")?
            {
                if file == "archive.zip" {
                    continue;
                }
                let name = file
                    .strip_prefix("contents/")
                    .context("unexpected archive output")?;
                let renamed = spec["rename_files"]
                    .get(name)
                    .and_then(J::as_str)
                    .unwrap_or(name);
                relative(renamed)?;
                ensure!(
                    out.get(renamed).is_none(),
                    "duplicate archive output {renamed}"
                );
                out[renamed] = data.take();
            }
            Ok(out)
        }
        "patch" => {
            let strip = spec["strip"]
                .as_u64()
                .context("expected nonnegative patch strip count")?;
            let dir = tempfile::tempdir_in(&cfg.cache)?;
            let repo = dir.path().join("repo");
            fs::create_dir(&repo)?;
            write(&repo, &spec["files"])?;
            let patch = dir.path().join("input.patch");
            fs::write(
                &patch,
                spec["patch"].as_str().context("expected a text patch")?,
            )?;
            run(Command::new("git")
                .current_dir(&repo)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("GIT_CEILING_DIRECTORIES", dir.path())
                .args(["apply", "--whitespace=nowarn", "--ignore-space-change"])
                .arg(format!("-p{strip}"))
                .arg(patch.canonicalize()?))?;
            snapshot(&repo, "")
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
        _ => bail!("unknown repository operation {operation}"),
    }
}
