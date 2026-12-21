//! Shared REAPI v2 CAS transport and cache-only ActionCache client.
use super::*;
use std::time::Duration;
use tonic::{
    Code,
    client::Grpc,
    codegen::http::uri::PathAndQuery,
    transport::{Channel, ClientTlsConfig, Endpoint},
};
use tonic_prost::ProstCodec;
use wire::*;

const AC: &str = "build.bazel.remote.execution.v2.ActionCache";
const CAS: &str = "build.bazel.remote.execution.v2.ContentAddressableStorage";
const STREAM: &str = "google.bytestream.ByteStream";
const BATCH_LIMIT: usize = 3 << 20;
const CHUNK: usize = 256 << 10;

pub(super) fn check(status: Option<Status>) -> Result<()> {
    if let Some(s) = status {
        ensure!(s.code == 0, "REAPI status {}: {}", s.code, s.message);
    }
    Ok(())
}

#[derive(Clone)]
pub(super) struct Client {
    url: String,
    instance: String,
    pub(super) channel: Grpc<Channel>,
}

impl Client {
    pub(super) fn new(url: &str, instance: &str) -> Result<Self> {
        let url = url
            .replacen("grpc://", "http://", 1)
            .replacen("grpcs://", "https://", 1);
        let mut endpoint = Endpoint::from_shared(url.clone())?;
        let uri = endpoint.uri();
        ensure!(
            uri.host().is_some()
                && !uri.authority().unwrap().as_str().contains('@')
                && uri.path() == "/"
                && uri.query().is_none(),
            "expected gRPC host and port, use --remote_instance_name for the instance"
        );
        ensure!(
            instance.is_empty()
                || instance
                    .split('/')
                    .all(|segment| !matches!(segment, "" | "." | "..")),
            "invalid remote instance name"
        );
        if url.starts_with("https://") {
            let mut tls = ClientTlsConfig::new().with_webpki_roots();
            if let Some(path) = env::var_os("SSL_CERT_FILE") {
                tls = tls.ca_certificate(tonic::transport::Certificate::from_pem(fs::read(path)?));
            }
            endpoint = endpoint.tls_config(tls)?;
        }
        Ok(Self {
            url,
            instance: instance.into(),
            channel: Grpc::new(endpoint.connect_lazy()),
        })
    }

    fn resource(&self, id: &Digest, upload: &str) -> String {
        let prefix = if self.instance.is_empty() {
            String::new()
        } else {
            format!("{}/", self.instance)
        };
        format!("{prefix}{upload}blobs/{}/{}", id.hash, id.size)
    }

    async fn stream_write(&mut self, id: &Digest, data: Vec<u8>) -> Result<()> {
        let resource = self.resource(id, &format!("uploads/{}/", uuid()?));
        let size = data.len();
        let chunks = (0..size).step_by(CHUNK).map(move |start| {
            let end = (start + CHUNK).min(size);
            WriteRequest {
                resource: resource.clone(),
                offset: start as i64,
                finish: end == size,
                data: data[start..end].to_vec(),
            }
        });
        self.channel.ready().await?;
        let response = self
            .channel
            .client_streaming(
                credentials::grpc(&self.url, STREAM, tokio_stream::iter(chunks))?,
                PathAndQuery::from_static("/google.bytestream.ByteStream/Write"),
                ProstCodec::<WriteRequest, WriteResponse>::default(),
            )
            .await?
            .into_inner();
        ensure!(
            response.committed_size == id.size,
            "incomplete ByteStream upload"
        );
        Ok(())
    }

    async fn stream_read(&mut self, id: &Digest) -> Result<Vec<u8>> {
        let req = ReadRequest {
            resource: self.resource(id, ""),
        };
        self.channel.ready().await?;
        let mut stream = self
            .channel
            .server_streaming(
                credentials::grpc(&self.url, STREAM, req)?,
                PathAndQuery::from_static("/google.bytestream.ByteStream/Read"),
                ProstCodec::<ReadRequest, ReadResponse>::default(),
            )
            .await?
            .into_inner();
        let mut data = Vec::with_capacity(id.size as usize);
        while let Some(chunk) = stream.message().await? {
            ensure!(
                data.len() + chunk.data.len() <= id.size as usize,
                "oversized ByteStream response"
            );
            data.extend(chunk.data);
        }
        ensure!(
            data.len() == id.size as usize,
            "truncated ByteStream response"
        );
        Ok(data)
    }

    pub(super) async fn upload(&mut self, id: Digest, data: Vec<u8>) -> Result<()> {
        if data.len() > BATCH_LIMIT {
            return self.stream_write(&id, data).await;
        }
        self.batch(vec![Blob {
            digest: id,
            data,
            status: None,
        }])
        .await
    }

    async fn batch(&mut self, blobs: Vec<Blob>) -> Result<()> {
        let mut expected: Vec<_> = blobs.iter().map(|b| b.digest.clone()).collect();
        let req = Upload {
            instance: self.instance.clone(),
            blobs,
        };
        self.channel.ready().await?;
        let response = self
            .channel
            .unary(
                credentials::grpc(&self.url, CAS, req)?,
                PathAndQuery::from_static(
                    "/build.bazel.remote.execution.v2.ContentAddressableStorage/BatchUpdateBlobs",
                ),
                ProstCodec::<Upload, Uploaded>::default(),
            )
            .await?
            .into_inner();
        for reply in response.replies {
            check(reply.status)?;
            let pos = expected
                .iter()
                .position(|d| *d == reply.digest)
                .context("unexpected REAPI upload acknowledgement")?;
            expected.swap_remove(pos);
        }
        ensure!(expected.is_empty(), "missing REAPI upload acknowledgement");
        Ok(())
    }

