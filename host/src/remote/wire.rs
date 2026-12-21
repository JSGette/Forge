//! Wire-compatible subset of build.bazel.remote.execution.v2 and google.longrunning.
use prost::Message;
#[derive(Clone, PartialEq, Message)]
pub struct Digest {
    #[prost(string, tag = "1")]
    pub hash: String,
    #[prost(int64, tag = "2")]
    pub size: i64,
}
#[derive(Clone, PartialEq, Message)]
pub struct File {
    #[prost(string, tag = "1")]
    pub path: String,
    #[prost(message, required, tag = "2")]
    pub digest: Digest,
    #[prost(bool, tag = "4")]
    pub executable: bool,
}
#[derive(Clone, PartialEq, Message)]
pub struct Directory {
    #[prost(message, repeated, tag = "1")]
    pub files: Vec<File>,
    #[prost(message, repeated, tag = "2")]
    pub directories: Vec<File>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Command {
    #[prost(string, repeated, tag = "1")]
    pub arguments: Vec<String>,
    #[prost(string, repeated, tag = "7")]
    pub outputs: Vec<String>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Action {
    #[prost(message, required, tag = "1")]
    pub command: Digest,
    #[prost(message, required, tag = "2")]
    pub input: Digest,
    #[prost(bytes, tag = "9")]
    pub salt: Vec<u8>,
}
#[derive(Clone, PartialEq, Message)]
pub struct ActionResult {
    #[prost(message, repeated, tag = "2")]
    pub files: Vec<File>,
    #[prost(int32, tag = "4")]
    pub code: i32,
    #[prost(bytes, tag = "5")]
    pub stdout: Vec<u8>,
    #[prost(bytes, tag = "7")]
    pub stderr: Vec<u8>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Status {
    #[prost(int32, tag = "1")]
    pub code: i32,
    #[prost(string, tag = "2")]
    pub message: String,
}
#[derive(Clone, PartialEq, Message)]
pub struct Blob {
    #[prost(message, required, tag = "1")]
    pub digest: Digest,
    #[prost(bytes, tag = "2")]
    pub data: Vec<u8>,
    #[prost(message, optional, tag = "3")]
    pub status: Option<Status>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Upload {
    #[prost(string, tag = "1")]
    pub instance: String,
    #[prost(message, repeated, tag = "2")]
    pub blobs: Vec<Blob>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Ack {
    #[prost(message, required, tag = "1")]
    pub digest: Digest,
    #[prost(message, optional, tag = "2")]
    pub status: Option<Status>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Uploaded {
    #[prost(message, repeated, tag = "1")]
    pub replies: Vec<Ack>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Read {
    #[prost(string, tag = "1")]
    pub instance: String,
    #[prost(message, repeated, tag = "2")]
    pub digests: Vec<Digest>,
}
#[derive(Clone, PartialEq, Message)]
pub struct ReadResult {
    #[prost(message, repeated, tag = "1")]
    pub blobs: Vec<Blob>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Execute {
    #[prost(string, tag = "1")]
    pub instance: String,
    #[prost(message, required, tag = "6")]
    pub action: Digest,
}
#[derive(Clone, PartialEq, Message)]
pub struct Any {
    #[prost(string, tag = "1")]
    pub url: String,
    #[prost(bytes, tag = "2")]
    pub data: Vec<u8>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Operation {
    #[prost(bool, tag = "3")]
    pub done: bool,
    #[prost(message, optional, tag = "4")]
    pub error: Option<Status>,
    #[prost(message, optional, tag = "5")]
    pub response: Option<Any>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Response {
    #[prost(message, optional, tag = "1")]
    pub result: Option<ActionResult>,
    #[prost(message, optional, tag = "3")]
    pub status: Option<Status>,
}

#[derive(Clone, PartialEq, Message)]
pub struct GetActionResult {
    #[prost(string, tag = "1")]
    pub instance: String,
    #[prost(message, required, tag = "2")]
    pub action: Digest,
}
#[derive(Clone, PartialEq, Message)]
pub struct UpdateActionResult {
    #[prost(string, tag = "1")]
    pub instance: String,
    #[prost(message, required, tag = "2")]
    pub action: Digest,
    #[prost(message, required, tag = "3")]
    pub result: ActionResult,
}

// google.bytestream.ByteStream
#[derive(Clone, PartialEq, Message)]
pub struct ReadRequest {
    #[prost(string, tag = "1")]
    pub resource: String,
}
#[derive(Clone, PartialEq, Message)]
pub struct ReadResponse {
    #[prost(bytes, tag = "10")]
    pub data: Vec<u8>,
}
#[derive(Clone, PartialEq, Message)]
pub struct WriteRequest {
    #[prost(string, tag = "1")]
    pub resource: String,
    #[prost(int64, tag = "2")]
    pub offset: i64,
    #[prost(bool, tag = "3")]
    pub finish: bool,
    #[prost(bytes, tag = "10")]
    pub data: Vec<u8>,
}
#[derive(Clone, PartialEq, Message)]
pub struct WriteResponse {
    #[prost(int64, tag = "1")]
    pub committed_size: i64,
}
