//! Expand workspace options before parsing the effective command. Keep option
//! values and everything after -- opaque, including strings like --config=x.
use super::*;

#[derive(Clone)]
pub struct OptionWord {
    pub name: String,
    pub value: Option<String>,
}

impl OptionWord {
    fn parse(
        token: String,
        rest: &mut std::iter::Peekable<impl Iterator<Item = String>>,
    ) -> Result<Self> {
        if token.starts_with("--")
            && let Some((name, value)) = token.split_once('=')
        {
            return Ok(Self {
                name: name.into(),
                value: Some(value.into()),
            });
        }
        let takes_value = obsolete(&token).unwrap_or_else(|| {
            matches!(token.as_str(), "-j" | "-c" | "mod")
                || (token.starts_with("--")
                    && !matches!(
                        token.as_str(),
                        "--workspace_rc"
                            | "--noworkspace_rc"
                            | "--ignore_all_rc_files"
                            | "--enable_platform_specific_config"
                            | "--noenable_platform_specific_config"
                            | "--keep_going"
                            | "--nokeep_going"
                            | "--discard_intermediates"
                            | "--deduplicate_intermediates"
                            | "--ignore_dev_dependency"
                            | "--prepared-go"
                            | "--offline"
                            | "--fast-link"
                            | "--sandbox"
                            | "--no-sandbox"
                            | "--worker"
                            | "--stop-worker"
                            | "--verify"
                            | "--graph"
                            | "--help"
                            | "--cache_test_results"
                            | "--nocache_test_results"
                    ))
        });
        let mode = token == "--cache_test_results"
            && rest.peek().is_some_and(|s| {
                matches!(
                    s.as_str(),
                    "yes" | "no" | "auto" | "1" | "0" | "true" | "false"
                )
            });
        let value = if takes_value || mode {
            rest.next()
        } else {
            None
        };
        Ok(Self { name: token, value })
    }

    fn boolean(&self) -> Result<bool> {
        match self.value.as_deref() {
            Some("false" | "0" | "no") => Ok(false),
            None | Some("true" | "1" | "yes") => Ok(true),
            _ => bail!("expected a boolean for {}", self.name),
        }
    }

    fn required(&self) -> Result<&str> {
        self.value
            .as_deref()
            .filter(|v| !v.is_empty())
            .with_context(|| format!("missing value for {}", self.name))
    }
}

struct Line {
    section: String,
    words: Vec<String>,
    origin: String,
}

struct Rc {
    workspace: PathBuf,
    lines: Vec<Line>,
    sections: Vec<String>,
    imports: Vec<PathBuf>,
    files: usize,
}

impl Rc {
    fn load(&mut self, path: &Path, optional: bool) -> Result<()> {
        let path = match path.canonicalize() {
            Err(e) if optional && e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            result => result.with_context(|| format!("opening {}", path.display()))?,
        };
        ensure!(
            !self.imports.contains(&path),
            "rc import cycle through {}",
            path.display()
        );
        self.files += 1;
        ensure!(
            self.imports.len() < 64 && self.files <= 1024,
            "too many rc imports"
        );
        self.imports.push(path.clone());
        let source =
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        let source = source.replace("\\\r\n", "").replace("\\\n", "");
        for (i, line) in source.lines().enumerate() {
            let origin = format!("{}:{}", path.display(), i + 1);
            let mut words = shlex::split(line)
                .with_context(|| format!("{origin}: invalid quoting"))?
                .into_iter();
            let Some(section) = words.next() else {
                continue;
            };
            let words: Vec<_> = words
                .map(|w| w.replace("%workspace%", &self.workspace.to_string_lossy()))
                .collect();
            if matches!(section.as_str(), "import" | "try-import") {
                let [file] = words.as_slice() else {
                    bail!("{origin}: expected one import path")
                };
                self.load(&path.parent().unwrap().join(file), section == "try-import")
                    .with_context(|| origin.clone())?;
            } else {
                self.lines.push(Line {
                    section,
                    words,
                    origin,
                });
            }
        }
        self.imports.pop();
        Ok(())
    }
}

#[derive(Default)]
struct Expansion {
    args: Vec<OptionWord>,
    stack: Vec<String>,
    platform: bool,
    expansions: usize,
}