    pub(super) async fn read(&mut self, id: &Digest) -> Result<Option<Vec<u8>>> {
        if id.size > BATCH_LIMIT as i64 {
            return self.stream_read(id).await.map(Some);
        }
        self.channel.ready().await?;
        let request = Read {
            instance: self.instance.clone(),
            digests: vec![id.clone()],
        };
        let response = self
            .channel
            .unary(
                credentials::grpc(&self.url, CAS, request)?,
                PathAndQuery::from_static(
                    "/build.bazel.remote.execution.v2.ContentAddressableStorage/BatchReadBlobs",
                ),
                ProstCodec::<Read, ReadResult>::default(),
            )
            .await?
            .into_inner();
        let [blob]: [Blob; 1] = response
            .blobs
            .try_into()
            .map_err(|_| anyhow!("expected a single CAS reply"))?;
        ensure!(&blob.digest == id, "unexpected remote result digest");
        if blob
            .status
            .as_ref()
            .is_some_and(|s| s.code == Code::NotFound as i32)
        {
            return Ok(None);
        }
        check(blob.status)?;
        Ok(Some(blob.data))
    }

    async fn get(&mut self, action: Digest) -> Result<Option<ActionResult>> {
        self.channel.ready().await?;
        let req = GetActionResult {
            instance: self.instance.clone(),
            action,
        };
        let reply = self
            .channel
            .unary(
                credentials::grpc(&self.url, AC, req)?,
                PathAndQuery::from_static(
                    "/build.bazel.remote.execution.v2.ActionCache/GetActionResult",
                ),
                ProstCodec::<GetActionResult, ActionResult>::default(),
            )
            .await?;
        Ok(Some(reply.into_inner()))
    }

    async fn update(
        &mut self,
        cmd: Blob,
        action: Blob,
        result: ActionResult,
        data: Vec<u8>,
    ) -> Result<()> {
        // REAPI requires both the Action and its Command in CAS before AC publication.
        let req = UpdateActionResult {
            instance: self.instance.clone(),
            action: action.digest.clone(),
            result,
        };
        let id = req.result.files[0].digest.clone();
        let mut blobs = vec![cmd, action];
        if data.len() > BATCH_LIMIT {
            self.stream_write(&id, data).await?;
        } else {
            blobs.push(Blob {
                digest: id,
                data,
                status: None,
            });
        }
        self.batch(blobs).await?;
        self.channel.ready().await?;
        self.channel
            .unary(
                credentials::grpc(&self.url, AC, req)?,
                PathAndQuery::from_static(
                    "/build.bazel.remote.execution.v2.ActionCache/UpdateActionResult",
                ),
                ProstCodec::<UpdateActionResult, ActionResult>::default(),
            )
            .await?;
        Ok(())
    }
}

// Local actions have Forge-specific input and toolchain fingerprints. Encode
// those in the salt of a cache-only Action, separate from executable REAPI jobs.
fn descriptor(key: &str, action: &J) -> (Blob, Blob) {
    fn blob(msg: impl Message) -> Blob {
        let data = msg.encode_to_vec();
        Blob {
            digest: digest(&data),
            data,
            status: None,
        }
    }
    let cmd = blob(wire::Command {
        arguments: vec!["forge".into(), "build".into(), s(&action["label"]).into()],
        outputs: vec![s(&action["out"]).into()],
    });
    let descriptor = blob(wire::Action {
        command: cmd.digest.clone(),
        input: digest(&[]),
        salt: format!("forge-cache-v1:{key}").into_bytes(),
    });
    (cmd, descriptor)
}

pub struct Cache {
    runtime: tokio::runtime::Runtime,
    client: Client,
}
impl Cache {
    pub fn new(url: &str, instance: &str) -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let client = {
            let _guard = runtime.enter();
            Client::new(url, instance)?
        };
        Ok(Self { runtime, client })
    }
    fn run<T>(&self, future: impl Future<Output = Result<T>>) -> Result<T> {
        self.runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(60), future)
                .await
                .context("gRPC cache timeout")?
        })
    }
    fn lookup<T>(&self, future: impl Future<Output = Result<Option<T>>>) -> Result<Option<T>> {
        match self.run(future) {
            Err(e)
                if e.downcast_ref::<tonic::Status>()
                    .is_some_and(|s| s.code() == Code::NotFound) =>
            {
                Ok(None)
            }
            result => result,
        }
    }
    pub fn get(&self, key: &str, action: &J) -> Result<Option<ActionResult>> {
        self.lookup(self.client.clone().get(descriptor(key, action).1.digest))
    }
    pub fn read(&self, id: &Digest) -> Result<Option<Vec<u8>>> {
        self.lookup(self.client.clone().read(id))
    }
    pub fn put(&self, key: &str, action: &J, result: ActionResult, data: Vec<u8>) -> Result<()> {
        let (cmd, descriptor) = descriptor(key, action);
        self.run(self.client.clone().update(cmd, descriptor, result, data))
    }
}
