// Final-link policy is resolved before the snapshot lookup, then added only
// to go_binary actions. Package compiles are independent of this decision.
use super::*;
use std::os::unix::fs::PermissionsExt;

const LLVM: &str = "llvm/lib/libLLVM.so.23.1-rust-1.100.1-stable";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Linker {
    #[default]
    Auto,
    System,
    Lld,
}

impl Linker {
    pub fn parse(arg: &str) -> Result<Self> {
        match arg {
            "auto" => Ok(Self::Auto),
            "system" => Ok(Self::System),
            "lld" => Ok(Self::Lld),
            _ => bail!("expected --go-linker auto, system or lld"),
        }
    }

    pub fn resolve(self, root: &Path) -> Result<Self> {
        let driver = root.join("llvm/bin/ld.lld");
        let available = || -> Result<()> {
            let m = driver.metadata()?;
            ensure!(
                m.is_file() && m.permissions().mode() & 0o111 != 0,
                "not executable"
            );
            ensure!(root.join(LLVM).is_file(), "missing {LLVM}");
            Ok(())
        };
        match self {
            Self::System => Ok(Self::System),
            Self::Auto if !driver.try_exists()? => Ok(Self::System),
            _ => {
                available().with_context(|| {
                    format!(
                        "incomplete LLD kit at {} (use --go-linker system for GCC's default)",
                        driver.display()
                    )
                })?;
                Ok(Self::Lld)
            }
        }
    }
}

pub fn threads(cfg: &Config) -> usize {
    cfg.jobs.min(4)
}

pub fn configure(cfg: &Config, graph: &mut J) {
    for a in graph["actions"].as_object_mut().unwrap().values_mut() {
        if a["kind"] != "go_binary" {
            continue;
        }
        let lld = cfg.go_linker == Linker::Lld;
        a["fast_link"] = cfg.fast_link.into();
        a["link_threads"] = threads(cfg).into();
        if lld {
            a["lld"] = json!(
                cfg.llvm
                    .clone()
                    .unwrap_or_else(|| cfg.root.join("llvm"))
                    .join("bin/ld.lld")
            );
        }
        let linker = a["lld"].clone();
        a["hermetic_llvm"] = cfg.llvm.is_some().into();
        let tools = a["tools"].as_array_mut().unwrap();

        if lld {
            tools.push(linker);
            if cfg.llvm.is_none() {
                tools.push(json!(cfg.root.join(LLVM)));
            }
        } else {
            tools.push(json!("/usr/bin/ld"));
        }
    }
}

pub fn options(a: &J, cmd: &mut Command, lib: &Path) -> Result<()> {
    let n = a["link_threads"]
        .as_u64()
        .context("missing Go link concurrency")?;
    ensure!((1..=4).contains(&n), "invalid Go link concurrency");
    // Only the final binary runs here. Leave the memory limit in place and
    // allow more space between collections while loading the symbol tables.
    cmd.env("GOMAXPROCS", n.to_string()).env("GOGC", "250");
    let mut flags = format!("-L{} -Wl,-rpath,$ORIGIN/lib -pthread -ldl", lib.display());
    if a["hermetic_llvm"] == true {
        if a["lld"].is_string() {
            flags += &format!(" -Wl,--threads={n}");
            eprintln!("Go link: lld, threads={n}");
        } else {
            flags += " --ld-path=/usr/bin/ld";
            eprintln!("Go link: system, threads={n}");
        }
    } else if let Some(path) = a["lld"].as_str() {
        // Restrict GCC's -B search to the tracked linker. Never prepend a
        // directory of unrelated programs or headers to the toolchain path.
        let bin = env::current_dir()?.join("link-tools");
        fs::create_dir(&bin)?;
        std::os::unix::fs::symlink(path, bin.join("ld.lld"))?;
        flags += &format!(" -B{} -fuse-ld=lld -Wl,--threads={n}", bin.display());
        eprintln!("Go link: lld, threads={n}");
    } else {
        eprintln!("Go link: system, threads={n}");
    }
    cmd.args([
        "--",
        "-linkmode",
        "external",
        "-extld",
        s(&a["executables"]["cc"]),
        "-extldflags",
    ])
    .arg(flags)
    .args(strings(&a["attrs"]["gc_linkopts"]));
    if a["fast_link"] == true {
        cmd.arg("-w");
    }
    Ok(())
}