impl Expansion {
    fn section(&mut self, rc: &Rc, config: Option<&str>) -> Result<bool> {
        let mut found = false;
        for base in &rc.sections {
            let section = config.map_or_else(|| base.clone(), |name| format!("{base}:{name}"));
            for line in rc.lines.iter().filter(|l| l.section == section) {
                found = true;
                let mut words = line.words.iter().cloned().peekable();
                while let Some(token) = words.next() {
                    ensure!(
                        token.starts_with('-') && token != "--",
                        "{}: expected rc option, got {token}",
                        line.origin
                    );
                    let opt = OptionWord::parse(token, &mut words)?;
                    ensure!(
                        !matches!(
                            opt.name.as_str(),
                            "--src"
                                | "--cache"
                                | "--tools"
                                | "--plan"
                                | "--adapters"
                                | "--bazelrc"
                                | "--workspace_rc"
                                | "--noworkspace_rc"
                                | "--ignore_all_rc_files"
                                | "--stop-worker"
                        ),
                        "{}: {} must be passed on the command line",
                        line.origin,
                        opt.name
                    );
                    self.option(rc, &opt).with_context(|| line.origin.clone())?;
                }
            }
        }
        Ok(found)
    }

    fn option(&mut self, rc: &Rc, option: &OptionWord) -> Result<()> {
        ensure!(self.args.len() < 100_000, "too many rc options");
        match option.name.as_str() {
            "--config" => {
                let name = option.required()?;
                ensure!(
                    !self.stack.iter().any(|s| s == name),
                    "rc config cycle through {name}"
                );
                self.expansions += 1;
                ensure!(
                    self.stack.len() < 64 && self.expansions <= 4096,
                    "too many rc configurations"
                );
                self.stack.push(name.to_owned());
                ensure!(self.section(rc, Some(name))?, "undefined rc config {name}");
                self.stack.pop();
            }
            "--enable_platform_specific_config" => self.platform = option.boolean()?,
            "--noenable_platform_specific_config" => self.platform = !option.boolean()?,
            _ => self.args.push(option.clone()),
        }
        Ok(())
    }
}

pub fn arguments() -> Result<(Vec<OptionWord>, Vec<String>)> {
    let mut raw = env::args().skip(1);
    let mut args = raw.by_ref().take_while(|v| v != "--").peekable();
    let mut cli = vec![];
    let mut command = "build".to_owned();
    let mut workspace = env::current_dir()?;
    let mut core = false;
    let mut workspace_rc = None;
    let mut skip = false;
    let mut files = vec![];
    let mut explicit = true;
    while let Some(token) = args.next() {
        let opt = OptionWord::parse(token, &mut args)?;
        match opt.name.as_str() {
            "--ignore_all_rc_files" => skip = opt.boolean()?,
            "--workspace_rc" => workspace_rc = Some(opt.boolean()?),
            "--noworkspace_rc" => workspace_rc = Some(!opt.boolean()?),
            "--bazelrc" => {
                let path = opt.required()?;
                if path == "/dev/null" {
                    explicit = false;
                } else if explicit {
                    files.push(PathBuf::from(path));
                }
            }
            _ => {
                match opt.name.as_str() {
                    "--src" => workspace = opt.required()?.into(),
                    "--adapters" => core = opt.required()? == "none",
                    "test" | "build" | "run" | "query" | "cquery" | "aquery" | "inspect"
                    | "mod" | "toolchains" => command = opt.name.clone(),
                    "-h" | "--help" => skip = true,
                    _ => {}
                }
                cli.push(opt);
            }
        }
    }
    let mut sections = vec!["common".into()];
    if matches!(command.as_str(), "test" | "run" | "cquery" | "aquery") {
        sections.push("build".into());
    }
    sections.push(command);
    let mut rc = Rc {
        workspace,
        sections,
        lines: vec![],
        imports: vec![],
        files: 0,
    };
    if !skip && (workspace_rc.unwrap_or(core) || !files.is_empty()) {
        rc.workspace = rc
            .workspace
            .canonicalize()
            .context("resolving rc workspace")?;
        if workspace_rc.unwrap_or(core) {
            rc.load(&rc.workspace.join(".bazelrc"), true)?;
        }
        for path in files {
            rc.load(&path, false)?;
        }
    }
    let mut expanded = Expansion::default();
    expanded.section(&rc, None)?;
    for item in &cli {
        expanded.option(&rc, item)?;
    }
    if expanded.platform {
        expanded.section(&rc, Some(if platform::MACOS { "macos" } else { "linux" }))?;
    }
    Ok((expanded.args, raw.collect()))
}
