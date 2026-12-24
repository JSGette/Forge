// Private cache. Always publish the checksum and the serialized value together.
use super::*;
use std::os::unix::fs::MetadataExt;
use tempfile::NamedTempFile;

pub fn read(p: impl AsRef<Path>) -> J {
    load(p).unwrap_or_default()
}
pub fn load<T: serde::de::DeserializeOwned>(p: impl AsRef<Path>) -> Option<T> {
    let buf = fs::read(p).ok()?;
    if buf.get(64) != Some(&b'\n') || sha(&buf[65..]).as_bytes() != &buf[..64] {
        return None;
    }
    serde_json::from_slice(&buf[65..]).ok()
}
pub fn publish(p: impl AsRef<Path>, v: &J) -> Result<()> {
    save(p, v)
}
pub fn save<T: serde::Serialize>(p: impl AsRef<Path>, v: &T) -> Result<()> {
    let path = p.as_ref();
    let mut temp = NamedTempFile::new_in(path.parent().unwrap())?;
    let data = serde_json::to_vec(v)?;
    writeln!(temp, "{}", sha(&data))?;
    temp.write_all(&data)?;
    temp.persist(path)?;
    Ok(())
}
fn stamp(m: &fs::Metadata) -> J {
    json!([
        m.dev(),
        m.ino(),
        m.mode(),
        m.size(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec()
    ])
}
fn entries(p: &Path) -> Result<Vec<PathBuf>> {
    let mut files = fs::read_dir(p)?
        .map(|e| Ok(e?.path()))
        .collect::<Result<Vec<_>>>()?;
    files.sort();
    Ok(files)
}
pub struct Index {
    path: PathBuf,
    entries: J,
    reads: usize,
    verify: bool,
    pub watches: Option<watches::Watches>,
}
impl Index {
    pub fn new(cache: &Path, verify: bool) -> Self {
        let path = cache.join("file-index");
        let entries = if verify { J::Null } else { read(&path) };
        Self {
            path,
            entries,
            reads: 0,
            verify,
            watches: None,
        }
    }
    pub fn save(&self) -> Result<()> {
        if self.reads > 0 || self.verify {
            publish(&self.path, &self.entries)?
        }
        telemetry::report("cache", format_args!("index: hashed {} files", self.reads));
        Ok(())
    }
    fn file(&mut self, path: &Path, indexed: &Path, meta: &fs::Metadata) -> Result<String> {
        let key = indexed.to_str().context("non-UTF8 input")?;
        let st = stamp(meta);
        let prev = &self.entries[key];
        if prev[0] == st && prev[1].is_string() {
            return Ok(s(&prev[1]).into());
        }
        let mut file = fs::File::open(path)?;
        let mut h = Sha256::new();
        std::io::copy(&mut file, &mut h)?;
        ensure!(
            st == stamp(&file.metadata()?) && st == stamp(&path.metadata()?),
            "input changed while hashing {key}"
        );
        let hash = format!("{:x}", h.finalize());
        self.entries[key] = json!([st, hash]);
        self.reads += 1;
        Ok(hash)
    }
    fn tree(
        &mut self,
        p: &Path,
        published: Option<&Path>,
        h: &mut Sha256,
        stack: &mut HashSet<(u64, u64)>,
    ) -> Result<()> {
        let mut m = p
            .symlink_metadata()
            .with_context(|| p.display().to_string())?;
        let indexed = published.unwrap_or(p);
        if let Some(w) = &mut self.watches {
            w.node(indexed, &m)?
        }
        if m.is_symlink() {
            h.update(b"L");
            h.update(fs::read_link(p)?.as_os_str().as_encoded_bytes());
            h.update([0]);
            match p.metadata() {
                Ok(meta) => m = meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e.into()),
            }
        }
        if m.is_dir() {
            let id = (m.dev(), m.ino());
            ensure!(stack.insert(id), "directory cycle at {}", p.display());
            h.update(b"D");
            for f in entries(p)? {
                h.update(f.file_name().unwrap().as_encoded_bytes());
                h.update([0]);
                let dest = published.map(|d| d.join(f.file_name().unwrap()));
                self.tree(&f, dest.as_deref(), h, stack)?
            }
            h.update(b"E");
            stack.remove(&id);
        } else {
            h.update(if m.mode() & 0o111 != 0 { b"X" } else { b"F" });
            h.update(self.file(p, indexed, &m)?);
        }
        Ok(())
    }
    // A rename of stage/ preserves its children's inode identities. Record
    // output paths at their final location so the first reuse needs no rehash.
    pub fn output(&mut self, out: &Path, entry: &Path) -> Result<String> {
        let mut h = Sha256::new();
        h.update(b"\0out\0");
        self.tree(out, Some(&entry.join("out")), &mut h, &mut HashSet::new())?;
        Ok(format!("{:x}", h.finalize()))
    }
    pub fn digest(&mut self, paths: &[PathBuf], record: &str) -> Result<String> {
        let mut h = Sha256::new();
        h.update(record);
        h.update([0]);
        for p in paths {
            h.update(p.file_name().context("unnamed input")?.as_encoded_bytes());
            h.update([0]);
            self.tree(p, None, &mut h, &mut HashSet::new())?;
        }
        Ok(format!("{:x}", h.finalize()))
    }
}
// Atomic editor saves change directory metadata even when the glob's membership is unchanged.
fn listing(p: &Path) -> Result<J> {
    let mut h = Sha256::new();
    for entry in entries(p)? {
        h.update(entry.file_name().unwrap().as_encoded_bytes());
        h.update([
            0,
            entry.is_file() as u8,
            entry.is_dir() as u8,
            entry.is_symlink() as u8,
        ]);
    }
    Ok(format!("{:x}", h.finalize()).into())
}
fn snapshot(p: &Path) -> Result<J> {
    match p.metadata() {
        Ok(m) => Ok(json!([
            stamp(&m),
            if m.is_dir() { listing(p)? } else { J::Null }
        ])),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(J::Null),
        Err(e) => Err(e.into()),
    }
}
fn unchanged(p: &Path, old: &J) -> bool {
    match p.metadata() {
        Ok(m) => stamp(&m) == old[0] || m.is_dir() && listing(p).is_ok_and(|x| x == old[1]),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound && old.is_null(),
    }
}
pub fn graph(cfg: &mut Config) -> Result<J> {
    let version = Command::new("git")
        .arg("-C")
        .arg(&cfg.src)
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()?;
    let version = if version.status.success() {
        String::from_utf8(version.stdout)?.trim().to_owned()
    } else {
        "local".to_owned()
    };
    let file = cfg.cache.join(format!(
        "graph-{}",
        sha(format!("{}\0{}", cfg.src.display(), cfg.target))
    ));
    let mut profile = json!([cfg.resolved.key, version, stamp(&cfg.host.metadata()?)]);
    if !cfg.verify {
        let mut old = read(&file);
        if old["profile"] == profile
            && old["watches"].as_object().is_some_and(|w| {
                w.iter()
                    .all(|(p, rec)| unchanged(&cfg.resolved.path(&cfg.src, p), rec))
            })
            && list(&old["sources"])
                .iter()
                .all(|p| cfg.resolved.path(&cfg.src, s(p)).is_file())
        {
            telemetry::report("analysis", format_args!("analysis: hit"));
            return Ok(old["graph"].take());
        }
    }
    let (g, watches, sources) = analysis::analyze(cfg, &version)?;
    profile[0] = json!(cfg.resolved.key);
    let mut watch = json!({});
    for k in watches {
        watch[&k] = snapshot(&cfg.resolved.path(&cfg.src, &k))?
    }
    // Avoid cloning the full action graph while publishing the cache entry.
    let mut record = json!({"profile":profile,"sources":sources});
    record["watches"] = watch;
    record["graph"] = g;
    publish(file, &record)?;
    telemetry::report("analysis", format_args!("analysis: rebuilt"));
    Ok(record["graph"].take())
}
