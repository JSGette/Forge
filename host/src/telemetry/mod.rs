//! One invocation tree for OTLP, structured output, the profiler and BEP.
use super::*;
use std::io::Read;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
mod bes;
#[derive(Default, Clone)]
pub struct Options {
    pub trace: Option<PathBuf>,
    pub profile: Option<PathBuf>,
    pub logs: Option<PathBuf>,
    pub bep: Option<PathBuf>,
    pub binary: Option<PathBuf>,
    pub backend: Option<String>,
    pub endpoint: Option<String>,
    pub project: String,
}
struct Span {
    id: String,
    parent: String,
    name: String,
    start: u64,
    end: u64,
    attrs: J,
    error: Option<String>,
}
struct Session {
    opt: Options,
    trace: String,
    invocation: String,
    spans: Vec<Span>,
    active: HashMap<String, usize>,
    phase: usize,
    logs: Vec<J>,
    stream: Option<fs::File>,
    stream_error: Option<std::io::Error>,
    command: String,
    epoch: u64,
    clock: Instant,
}
static SESSION: Mutex<Option<Session>> = Mutex::new(None);
fn with(f: impl FnOnce(&mut Session)) {
    if let Some(sess) = SESSION.lock().unwrap().as_mut() {
        f(sess)
    }
}
fn random() -> Result<String> {
    let mut bytes = [0u8; 16];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    bytes[6] = bytes[6] & 15 | 64;
    bytes[8] = bytes[8] & 63 | 128;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}
