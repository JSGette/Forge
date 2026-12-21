// A successful Go build can be reused without materializing the action graph.
use super::*;
use serde::{Deserialize, Serialize};
use watches::Watches;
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
