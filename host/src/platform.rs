//! Native platform of the running Forge, independent of the bootstrap machine.
use super::*;

pub const MACOS: bool = cfg!(target_os = "macos");
pub const ARM: bool = cfg!(target_arch = "aarch64");
pub const AGENT: bool = !MACOS && !ARM;

#[cfg(not(all(
    any(target_os = "linux", target_os = "macos"),
    any(target_arch = "aarch64", target_arch = "x86_64")
)))]
compile_error!("Forge supports Linux and macOS on x86_64 and aarch64");

pub const TRIPLE: &str = match (MACOS, ARM) {
    (true, true) => "aarch64-apple-darwin",
    (true, false) => "x86_64-apple-darwin",
    (false, true) => "aarch64-unknown-linux-gnu",
    (false, false) => "x86_64-unknown-linux-gnu",
};
pub const CPU: &str = if ARM {
    "@platforms//cpu:aarch64"
} else {
    "@platforms//cpu:x86_64"
};
pub const OS: &str = if MACOS {
    "@platforms//os:osx"
} else {
    "@platforms//os:linux"
};
pub const DYLIB: &str = std::env::consts::DLL_EXTENSION;

pub fn conditions() -> Vec<String> {
    let mut keys = vec![
        CPU.to_owned(),
        OS.to_owned(),
        format!("@rules_rs//rs/platforms/config:{TRIPLE}"),
        format!("@rules_rust//rust/platform:{TRIPLE}"),
    ];
    if ARM {
        keys.push("@platforms//cpu:arm64".into());
    }
    if MACOS {
        keys.push("@platforms//os:macos".into());
    }
    let os = if MACOS { "darwin" } else { "linux" };
    let cpu = if ARM { "arm64" } else { "amd64" };
    keys.extend([
        format!("//:{os}_{}", env::consts::ARCH),
        format!("//src/conditions:{os}"),
        format!("//src/conditions:{os}_{}", env::consts::ARCH),
    ]);
    for rules in ["@rules_go", "@io_bazel_rules_go"] {
        for condition in [os, cpu, &format!("{os}_{cpu}")] {
            keys.push(format!("{rules}//go/platform:{condition}"));
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_setting_overrides_host_condition_in_either_order() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let os = if MACOS { "darwin" } else { "linux" };
        let name = format!("{os}_{}", env::consts::ARCH);
        let setting =
            format!(r#"config_setting(name="{name}", define_values={{"suite":"smoke"}})"#);
        let choice = format!(
            r#"filegroup(name="probe", srcs=select({{"//:{name}":["smoke"], "//conditions:default":["full"]}}))"#
        );
        let early = format!("{setting}\n{choice}");
        let late = format!("{choice}\n{setting}");
        for (build, smoke, expected) in [
            (&choice, false, "smoke"),
            (&early, false, "full"),
            (&late, false, "full"),
            (&late, true, "smoke"),
        ] {
            fs::write(temp.path().join("BUILD"), build)?;
            let mut loader = loader::Loader::new(temp.path())?;
            if smoke {
                loader
                    .resolution
                    .settings
                    .defines
                    .insert("suite".into(), "smoke".into());
            }
            loader.package("//:probe")?;
            assert_eq!(loader.rules["//:probe"].attrs["srcs"], json!([expected]));
        }
        Ok(())
    }

    #[test]
    fn native_selects() -> Result<()> {
        let temp = tempfile::tempdir()?;
        fs::write(
            temp.path().join("BUILD.bazel"),
            r#"
load("@platforms//host:constraints.bzl", "HOST_CONSTRAINTS")
filegroup(
    name = "probe",
    srcs = select({
        "@platforms//cpu:x86_64": ["x86_64"],
        "@platforms//cpu:aarch64": ["aarch64"],
    }) + select({
        "@platforms//os:linux": ["linux"],
        "@platforms//os:osx": ["macos"],
    }),
    data = HOST_CONSTRAINTS,
)
"#,
        )?;
        for name in [env::consts::ARCH, env::consts::OS] {
            fs::write(temp.path().join(name), "")?;
        }
        let mut loader = loader::Loader::new(temp.path())?;
        let root = loader.visit("//:probe")?;
        assert_eq!(
            loader.nodes[&root].attrs["srcs"],
            json!([env::consts::ARCH, env::consts::OS])
        );
        assert_eq!(loader.nodes[&root].attrs["data"], json!([OS, CPU]));
        assert!(TRIPLE.starts_with(env::consts::ARCH));
        Ok(())
    }
}
