//! Reachability, critical-path priority and result propagation. No I/O.
use super::*;
use std::collections::BinaryHeap;

// Iterative DFS keeps a deep dependency chain off the process stack.
pub fn postorder(root: usize, graph: &[Vec<usize>], labels: &[&str]) -> Result<Vec<usize>> {
    let mut state = vec![0; graph.len()];
    let mut stack = vec![(root, false)];
    let mut order = vec![];
    while let Some((i, done)) = stack.pop() {
        if done {
            state[i] = 2;
            order.push(i);
            continue;
        }
        match state[i] {
            1 => bail!("cycle through {}", labels[i]),
            2 => continue,
            _ => {}
        }
        state[i] = 1;
        stack.push((i, true));
        stack.extend(graph[i].iter().rev().map(|&j| (j, false)));
    }
    Ok(order)
}

#[derive(Default)]
pub struct Task {
    pub deps: Vec<String>,
    pub inputs: Vec<String>,
    pub cost: u64,
}
pub type Tasks = IndexMap<String, Task>;

pub fn parse_plan(input: &str) -> Result<Tasks> {
    let mut tasks = Tasks::new();
    for line in input
        .lines()
        .map(|l| l.split('#').next().unwrap().trim())
        .filter(|l| !l.is_empty())
    {
        let mut words = line.split_whitespace();
        let name = words.next().unwrap();
        let mut deps = IndexSet::new();
        loop {
            let word = words
                .next()
                .with_context(|| format!("missing | in {name}"))?;
            if word == "|" {
                break;
            }
            ensure!(
                deps.insert(word.to_owned()),
                "repeated dependency in {name}"
            );
        }
        let inputs = words.map(str::to_owned).collect::<Vec<_>>();
        ensure!(!inputs.iter().any(|w| w == "|"), "extra | in {name}");
        ensure!(
            tasks
                .insert(
                    name.into(),
                    Task {
                        deps: deps.into_iter().collect(),
                        inputs,
                        cost: 0
                    }
                )
                .is_none(),
            "duplicate action {name}"
        );
    }
    Ok(tasks)
}

#[derive(Default)]
struct State {
    consumers: Vec<usize>,
    remaining: usize,
    priority: u64,
    result: Option<String>,
}
pub struct Scheduler {
    pub tasks: Tasks,
    pub order: Vec<usize>,
    state: Vec<State>,
    ready: BinaryHeap<(u64, std::cmp::Reverse<usize>, usize)>,
    sequence: usize,
}
impl Scheduler {
    pub fn new(tasks: Tasks, target: &str) -> Result<Self> {
        let root = tasks
            .get_index_of(target)
            .with_context(|| format!("unknown action {target}"))?;
        let labels = tasks.keys().map(String::as_str).collect::<Vec<_>>();
        let mut graph = vec![vec![]; tasks.len()];
        let mut state: Vec<_> = tasks
            .values()
            .map(|t| State {
                priority: t.cost,
                remaining: t.deps.len(),
                ..State::default()
            })
            .collect();
        let mut visited = vec![false; tasks.len()];
        let mut pending = vec![root];
        while let Some(i) = pending.pop() {
            if std::mem::replace(&mut visited[i], true) {
                continue;
            }
            for dep in &tasks[i].deps {
                let j = tasks
                    .get_index_of(dep)
                    .with_context(|| format!("unknown action {dep}"))?;
                graph[i].push(j);
                pending.push(j);
            }
        }
        let order = postorder(root, &graph, &labels)?;
        // Use DFS completion order for consumers, preserving FIFO ties.
        for &i in &order {
            for &dep in &graph[i] {
                state[dep].consumers.push(i);
            }
        }
        for &i in order.iter().rev() {
            let tail = state[i]
                .consumers
                .iter()
                .map(|&j| state[j].priority)
                .max()
                .unwrap_or(0);
            state[i].priority = state[i].priority.saturating_add(tail);
        }
        let mut this = Self {
            tasks,
            order,
            state,
            ready: BinaryHeap::new(),
            sequence: 0,
        };
        for n in 0..this.order.len() {
            let i = this.order[n];
            if this.state[i].remaining == 0 {
                this.enqueue(i);
            }
        }
        Ok(this)
    }
    fn enqueue(&mut self, i: usize) {
        self.ready
            .push((self.state[i].priority, std::cmp::Reverse(self.sequence), i));
        self.sequence += 1;
    }
    pub fn pop(&mut self) -> Option<usize> {
        self.ready.pop().map(|v| v.2)
    }
    pub fn name(&self, i: usize) -> &str {
        self.tasks.get_index(i).unwrap().0
    }
    pub fn inputs(&self, i: usize) -> IndexMap<String, String> {
        self.tasks[i]
            .deps
            .iter()
            .map(|key| {
                let dep = self.tasks.get_index_of(key).unwrap();
                (
                    key.clone(),
                    self.state[dep]
                        .result
                        .clone()
                        .expect("ready task has complete inputs"),
                )
            })
            .collect()
    }
    pub fn complete(&mut self, i: usize, digest: String) {
        self.state[i].result = Some(digest);
        for j in std::mem::take(&mut self.state[i].consumers) {
            self.state[j].remaining -= 1;
            if self.state[j].remaining == 0 {
                self.enqueue(j);
            }
        }
    }
}

// Replay recorded costs without launching compilers. Only used by the benchmark CLI.
pub fn replay() -> Result<()> {
    let input: J = serde_json::from_reader(std::io::stdin().lock())?;
    let limit = input["jobs"].as_u64().context("missing job count")? as usize;
    ensure!(limit > 0, "jobs must be positive");
    let timed = input["timed"] == true;
    let mut tasks = Tasks::new();
    let mut duration = Vec::new();
    for (name, node) in input["actions"].as_object().context("missing actions")? {
        let ms = input["durations"][name]
            .as_u64()
            .context("missing duration")?;
        duration.push(ms);
        tasks.insert(
            name.clone(),
            Task {
                deps: strings(&node["deps"]),
                inputs: vec![],
                cost: if timed { ms } else { 0 },
            },
        );
    }
    let mut queue = Scheduler::new(tasks, s(&input["target"]))?;
    let mut running = BinaryHeap::new();
    let mut started = IndexMap::new();
    let mut now = 0u64;
    loop {
        while running.len() < limit {
            let Some(i) = queue.pop() else {
                break;
            };
            started.insert(queue.name(i).to_owned(), now);
            running.push(std::cmp::Reverse((
                now.checked_add(duration[i]).context("overflow")?,
                started.len(),
                i,
            )));
        }
        let Some(std::cmp::Reverse((finish, _, i))) = running.pop() else {
            break;
        };
        now = finish;
        queue.complete(i, "ok".into());
    }
    ensure!(
        started.len() == queue.tasks.len(),
        "expected fully reachable graph"
    );
    println!("{}", json!({"started":started,"elapsed":now}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn weighted_fifo() -> Result<()> {
        let mut tasks = parse_plan(
            "root independent chain last |\nindependent |\nchain first |\nfirst |\nlast |\nunused absent |",
        )?;
        for (t, c) in tasks.values_mut().zip([1, 10, 1, 10, 10, 999]) {
            t.cost = c;
        }
        let mut q = Scheduler::new(tasks, "root")?;
        let mut order = vec![];
        while let Some(i) = q.pop() {
            order.push(q.name(i).to_owned());
            q.complete(i, "hash".into());
        }
        assert_eq!(order, ["first", "independent", "last", "chain", "root"]);
        Ok(())
    }
}
