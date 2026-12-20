// Optional accelerators. A cache miss or unsupported input always permits a full action.
use super::*;
use state::{Index, publish, read};

const PROCESSORS: &str = include_str!("processors.txt");
const ALLOWED: &str = "Override SuppressWarnings Deprecated SafeVarargs FunctionalInterface link code param return throws linkplain see deprecated inheritDoc Nullable VisibleForTesting CanIgnoreReturnValue Immutable ThreadSafe VisibleForSerialization GuardedBy ForOverride Keep Subscribe ThreadCompatible FormatMethod CheckReturnValue";
fn safe(f: &Path) -> Result<bool> {
    let data = fs::read_to_string(f)?;
    if data.contains("\\u") {
        return Ok(false);
    }
    for line in data.lines().filter(|x| !x.trim_start().starts_with("//")) {
        for tail in line.split('@').skip(1) {
            let token = tail
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .next()
                .unwrap();
            if !ALLOWED.split_whitespace().any(|k| k == token) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
fn checksum(index: &mut Index, dir: &Path) -> Result<String> {
    index.digest(&[dir.join("out"), dir.join("thin.jar")], "")
}
pub struct Java {
    pointer: PathBuf,
    hashes: J,
    safe: Vec<String>,
    old: J,
}
impl Java {
    pub fn prepare(
        cfg: &Config,
        index: &mut Index,
        a: &mut J,
        paths: &[PathBuf],
        record: &str,
    ) -> Result<Self> {
        let sources: Vec<_> = strings(&a["sources"])
            .into_iter()
            .filter(|p| p.ends_with(".java"))
            .collect();
        let files: HashSet<_> = sources.iter().map(|p| cfg.src.join(p)).collect();
        let fixed: Vec<_> = paths
            .iter()
            .filter(|p| !files.contains(*p))
            .cloned()
            .collect();
        let pointer = cfg
            .cache
            .join(format!("java-{}", index.digest(&fixed, record)?));
        let old = read(&pointer);
        let known = a["plugins"]
            .as_object()
            .unwrap()
            .values()
            .all(|v| PROCESSORS.lines().any(|p| s(v) == p));
        let mut hashes = json!({});
        let mut eligible = vec![];
        let mut dirty = vec![];
        let old_safe: HashSet<_> = strings(&old["safe"]).into_iter().collect();
        for (i, p) in sources.iter().enumerate() {
            let f = cfg.src.join(p);
            hashes[p] = index.digest(std::slice::from_ref(&f), "")?.into();
            let changed = hashes[p] != old["hashes"][p];
            if changed {
                dirty.push(i);
            }
            if known
                && if changed {
                    safe(&f)?
                } else {
                    old_safe.contains(p)
                }
            {
                eligible.push(p.clone())
            }
        }
        if !cfg.verify
            && !dirty.is_empty()
            && old["hashes"]
                .as_object()
                .is_some_and(|x| x.keys().eq(sources.iter()))
        {
            let ids: HashMap<_, _> = sources
                .iter()
                .enumerate()
                .map(|(i, p)| (p.as_str(), i))
                .collect();
            let groups = a["libraries"]
                .as_object()
                .unwrap()
                .values()
                .map(|group| list(group).iter().map(|v| ids[s(v)]).collect::<Vec<_>>())
                .collect::<Vec<_>>();
            if let Some(selected) = java_selection(sources.len(), &dirty, &groups) {
                let selected: Vec<_> = selected.into_iter().map(|i| sources[i].clone()).collect();
                let prev = cfg.cache.join(s(&old["key"]));
                if !selected.is_empty()
                    && selected
                        .iter()
                        .all(|x| old_safe.contains(x) && eligible.contains(x))
                    && checksum(index, &prev).is_ok_and(|x| old["checksum"] == x)
                {
                    a["delta"] = json!({"selected":selected,"previous":prev});
                }
            }
        }
        a["worker"] = cfg.worker.into();
        a["cache"] = json!(cfg.cache);
        a["worker_key"] = index
            .digest(&[cfg.tools.join("jdk"), cfg.host.clone()], "worker")?
            .into();
        Ok(Self {
            pointer,
            hashes,
            safe: eligible,
            old,
        })
    }
    pub fn validate(&self, index: &mut Index, prev: &Path) -> Result<()> {
        ensure!(
            checksum(index, prev)? == self.old["checksum"],
            "baseline changed during compilation"
        );
        Ok(())
    }
    pub fn remember(self, index: &mut Index, entry: &Path) -> Result<()> {
        if entry.join("thin.jar").is_file() {
            publish(
                self.pointer,
                &json!({"key":entry.file_name().unwrap().to_string_lossy(),"checksum":checksum(index,entry)?,"hashes":self.hashes,"safe":self.safe}),
            )?
        }
        Ok(())
    }
}
const ZIPPER: &str = "431ffa677665019d91fb7724cc144ed9067a887345be59dd329ce0d5f6c02c3d";
pub struct Package {
    pub source: String,
    server: String,
    key: String,
}
impl Package {
    pub fn profile(a: &J, actions: &J) -> Option<Self> {
        let [cmd] = list(&a["commands"]) else {
            return None;
        };
        if cmd["mnemonic"] != "PackageZip" {
            return None;
        }
        let inputs = &a["inputs"];
        let [srv] = list(&inputs["server_jar"]) else {
            return None;
        };
        let [key] = list(&inputs["install_base_key"]) else {
            return None;
        };
        let [tool] = list(&inputs["_package_zipper"]) else {
            return None;
        };
        if !list(&cmd["argv"]).iter().eq([tool, &a["out"], srv, key]
            .into_iter()
            .chain(list(&inputs["srcs"])))
        {
            return None;
        }
        let producer = |p: &J| {
            a["deps"]
                .as_object()?
                .iter()
                .find(|(_, v)| *v == p)
                .map(|(k, _)| k.clone())
        };
        let zipper = &actions[producer(tool)?];
        if zipper["attrs"]["main_class"] != "com.google.devtools.build.zip.PackageZipper" {
            return None;
        }
        let mut sources = strings(&zipper["sources"])
            .into_iter()
            .filter(|p| p.ends_with("/PackageZipper.java"));
        let source = sources.next()?;
        if sources.next().is_some() {
            return None;
        }
        Some(Self {
            source,
            server: producer(srv)?,
            key: producer(key)?,
        })
    }
    pub fn prepare(
        &self,
        cfg: &Config,
        index: &mut Index,
        j: &Job,
        results: &HashMap<String, PathBuf>,
        a: &mut J,
    ) -> Result<Option<PathBuf>> {
        if sha(fs::read(cfg.src.join(&self.source))?) != ZIPPER {
            return Ok(None);
        }
        let mut rest = j.deps.clone();
        let server = rest.shift_remove(&self.server).context("server")?;
        rest.shift_remove(&self.key);
        let base = index.digest(&j.paths, &json!([j.system, a, rest]).to_string())?;
        let pointer = |d: &str| cfg.cache.join(format!("blocks-{base}-{d}"));
        a["package"] = json!({});
        if !cfg.verify {
            let change = read(results[&self.server].parent().unwrap().join("class-delta"));
            if change["to"] == server {
                let old = read(pointer(s(&change["from"])));
                let previous = cfg.cache.join(s(&old["key"])).join("out");
                if !old.is_null()
                    && index
                        .digest(std::slice::from_ref(&previous), "")
                        .is_ok_and(|x| old["digest"] == x)
                {
                    a["package"] = json!({"previous":previous.join(basename(s(&a["out"]))),"members":change["members"],"blocks":old["blocks"]});
                }
            }
        }
        Ok(Some(pointer(&server)))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn annotations() -> Result<()> {
        let f = tempfile::NamedTempFile::new()?;
        for source in [
            "@AutoValue",
            "@AutoCodec.Instantiator",
            "@Option",
            "@StarlarkMethod",
            "@SerializationConstant",
            "@Unknown",
            "\\u000a",
        ] {
            fs::write(f.path(), source)?;
            assert!(!safe(f.path())?)
        }
        for source in [
            "/** {@code sample} */",
            "@Override",
            "@Nullable",
            "// @ignored",
        ] {
            fs::write(f.path(), source)?;
            assert!(safe(f.path())?)
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn package_profile_requires_the_known_invocation() {
    let mut a = json!({
        "out":"p.zip","inputs":{"server_jar":["jar"],"install_base_key":["key"],
        "_package_zipper":["tool"],"srcs":["resource"]},
        "deps":{"server":"jar","key":"key","zipper":"tool","resource":"resource"},
        "commands":[{"mnemonic":"PackageZip","argv":["tool","p.zip","jar","key","resource"]}]
    });
    let tools = json!({"zipper":{"attrs":{"main_class":"com.google.devtools.build.zip.PackageZipper"},
                         "sources":["src/PackageZipper.java"]}});
    let profile = Package::profile(&a, &tools).unwrap();
    assert_eq!(profile.source, "src/PackageZipper.java");
    a["commands"][0]["argv"]
        .as_array_mut()
        .unwrap()
        .insert(1, "--fast".into());
    assert!(Package::profile(&a, &tools).is_none());
}

fn java_selection(count: usize, dirty: &[usize], groups: &[Vec<usize>]) -> Option<Vec<usize>> {
    let mut by_source = vec![vec![]; count];
    for group in groups {
        for &i in group {
            by_source[i].push(group);
        }
    }
    let mut pending = dirty.to_vec();
    let mut selected = BTreeSet::new();
    while let Some(i) = pending.pop() {
        if !selected.insert(i) {
            continue;
        }
        if by_source[i].is_empty()
            || selected.len() > 64
            || (count > 8 && selected.len() * 3 > count)
        {
            return None;
        }
        for group in &by_source[i] {
            pending.extend(*group);
        }
    }
    (!selected.is_empty()).then(|| selected.into_iter().collect())
}
#[test]
fn java_closure() {
    assert_eq!(
        java_selection(5, &[0], &[vec![1, 2], vec![0, 1], vec![3, 4]]),
        Some(vec![0, 1, 2])
    );
    assert_eq!(java_selection(12, &[0], &[vec![0, 1, 2, 3, 4]]), None);
    assert_eq!(java_selection(4, &[1], &[vec![0, 2]]), None);
}
