//! REAPI v2 for shell genrules. The worker image must supply /bin/bash and coreutils.
use super::grpc::check;
use super::*;
use std::collections::BTreeMap;
use tonic::codegen::http::uri::PathAndQuery;
use tonic_prost::ProstCodec;
use wire::*;

type Blobs = BTreeMap<String, Vec<u8>>;
fn add(blobs: &mut Blobs, data: Vec<u8>) -> Digest {
    let id = digest(&data);
    blobs.insert(id.hash.clone(), data);
    id
}
#[derive(Default)]
struct Tree {
    dirs: BTreeMap<String, Tree>,
    files: BTreeMap<String, File>,
}
impl Tree {
    fn insert(&mut self, blobs: &mut Blobs, name: &str, path: &Path) -> Result<()> {
        let mut dir = self;
        let mut parts = name.split('/').peekable();
        while let Some(part) = parts.next() {
            ensure!(
                !matches!(part, "" | "." | ".."),
                "invalid REAPI path {name}"
            );
            if parts.peek().is_some() {
                dir = dir.dirs.entry(part.into()).or_default();
            } else {
                let meta = path.metadata()?;
                ensure!(
                    meta.is_file() && meta.len() <= 3 * 1024 * 1024,
                    "remote inputs must be regular files up to 3 MiB"
                );
                let file = File {
                    path: part.into(),
                    digest: add(blobs, fs::read(path)?),
                    executable: meta.permissions().mode() & 0o111 != 0,
                };
                ensure!(
                    dir.files.insert(part.into(), file).is_none(),
                    "duplicate remote path"
                );
            }
        }
        Ok(())
    }
    fn encode(self, blobs: &mut Blobs) -> Digest {
        let directories = self
            .dirs
            .into_iter()
            .map(|(path, node)| File {
                path,
                digest: node.encode(blobs),
                executable: false,
            })
            .collect();
        add(
            blobs,
            Directory {
                files: self.files.into_values().collect(),
                directories,
            }
            .encode_to_vec(),
        )
    }
}
pub fn execute() -> Result<()> {
    credentials::worker()?;
    let a: J = serde_json::from_slice(&fs::read("action.json")?)?;
    let mut blobs = Blobs::new();
    let mut tree = Tree::default();
    let src = PathBuf::from(env::var("SRC")?);
    ensure!(
        a["kind"] == "genrule" && list(&a["tools"]).is_empty() && a["commands"].is_null(),
        "REAPI currently supports native genrules only"
    );
    for name in strings(&a["sources"]) {
        let path = if let Some((repo, file)) = bzlmod::external_input(&name)
            && a["repository_roots"][repo].is_string()
        {
            PathBuf::from(
                a["repository_roots"][repo]
                    .as_str()
                    .context("missing repository")?,
            )
            .join(file)
        } else {
            src.join(&name)
        };
        tree.insert(&mut blobs, &name, &path)?;
    }
    for (id, file) in a["deps"].as_object().context("missing dependencies")? {
        let path = PathBuf::from(env::var(format!("DEP_{id}"))?).join(basename(s(file)));
        tree.insert(&mut blobs, s(file), &path)?;
    }
    let out = s(&a["out"]);
    let command = wire::Command {
        arguments: vec![
            "/bin/bash".into(),
            "-euo".into(),
            "pipefail".into(),
            "-c".into(),
            execute::genrule_script(&a)?,
        ],
        outputs: vec![out.into()],
    };
    let action = wire::Action {
        command: add(&mut blobs, command.encode_to_vec()),
        input: tree.encode(&mut blobs),
        salt: env::var("FORGE_REMOTE_KEY")?.into_bytes(),
    };
    let key = add(&mut blobs, action.encode_to_vec());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(300), send(blobs, key, &a))
            .await
            .context("REAPI timeout")?
    })
}
async fn send(blobs: Blobs, action: Digest, a: &J) -> Result<()> {
    let url = env::var("FORGE_EXECUTOR")?;
    let instance = env::var("FORGE_INSTANCE")?;
    let mut client = grpc::Client::new(&url, &instance)?;
    for (hash, data) in blobs {
        let id = Digest {
            hash,
            size: data.len() as i64,
        };
        client.upload(id, data).await?;
    }
    client.channel.ready().await?;
    let path = PathAndQuery::from_static("/build.bazel.remote.execution.v2.Execution/Execute");
    let mut stream = client
        .channel
        .server_streaming(
            credentials::grpc(
                &url,
                "build.bazel.remote.execution.v2.Execution",
                Execute {
                    instance: instance.clone(),
                    action,
                },
            )?,
            path,
            ProstCodec::<Execute, Operation>::default(),
        )
        .await?
        .into_inner();
    let response = loop {
        let op = stream
            .message()
            .await?
            .context("REAPI stream ended early")?;
        if !op.done {
            continue;
        }
        check(op.error)?;
        let result = op.response.context("missing REAPI response")?;
        ensure!(
            result
                .url
                .ends_with("/build.bazel.remote.execution.v2.ExecuteResponse"),
            "unexpected REAPI message"
        );
        break Response::decode(&*result.data)?;
    };
    check(response.status)?;
    let result = response.result.context("missing remote result")?;
    std::io::stderr().write_all(&result.stderr)?;
    std::io::stdout().write_all(&result.stdout)?;
    let mut file = output(&result, s(&a["out"]))?.clone();
    file.executable |= execute::executable(a);
    let data = client
        .read(&file.digest)
        .await?
        .context("missing remote output blob")?;
    save(Path::new(&env::var("OUT")?), &file, &data)
}
