use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

pub struct Registry<'a> {
    pub cfg: &'a Config,
    pub lock: &'a J,
}
impl Registry<'_> {
    fn strip(spec: &J) -> Result<String> {
        let args = strings(&spec["patch_args"]);
        if args.is_empty() {
            return Ok(format!("-p{}", spec["patch_strip"].as_u64().unwrap_or(0)));
        }
        ensure!(
            args.len() == 1
                && args[0]
                    .strip_prefix("-p")
                    .is_some_and(|s| s.parse::<u32>().is_ok()),
            "unsupported patch_args"
        );
        Ok(args[0].clone())
    }
    fn patches(&self, spec: &J, inputs: &mut BTreeMap<PathBuf, String>) -> Result<Vec<PathBuf>> {
        ensure!(
            list(&spec["patch_cmds"]).is_empty(),
            "patch commands are unsupported"
        );
        let mut files = vec![];
        for label in strings(&spec["patches"]) {
            let path = self.cfg.src.join(file_label(&label)?);
            inputs.insert(
                path.clone(),
                sha(fs::read(&path).with_context(|| label.clone())?),
            );
            files.push(path);
        }
        Ok(files)
    }
    pub fn patch_module(
        &self,
        source: String,
        spec: &J,
        inputs: &mut BTreeMap<PathBuf, String>,
    ) -> Result<String> {
        let files = self.patches(spec, inputs)?;
        if files.is_empty() {
            return Ok(source);
        }
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("MODULE.bazel");
        fs::write(&path, source)?;
        for p in files {
            let bytes = fs::read(&p)?;
            if String::from_utf8_lossy(&bytes)
                .lines()
                .any(|l| l.starts_with("+++ ") && l.contains("MODULE.bazel"))
            {
                run(Command::new("git")
                    .current_dir(temp.path())
                    .args(["apply", "--include=MODULE.bazel", "--whitespace=nowarn"])
                    .arg(Self::strip(spec)?)
                    .arg(p))?;
            }
        }
        Ok(fs::read_to_string(path)?)
    }
    pub fn git(&self, spec: &J, inputs: &mut BTreeMap<PathBuf, String>) -> Result<PathBuf> {
        let commit = s(&spec["commit"]);
        ensure!(
            matches!(commit.len(), 40 | 64) && commit.bytes().all(|c| c.is_ascii_hexdigit()),
            "git_override requires a full commit ID"
        );
        let remote = s(&spec["remote"]);
        let local = remote.strip_prefix("file://").unwrap_or(remote);
        let path = Path::new(local);
        let local = path.is_absolute() && path.is_dir();
        ensure!(
            local || remote.starts_with("https://"),
            "expected a local or HTTPS git remote"
        );
        let files = self.patches(spec, inputs)?;
        let dir = self.cfg.cache.join("bzlmod/git");
        fs::create_dir_all(&dir)?;
        let out = dir.join(sha(serde_json::to_vec(&(
            spec,
            files.iter().map(|p| &inputs[p]).collect::<Vec<_>>(),
        ))?));
        if !out.exists() {
            ensure!(
                local || !self.cfg.modules.offline,
                "offline git cache miss for {commit}"
            );
            let tmp = tempfile::tempdir_in(&dir)?;
            let git = |args: &[&str]| {
                run(Command::new("git")
                    .current_dir(tmp.path())
                    .env("GIT_TERMINAL_PROMPT", "0")
                    .args(args))
            };
            git(&["init", "-q"])?;
            git(&["fetch", "-q", "--depth=1", "--no-tags", remote, commit])?;
            git(&["checkout", "-q", "--detach", commit])?;
            for patch in files {
                run(Command::new("git")
                    .current_dir(tmp.path())
                    .args(["apply", "--whitespace=nowarn"])
                    .arg(Self::strip(spec)?)
                    .arg(patch))?;
            }
            if let Err(e) = fs::rename(tmp.path(), &out)
                && !out.is_dir()
            {
                return Err(e.into());
            }
        }
        let prefix = s(&spec["strip_prefix"]);
        Ok(if prefix.is_empty() {
            out
        } else {
            out.join(relative(prefix)?)
        })
    }

    pub(super) fn read(&self, url: &str, hash: Option<&str>) -> Result<PathBuf> {
        ensure!(!url.starts_with('-'), "invalid URL");
        let local = url.strip_prefix("file://").unwrap_or(url);
        let remote = url.starts_with("https://") || url.starts_with("http://");
        let p = if !remote {
            ensure!(!local.contains("://"), "unsupported URL {url}");
            PathBuf::from(local)
        } else {
            let key = hash.unwrap_or_default();
            if !key.is_empty() {
                ensure!(
                    key.len() == 64 && key.bytes().all(|c| c.is_ascii_hexdigit()),
                    "invalid sha256"
                );
            }
            let shared = self.cfg.tools.join(format!(
                "deps/derived/repository_cache/content_addressable/sha256/{key}/file"
            ));
            let dir = self.cfg.cache.join("bzlmod/downloads");
            let path = dir.join(sha(format!("{url}\0{key}")));
            if !self.cfg.modules.native_agent && !key.is_empty() && shared.is_file() {
                shared
            } else if path.is_file() && (!key.is_empty() || self.cfg.modules.offline) {
                path
            } else {
                if let Some(pin) = hash
                    && url.starts_with("https://")
                {
                    let pem = env::var_os("SSL_CERT_FILE")
                        .filter(|_| !self.cfg.modules.offline)
                        .map(fs::read)
                        .transpose()?;
                    return fetch::Downloads::new(
                        dir.join("sha256"),
                        self.cfg.modules.offline,
                        pem.as_deref(),
                    )?
                    .get(url, pin);
                }
                ensure!(!self.cfg.modules.offline, "offline cache miss for {url}");
                fs::create_dir_all(&dir)?;
                let f = tempfile::NamedTempFile::new_in(&dir)?;
                run(Command::new("curl")
                    .args([
                        "--proto",
                        "=https,http",
                        "-fsSL",
                        "--retry",
                        "3",
                        "--max-time",
                        "120",
                        "-o",
                    ])
                    .arg(f.path())
                    .arg(url))?;
                if let Some(h) = hash {
                    ensure!(sha(fs::read(f.path())?) == h, "checksum mismatch for {url}");
                }
                f.persist(&path)?;
                path
            }
        };
        ensure!(p.is_file(), "missing {url}");
        if let Some(h) = hash {
            ensure!(sha(fs::read(&p)?) == h, "checksum mismatch for {url}");
        }
        Ok(p)
    }
    pub fn metadata(&self, url: &str, inputs: &mut BTreeMap<PathBuf, String>) -> Result<String> {
        let pin = &self.lock["registryFileHashes"][url];
        ensure!(
            pin.as_str().is_some() || self.cfg.modules.lock != "error",
            "missing registry pin for {url}"
        );
        let bytes = fs::read(self.read(url, pin.as_str())?)?;
        inputs.insert(url.into(), sha(&bytes));
        Ok(String::from_utf8(bytes)?)
    }
    pub fn archive(
        &self,
        spec: &J,
        base: &str,
        inputs: &mut BTreeMap<PathBuf, String>,
    ) -> Result<PathBuf> {
        let mut urls = strings(&spec["urls"]);
        if let Some(url) = spec["url"].as_str() {
            urls.push(url.into())
        }
        let hash = if let Some(h) = spec["integrity"].as_str().filter(|x| !x.is_empty()) {
            STANDARD
                .decode(
                    h.strip_prefix("sha256-")
                        .context("only sha256 SRI is supported")?,
                )?
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        } else {
            s(&spec["sha256"]).to_owned()
        };
        ensure!(hash.len() == 64, "archive needs a sha256 integrity pin");
        let mut error = anyhow!("no archive URLs");
        let mut archive = None;
        for url in urls {
            match self.read(&url, Some(&hash)) {
                Ok(path) => {
                    inputs.insert(url.clone().into(), hash.clone());
                    archive = Some((path, url));
                    break;
                }
                Err(e) => error = e,
            }
        }
        let (archive, url) = archive.ok_or(error)?;
        let mut patches = vec![];
        if let Some(map) = spec["patches"].as_object() {
            for (file, pin) in map {
                relative(file)?;
                let bytes = STANDARD.decode(
                    s(pin)
                        .strip_prefix("sha256-")
                        .context("invalid patch integrity")?,
                )?;
                let digest = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
                patches.push(self.read(&format!("{base}/patches/{file}"), Some(&digest))?);
            }
        } else {
            for label in strings(&spec["patches"]) {
                patches.push(self.cfg.src.join(file_label(&label)?))
            }
        }
        let mut ids = vec![];
        for p in &patches {
            let digest = sha(fs::read(p)?);
            inputs.insert(p.clone(), digest.clone());
            ids.push(digest);
        }
        ensure!(
            list(&spec["patch_cmds"]).is_empty()
                && spec["overlay"].as_object().is_none_or(|o| o.is_empty()),
            "archive overlays or patch commands unsupported"
        );
        let dir = self.cfg.cache.join("bzlmod/repos");
        fs::create_dir_all(&dir)?;
        let out = dir.join(sha(serde_json::to_vec(&(spec, ids))?));
        if !out.exists() {
            let tmp = tempfile::tempdir_in(&dir)?;
            let tree = tmp.path().join("repo");
            fs::create_dir(&tree)?;
            if url.ends_with(".zip") || spec["type"] == "zip" {
                run(Command::new("unzip")
                    .arg("-q")
                    .arg(archive)
                    .arg("-d")
                    .arg(&tree))?;
            } else if url.ends_with(".tar.gz") || url.ends_with(".tgz") || spec["type"] == "tar.gz"
            {
                tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(archive)?))
                    .unpack(&tree)?;
            } else {
                run(Command::new("tar")
                    .args(["--no-same-owner", "--no-same-permissions", "-xf"])
                    .arg(archive)
                    .arg("-C")
                    .arg(&tree))?;
            }
            let prefix = s(&spec["strip_prefix"]);
            let repo = if prefix.is_empty() {
                tree.clone()
            } else {
                tree.join(relative(prefix)?)
            };
            ensure!(
                repo.canonicalize()?.starts_with(tree.canonicalize()?) && !repo.is_symlink(),
                "invalid strip_prefix"
            );
            for patch in patches {
                // Some upstream archives contain CRLF files but publish LF patches.
                run(Command::new("git")
                    .current_dir(&repo)
                    .env("GIT_CEILING_DIRECTORIES", repo.parent().unwrap())
                    .args(["apply", "--whitespace=nowarn", "--ignore-space-change"])
                    .arg(Self::strip(spec)?)
                    .arg(patch.canonicalize()?))
                .with_context(|| patch.display().to_string())?;
            }
            if let Some(content) = spec["build_file_content"].as_str() {
                let file = repo.join("BUILD.bazel");
                ensure!(!file.is_symlink(), "symlinked BUILD");
                fs::write(file, content)?;
            }
            if let Err(e) = fs::rename(repo, &out)
                && !out.is_dir()
            {
                return Err(e.into());
            }
        }
        Ok(out)
    }
    pub fn source(
        &self,
        base: &str,
        registry: &str,
        over: &J,
        inputs: &mut BTreeMap<PathBuf, String>,
    ) -> Result<PathBuf> {
        let spec: J =
            serde_json::from_str(&self.metadata(&format!("{base}/source.json"), inputs)?)?;
        let dir = match s(&spec["type"]) {
            "local_path" => {
                let mut path = PathBuf::from(s(&spec["path"]));
                if path.is_relative() {
                    let root = Path::new(registry.strip_prefix("file://").unwrap_or(registry));
                    let settings: J = serde_json::from_str(
                        &self.metadata(&format!("{registry}/bazel_registry.json"), inputs)?,
                    )?;
                    path = root.join(s(&settings["module_base_path"])).join(path)
                }
                Ok(path.canonicalize()?)
            }
            "archive" | "" | "zip" | "tar.gz" => self.archive(&spec, base, inputs),
            "git_repository" => self.git(&spec, inputs),
            t => bail!("unsupported registry source type {t}"),
        }?;
        let patches = self.patches(over, inputs)?;
        if patches.is_empty() {
            return Ok(dir);
        }
        let cache = self.cfg.cache.join("bzlmod/patched");
        fs::create_dir_all(&cache)?;
        let out = cache.join(sha(serde_json::to_vec(&(
            &spec,
            over,
            patches.iter().map(|p| &inputs[p]).collect::<Vec<_>>(),
        ))?));
        if !out.is_dir() {
            let tmp = tempfile::tempdir_in(&cache)?;
            run(Command::new("cp")
                .arg("-a")
                .arg(dir.join("."))
                .arg(tmp.path()))?;
            for p in patches {
                run(Command::new("patch")
                    .current_dir(tmp.path())
                    .args(["--silent", "--batch"])
                    .arg(Self::strip(over)?)
                    .arg("-i")
                    .arg(p))?;
            }
            if let Err(e) = fs::rename(tmp.path(), &out)
                && !out.is_dir()
            {
                return Err(e.into());
            }
        }
        Ok(out)
    }
}