fn value(v: &J) -> J {
    match v {
        J::Bool(_) => json!({"boolValue":v}),
        J::Number(_) => json!({"intValue":v.to_string()}),
        J::String(_) => json!({"stringValue":v}),
        _ => json!({"stringValue":v.to_string()}),
    }
}
fn attrs(m: &J) -> Vec<J> {
    m.as_object()
        .into_iter()
        .flatten()
        .map(|(k, v)| json!({"key":k,"value":value(v)}))
        .collect()
}
impl Session {
    fn now(&self) -> u64 {
        self.epoch + self.clock.elapsed().as_nanos() as u64
    }
    fn open(&mut self, parent: String, name: &str, attrs: J) -> usize {
        let i = self.spans.len();
        let seed = u64::from_str_radix(&self.invocation[..8], 16).unwrap();
        self.spans.push(Span {
            id: format!("{seed:08x}{:08x}", i + 1),
            parent,
            name: name.into(),
            start: self.now(),
            end: 0,
            attrs,
            error: None,
        });
        i
    }
    fn close(&mut self, i: usize, error: Option<String>) {
        self.spans[i].end = self.now();
        self.spans[i].error = error;
    }
    fn log(&mut self, index: usize, level: &str, category: &str, message: &str) {
        let record = json!({"time_unix_nano":self.now().to_string(),"trace_id":self.trace,"span_id":self.spans[index].id,"level":level,"category":category,"message":message});
        if let Some(file) = &mut self.stream
            && let Err(e) = writeln!(file, "{record}")
        {
            self.stream_error = Some(e);
            self.stream = None;
        }
        if self.opt.endpoint.is_some() {
            self.logs.push(record);
        }
    }
    fn export(&self) -> Result<()> {
        let opt = &self.opt;
        if let Some(e) = &self.stream_error {
            bail!("writing log stream: {e}");
        }
        if let Some(path) = &opt.profile {
            let events:Vec<_>=self.spans.iter().map(|p|{
                let mut args=p.attrs.clone();args["trace_id"]=json!(self.trace);args["span_id"]=json!(p.id);args["parent_span_id"]=json!(p.parent);
                args["success"]=json!(p.error.is_none());
                json!({"name":p.name,"cat":"forge","ph":"X","pid":1,"tid":p.attrs["forge.worker"].as_u64().unwrap_or(0),"ts":(p.start-self.epoch) as f64/1000.0,"dur":(p.end-p.start) as f64/1000.0,"args":args})
            }).collect();
            fs::write(path, serde_json::to_vec(&json!({"traceEvents":events}))?)?;
        }
        let resource = json!({"attributes":attrs(&json!({"service.name":"forge","service.version":env!("CARGO_PKG_VERSION")}))});
        let scope = json!({"name":"forge.host"});
        if opt.trace.is_some() || opt.endpoint.is_some() {
            let spans:Vec<_>=self.spans.iter().map(|p|{
                let mut span=json!({"traceId":self.trace,"spanId":p.id,"name":p.name,"kind":1,"startTimeUnixNano":p.start.to_string(),"endTimeUnixNano":p.end.to_string(),"attributes":attrs(&p.attrs),
                    "status":if let Some(message)=&p.error{json!({"code":2,"message":message})}else{json!({"code":1})}});
                if !p.parent.is_empty(){span["parentSpanId"]=json!(p.parent)}
                span
            }).collect();
            let body = serde_json::to_vec(
                &json!({"resourceSpans":[{"resource":resource,"scopeSpans":[{"scope":scope,"spans":spans}]}]}),
            )?;
            if let Some(path) = &opt.trace {
                fs::write(path, &body)?
            }
            if let Some(base) = &opt.endpoint {
                post(base, "traces", &body)?;
                let logs:Vec<_>=self.logs.iter().map(|l|json!({"traceId":l["trace_id"],"spanId":l["span_id"],"timeUnixNano":l["time_unix_nano"],"severityText":l["level"],"severityNumber":if l["level"]=="ERROR"{17}else if l["level"]=="WARN"{13}else{9},"body":value(&l["message"]),"attributes":attrs(&json!({"forge.log.category":l["category"]}))})).collect();
                post(
                    base,
                    "logs",
                    &serde_json::to_vec(
                        &json!({"resourceLogs":[{"resource":resource,"scopeLogs":[{"scope":scope,"logRecords":logs}]}]}),
                    )?,
                )?;
            }
        }
        if opt.bep.is_some() || opt.binary.is_some() || opt.backend.is_some() {
            bes::publish(self)?;
        }
        Ok(())
    }
}
fn post(base: &str, kind: &str, bytes: &[u8]) -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .max_redirects(0)
        .build()
        .new_agent();
    let response = client
        .post(format!("{}/v1/{kind}", base.trim_end_matches('/')))
        .header("Content-Type", "application/json")
        .send(bytes)
        .with_context(|| format!("OTLP {kind} export failed"))?;
    ensure!(response.status().is_success(), "OTLP {kind} export failed");
    Ok(())
}
#[cfg(all(feature = "standalone", target_os = "linux"))]
pub fn relocate(o: &Options) {
    with(|session| session.opt = o.clone());
}
pub fn start(cfg: &Config) -> Result<()> {
    let opt = cfg.telemetry.clone();
    if opt.trace.is_none()
        && opt.logs.is_none()
        && opt.profile.is_none()
        && opt.bep.is_none()
        && opt.binary.is_none()
        && opt.backend.is_none()
        && opt.endpoint.is_none()
    {
        return Ok(());
    }
    let id = random()?;
    let invocation = format!(
        "{}-{}-{}-{}-{}",
        &id[..8],
        &id[8..12],
        &id[12..16],
        &id[16..20],
        &id[20..]
    );
    let command = cfg.modules.command.clone().unwrap_or_else(|| {
        if !cfg.query.command.is_empty() {
            &cfg.query.command
        } else if cfg.run {
            "run"
        } else if cfg.test {
            "test"
        } else if cfg.inspect {
            "inspect"
        } else {
            "build"
        }
        .to_owned()
    });
    let paths: Vec<_> = [&opt.trace, &opt.logs, &opt.profile, &opt.bep, &opt.binary]
        .into_iter()
        .filter_map(|v| v.as_ref())
        .collect();
    ensure!(
        paths.iter().collect::<HashSet<_>>().len() == paths.len()
            && !cfg.dump.as_ref().is_some_and(|p| paths.contains(&p)),
        "telemetry and graph output paths must be distinct"
    );
    let mut trace = random()?;
    let mut parent = String::new();
    if let Ok(header) = env::var("TRACEPARENT")
        && let ["00", t, p, flags] = header.split('-').collect::<Vec<_>>().as_slice()
        && t.len() == 32
        && p.len() == 16
        && flags.len() == 2
        && [t, p, flags]
            .iter()
            .all(|v| v.bytes().all(|c| c.is_ascii_hexdigit()))
        && [t, p].iter().all(|v| v.bytes().any(|c| c != b'0'))
    {
        trace = t.to_ascii_lowercase();
        parent = p.to_ascii_lowercase();
    }
    let mut ses = Session {
        stream: opt.logs.as_ref().map(fs::File::create).transpose()?,
        opt,
        trace,
        invocation,
        command,
        spans: vec![],
        active: HashMap::new(),
        phase: 0,
        logs: vec![],
        stream_error: None,
        epoch: SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos() as u64,
        clock: Instant::now(),
    };
    let name = format!("forge.{}", ses.command);
    let flags = json!({"forge.invocation_id":ses.invocation,"forge.target":cfg.target,"forge.flags.jobs":cfg.jobs,"forge.flags.verify":cfg.verify,
        "forge.flags.graph":cfg.graph,"forge.flags.sandbox":cfg.sandbox,"forge.flags.worker":cfg.worker,"forge.flags.fast_link":cfg.fast_link,
        "forge.flags.go_linker":match cfg.go_linker{go_link::Linker::Auto=>"auto",go_link::Linker::Lld=>"lld",_=>"system"},
        "forge.flags.credential_helper":!cfg.credentials.helpers.is_empty(),"forge.flags.remote_cache":cfg.remote_cache.is_some(),"forge.flags.remote_executor":cfg.remote_executor.is_some(),
        "forge.flags.profile":ses.opt.profile.is_some(),"forge.flags.registry_count":cfg.modules.registry.len(),
        "forge.flags.offline":cfg.modules.offline,"forge.flags.ignore_dev_dependency":cfg.modules.nodev,
        "forge.flags.extra_toolchains":cfg.modules.extra.join(","),"forge.flags.platforms":cfg.modules.target,
        "forge.flags.lockfile_mode":if cfg.modules.lock.is_empty(){"read"}else{&cfg.modules.lock}});
    ses.open(parent, &name, flags);
    ses.log(0, "INFO", "invocation", "started");
    *SESSION.lock().unwrap() = Some(ses);
    Ok(())
}
pub fn phase(name: &str) {
    with(|s| {
        if s.phase != 0 {
            s.close(s.phase, None)
        }
        s.phase = s.open(s.spans[0].id.clone(), name, json!({}));
        s.log(s.phase, "INFO", "phase", name)
    })
}
pub fn report(category: &str, msg: std::fmt::Arguments<'_>) {
    eprintln!("{msg}");
    with(|s| s.log(s.phase, "INFO", category, &msg.to_string()))
}
pub fn info(category: &str, msg: &str) {
    with(|s| s.log(s.phase, "INFO", category, msg))
}
pub fn action(name: &str, a: &J, hit: bool) {
    with(|ses| {
        let worker = (1..)
            .find(|n| {
                !ses.active
                    .values()
                    .any(|i| ses.spans[*i].attrs["forge.worker"] == *n)
            })
            .unwrap();
        let i=ses.open(ses.spans[ses.phase].id.clone(),"forge.action",json!({"forge.action.id":name,"forge.action.label":a["label"].as_str().unwrap_or(name),"forge.action.kind":a["kind"].as_str().unwrap_or("action"),"forge.cache.hit":hit,"forge.worker":worker}));
        ses.log(i, "INFO", if hit { "cache" } else { "executor" }, name);
        if hit {
            ses.close(i, None)
        } else {
            ses.active.insert(name.into(), i);
        }
    })
}
pub fn complete(name: &str, error: Option<String>) {
    with(|s| {
        if let Some(i) = s.active.remove(name) {
            if let Some(msg) = &error {
                s.log(i, "ERROR", "executor", msg)
            } else {
                s.log(i, "INFO", "executor", "completed")
            }
            s.close(i, error)
        }
    })
}
pub fn execute(name: &str, cmd: &mut Command) -> Result<()> {
    if SESSION.lock().unwrap().is_none() {
        return run(cmd);
    }
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let capture = |stream: &str, reader: Box<dyn Read + Send>| {
        let mut reader = BufReader::new(reader);
        let mut line = vec![];
        let mut budget = 256 * 1024usize;
        while let Ok(n) = Read::by_ref(&mut reader)
            .take(64 * 1024)
            .read_until(b'\n', &mut line)
        {
            if n == 0 {
                break;
            }
            let _ = std::io::stderr().write_all(&line);
            if budget > 0 {
                let end = budget.min(line.len());
                budget -= end;
                with(|s| {
                    if let Some(&i) = s.active.get(name) {
                        s.log(
                            i,
                            "INFO",
                            stream,
                            String::from_utf8_lossy(&line[..end]).trim_end(),
                        );
                        if budget == 0 {
                            s.log(i, "WARN", stream, "capture limit reached")
                        }
                    }
                });
            }
            line.clear();
        }
    };
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| capture("stdout", Box::new(out)));
        capture("stderr", Box::new(err))
    });
    // A per-PID wait avoids counting other actions running in parallel.
    use std::os::unix::process::ExitStatusExt;
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    let mut raw = 0;
    loop {
        let pid = unsafe { libc::wait4(child.id() as _, &mut raw, 0, usage.as_mut_ptr()) };
        if pid > 0 {
            break;
        }
        let err = std::io::Error::last_os_error();
        if err.kind() != std::io::ErrorKind::Interrupted {
            return Err(err.into());
        }
    }
    let usage = unsafe { usage.assume_init() };
    let micros = |t: libc::timeval| t.tv_sec * 1_000_000 + i64::from(t.tv_usec);
    let status = std::process::ExitStatus::from_raw(raw);
    with(|s| {
        if let Some(&i) = s.active.get(name) {
            let attrs = &mut s.spans[i].attrs;
            attrs["process.cpu.user_us"] = json!(micros(usage.ru_utime));
            attrs["process.cpu.system_us"] = json!(micros(usage.ru_stime));
            attrs["process.memory.max_rss_bytes"] =
                json!(usage.ru_maxrss * if cfg!(target_os = "macos") { 1 } else { 1024 });
            attrs["process.io.input_blocks"] = json!(usage.ru_inblock);
            attrs["process.io.output_blocks"] = json!(usage.ru_oublock);
            attrs["process.page_faults.major"] = json!(usage.ru_majflt);
            attrs["process.page_faults.minor"] = json!(usage.ru_minflt);
            attrs["process.context_switches.voluntary"] = json!(usage.ru_nvcsw);
            attrs["process.context_switches.involuntary"] = json!(usage.ru_nivcsw);
        }
    });
    ensure!(status.success(), "{name} exited with {status}");
    Ok(())
}
pub fn finish(result: &Result<()>) -> Result<()> {
    if let Some(mut ses) = SESSION.lock().unwrap().take() {
        let error = result.as_ref().err().map(|e| format!("{e:#}"));
        for (_, i) in std::mem::take(&mut ses.active) {
            ses.close(i, Some("build interrupted".into()))
        }
        if ses.phase != 0 {
            ses.close(ses.phase, error.clone())
        }
        ses.log(
            0,
            if error.is_none() { "INFO" } else { "ERROR" },
            "invocation",
            error.as_deref().unwrap_or("finished"),
        );
        ses.close(0, error);
        ses.export().context("export telemetry")?;
    }
    Ok(())
}
