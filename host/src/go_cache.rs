// A successful Go build can be reused without materializing the action graph.
// Observe the same files, directories and missing paths as analysis and hashing.
// Like the file index, this assumes a trusted local filesystem with reliable ctime.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;

type Stamp = [u64; 8];
fn identity(m: &fs::Metadata) -> Stamp {
    [
        m.dev(),
        m.ino(),
        m.mode() as u64,
        m.size(),
        m.mtime() as u64,
        m.mtime_nsec() as u64,
        m.ctime() as u64,
        m.ctime_nsec() as u64,
    ]
}
#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Observation {
    node: Stamp,
    target: Option<Stamp>,
}
fn observe(p: &Path, m: &fs::Metadata) -> Result<Observation> {
    let target = if m.is_symlink() {
        match p.metadata() {
            Ok(t) => Some(identity(&t)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        }
    } else {
        None
    };
    Ok(Observation {
        node: identity(m),
        target,
    })
}
fn stat(p: &Path) -> Result<Option<Observation>> {
    match p.symlink_metadata() {
        Ok(m) => Ok(Some(observe(p, &m)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct Watches(BTreeMap<PathBuf, Option<Observation>>);
impl Watches {
    pub fn path(&mut self, p: &Path) -> Result<()> {
        if !self.0.contains_key(p) {
            self.0.insert(p.to_owned(), stat(p)?);
        }
        Ok(())
    }
    pub fn node(&mut self, p: &Path, m: &fs::Metadata) -> Result<()> {
        let v = Some(observe(p, m)?);
        if self.0.get(p) != Some(&v) {
            self.0.insert(p.to_owned(), v);
        }
        Ok(())
    }
    pub fn valid(&self) -> bool {
        self.0
            .iter()
            .all(|(p, old)| stat(p).is_ok_and(|new| &new == old))
    }
    pub fn extend(&mut self, other: Self) {
        self.0.extend(other.0)
    }
}
#[derive(Serialize, Deserialize)]
struct Snapshot {
    watches: Watches,
    actions: Vec<(String, String, String)>,
    result: PathBuf,
}
pub struct Cache {
    graph: PathBuf,
    snapshot: PathBuf,
    pub costs: PathBuf,
}
impl Cache {
    pub fn new(cfg: &Config) -> Self {
        let key = sha(serde_json::to_vec(&(
            &cfg.src,
            &cfg.resolved.key,
            &cfg.tools,
            &cfg.host,
            &cfg.engine,
            &cfg.cache,
            &cfg.target,
        ))
        .unwrap());
        Self {
            graph: cfg.cache.join(format!("go-graph-{key}")),
            snapshot: cfg.cache.join(format!(
                "go-snapshot-{key}-{}-{}-{}",
                cfg.fast_link as u8,
                (cfg.go_linker == go_link::Linker::Lld) as u8,
                go_link::threads(cfg)
            )),
            costs: cfg.cache.join(format!("go-cost-{key}")),
        }
    }
    pub fn hit(&self) -> Option<PathBuf> {
        let snap: Snapshot = state::load(&self.snapshot)?;
        if !snap.watches.valid() {
            return None;
        }
        telemetry::report(
            "cache",
            format_args!("Go: snapshot hit, {} actions", snap.actions.len()),
        );
        let mut err = std::io::stderr().lock();
        telemetry::phase("forge.snapshot");
        for (action, label, kind) in snap.actions {
            telemetry::action(&action, &json!({"label":label,"kind":kind}), true);
            let _ = writeln!(err, "hit {action}");
        }
        Some(snap.result)
    }
    pub fn remember(
        &self,
        watches: Watches,
        results: &HashMap<String, PathBuf>,
        target: &str,
        graph: &J,
    ) -> Result<()> {
        let mut actions: Vec<_> = results
            .keys()
            .map(|k| {
                (
                    k.clone(),
                    s(&graph[k]["label"]).to_owned(),
                    s(&graph[k]["kind"]).to_owned(),
                )
            })
            .collect();
        actions.sort();
        state::save(
            &self.snapshot,
            &Snapshot {
                watches,
                actions,
                result: results[target].clone(),
            },
        )
    }
    pub fn graph(&self, index: &mut Index, toolchain: &str) -> Option<J> {
        let (saved, watches, graph): (String, Watches, J) = state::load(&self.graph)?;
        if saved != toolchain || !watches.valid() {
            return None;
        }
        index.watches.as_mut()?.extend(watches);
        telemetry::report("analysis", format_args!("Go: analysis hit"));
        Some(graph)
    }
    pub fn save_graph(
        &self,
        index: &mut Index,
        toolchain: &str,
        watches: Watches,
        graph: &J,
    ) -> Result<()> {
        state::save(&self.graph, &(toolchain, &watches, graph))?;
        index.watches.as_mut().unwrap().extend(watches);
        Ok(())
    }
}
