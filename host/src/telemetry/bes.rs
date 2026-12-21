//! Wire-compatible subset of build_event_stream.proto and google.devtools.build.v1.
use super::*;
use prost::Message;
use serde::Serialize;

#[derive(Clone, PartialEq, Message, Serialize)]
struct Metadata {
    #[prost(btree_map = "string,string", tag = "1")]
    metadata: std::collections::BTreeMap<String, String>,
}
#[derive(Clone, PartialEq, Message, Serialize)]
#[serde(rename_all = "camelCase")]
struct Empty {}
#[derive(Clone, PartialEq, Message, Serialize)]
#[serde(rename_all = "camelCase")]
struct ActionId {
    #[prost(string, tag = "1")]
    primary_output: String,
    #[prost(string, tag = "2")]
    label: String,
}
#[derive(Clone, PartialEq, Message, Serialize)]
#[serde(rename_all = "camelCase")]
struct Id {
    #[prost(message, optional, tag = "3")]
    #[serde(skip_serializing_if = "Option::is_none")]
    started: Option<Empty>,
    #[prost(message, optional, tag = "24")]
    #[serde(skip_serializing_if = "Option::is_none")]
    build_metadata: Option<Empty>,
    #[prost(message, optional, tag = "6")]
    #[serde(skip_serializing_if = "Option::is_none")]
    action_completed: Option<ActionId>,
    #[prost(message, optional, tag = "9")]
    #[serde(skip_serializing_if = "Option::is_none")]
    build_finished: Option<Empty>,
}
#[derive(Clone, PartialEq, Message, Serialize)]
#[serde(rename_all = "camelCase")]
struct Start {
    #[prost(string, tag = "1")]
    uuid: String,
    #[prost(int64, tag = "2")]
    #[serde(serialize_with = "as_string")]
    start_time_millis: i64,
    #[prost(string, tag = "3")]
    build_tool_version: String,
    #[prost(string, tag = "5")]
    command: String,
}
#[derive(Clone, PartialEq, Message, Serialize)]
#[serde(rename_all = "camelCase")]
struct Action {
    #[prost(bool, tag = "1")]
    success: bool,
    #[prost(int32, tag = "2")]
    exit_code: i32,
    #[prost(string, tag = "8")]
    r#type: String,
}
#[derive(Clone, PartialEq, Message, Serialize)]
#[serde(rename_all = "camelCase")]
struct Exit {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(int32, tag = "2")]
    code: i32,
}
#[derive(Clone, PartialEq, Message, Serialize)]
#[serde(rename_all = "camelCase")]
struct Finish {
    #[prost(bool, tag = "1")]
    overall_success: bool,
    #[prost(int64, tag = "2")]
    #[serde(serialize_with = "as_string")]
    finish_time_millis: i64,
    #[prost(message, optional, tag = "3")]
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<Exit>,
}
#[derive(Clone, PartialEq, Message, Serialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    #[prost(message, optional, tag = "1")]
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<Id>,
    #[prost(message, repeated, tag = "2")]
    children: Vec<Id>,
    #[prost(bool, tag = "20")]
    last_message: bool,
    #[prost(message, optional, tag = "5")]
    #[serde(skip_serializing_if = "Option::is_none")]
    started: Option<Start>,
    #[prost(message, optional, tag = "26")]
    #[serde(skip_serializing_if = "Option::is_none")]
    build_metadata: Option<Metadata>,
    #[prost(message, optional, tag = "7")]
    #[serde(skip_serializing_if = "Option::is_none")]
    action: Option<Action>,
    #[prost(message, optional, tag = "14")]
    #[serde(skip_serializing_if = "Option::is_none")]
    finished: Option<Finish>,
}
#[derive(Clone, PartialEq, Message, Serialize)]
#[serde(rename_all = "camelCase")]
struct Time {
    #[prost(int64, tag = "1")]
    #[serde(serialize_with = "as_string")]
    seconds: i64,
    #[prost(int32, tag = "2")]
    nanos: i32,
}
#[derive(Clone, PartialEq, Message, Serialize)]
#[serde(rename_all = "camelCase")]
struct Any {
    #[prost(string, tag = "1")]
    type_url: String,
    #[prost(bytes, tag = "2")]
    value: Vec<u8>,
}
#[derive(Clone, PartialEq, Message, Serialize)]
#[serde(rename_all = "camelCase")]
struct End {
    #[prost(int32, tag = "1")]
    finish_type: i32,
}
#[derive(Clone, PartialEq, Message, Serialize)]
#[serde(rename_all = "camelCase")]
struct Payload {
    #[prost(message, optional, tag = "1")]
    #[serde(skip_serializing_if = "Option::is_none")]
    event_time: Option<Time>,
    #[prost(message, optional, tag = "60")]
    #[serde(skip_serializing_if = "Option::is_none")]
    bazel_event: Option<Any>,
    #[prost(message, optional, tag = "59")]
    #[serde(skip_serializing_if = "Option::is_none")]
    component_stream_finished: Option<End>,
}
#[derive(Clone, PartialEq, Message, Serialize)]
#[serde(rename_all = "camelCase")]
struct StreamId {
    #[prost(string, tag = "1")]
    build_id: String,
    #[prost(int32, tag = "3")]
    component: i32,
    #[prost(string, tag = "6")]
    invocation_id: String,
}
#[derive(Clone, PartialEq, Message, Serialize)]
#[serde(rename_all = "camelCase")]
struct Ordered {
    #[prost(message, optional, tag = "1")]
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_id: Option<StreamId>,
    #[prost(int64, tag = "2")]
    #[serde(serialize_with = "as_string")]
    sequence_number: i64,
    #[prost(message, optional, tag = "3")]
    #[serde(skip_serializing_if = "Option::is_none")]
    event: Option<Payload>,
}
#[derive(Clone, PartialEq, Message, Serialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    #[prost(message, optional, tag = "4")]
    #[serde(skip_serializing_if = "Option::is_none")]
    ordered_build_event: Option<Ordered>,
    #[prost(string, tag = "6")]
    project_id: String,
}
#[derive(Clone, PartialEq, Message, Serialize)]
#[serde(rename_all = "camelCase")]
struct Ack {
    #[prost(message, optional, tag = "1")]
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_id: Option<StreamId>,
    #[prost(int64, tag = "2")]
    #[serde(serialize_with = "as_string")]
    sequence_number: i64,
}

fn as_string<S: serde::Serializer>(x: &i64, s: S) -> std::result::Result<S::Ok, S::Error> {
    s.serialize_str(&x.to_string())
}
fn events(session: &Session) -> Vec<(u64, Event)> {
    let root = &session.spans[0];
    let mut metadata = std::collections::BTreeMap::from([
        ("OTEL_TRACE_ID".into(), session.trace.clone()),
        ("OTEL_SPAN_ID".into(), root.id.clone()),
    ]);
    for (key, v) in root.attrs.as_object().unwrap() {
        metadata.insert(
            key.clone(),
            v.as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| v.to_string()),
        );
    }
    let mut events = vec![
        (
            root.start,
            Event {
                id: Some(Id {
                    started: Some(Empty {}),
                    ..Default::default()
                }),
                started: Some(Start {
                    uuid: session.invocation.clone(),
                    command: session.command.clone(),
                    build_tool_version: format!("forge {}", env!("CARGO_PKG_VERSION")),
                    start_time_millis: (root.start / 1_000_000) as i64,
                }),
                ..Default::default()
            },
        ),
        (
            root.start,
            Event {
                id: Some(Id {
                    build_metadata: Some(Empty {}),
                    ..Default::default()
                }),
                ..Default::default()
            },
        ),
    ];
    let mut actions: Vec<_> = session
        .spans
        .iter()
        .filter(|sp| sp.name == "forge.action")
        .collect();
    actions.sort_by_key(|sp| sp.end);
    for span in actions {
        let id = s(&span.attrs["forge.action.id"]).to_owned();
        metadata.insert(format!("forge.action.{id}.span_id"), span.id.clone());
        let action_id = ActionId {
            primary_output: id,
            label: s(&span.attrs["forge.action.label"]).to_owned(),
        };
        events.push((
            span.end,
            Event {
                id: Some(Id {
                    action_completed: Some(action_id),
                    ..Default::default()
                }),
                action: Some(Action {
                    success: span.error.is_none(),
                    exit_code: i32::from(span.error.is_some()),
                    r#type: s(&span.attrs["forge.action.kind"]).to_owned(),
                }),
                ..Default::default()
            },
        ));
    }
    events[1].1.build_metadata = Some(Metadata { metadata });
    let ok = root.error.is_none();
    events.push((
        root.end,
        Event {
            id: Some(Id {
                build_finished: Some(Empty {}),
                ..Default::default()
            }),
            last_message: true,
            finished: Some(Finish {
                overall_success: ok,
                finish_time_millis: (root.end / 1_000_000) as i64,
                exit_code: Some(Exit {
                    name: if ok { "SUCCESS" } else { "BUILD_FAILURE" }.into(),
                    code: i32::from(!ok),
                }),
            }),
            ..Default::default()
        },
    ));
    events[0].1.children = events
        .iter()
        .skip(1)
        .filter_map(|(_, e)| e.id.clone())
        .collect();
    events
}
pub(super) fn publish(session: &Session) -> Result<()> {
    let events = events(session);
    if let Some(path) = &session.opt.bep {
        let mut f = std::io::BufWriter::new(fs::File::create(path)?);
        for (_, e) in &events {
            serde_json::to_writer(&mut f, e)?;
            writeln!(f)?
        }
        f.flush()?;
    }
    if let Some(path) = &session.opt.binary {
        let mut f = std::io::BufWriter::new(fs::File::create(path)?);
        for (_, e) in &events {
            f.write_all(&e.encode_length_delimited_to_vec())?
        }
        f.flush()?;
    }
    if let Some(url) = &session.opt.backend {
        let stream = StreamId {
            build_id: session.invocation.clone(),
            invocation_id: session.invocation.clone(),
            component: 3,
        };
        let mut requests = vec![];
        for (i, (when, event)) in events
            .into_iter()
            .map(|(t, e)| (t, Some(e)))
            .chain(std::iter::once((session.spans[0].end, None)))
            .enumerate()
        {
            let payload = Payload {
                event_time: Some(Time {
                    seconds: (when / 1_000_000_000) as i64,
                    nanos: (when % 1_000_000_000) as i32,
                }),
                component_stream_finished: event.is_none().then_some(End { finish_type: 1 }),
                bazel_event: event.map(|e| Any {
                    type_url: "type.googleapis.com/build_event_stream.BuildEvent".into(),
                    value: e.encode_to_vec(),
                }),
            };
            requests.push(Request {
                ordered_build_event: Some(Ordered {
                    stream_id: Some(stream.clone()),
                    sequence_number: i as i64 + 1,
                    event: Some(payload),
                }),
                project_id: session.opt.project.clone(),
            });
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            tokio::time::timeout(
                std::time::Duration::from_secs(60),
                send(url, stream, requests),
            )
            .await
            .context("BES timeout")?
        })?;
    }
    Ok(())
}
async fn send(url: &str, id: StreamId, requests: Vec<Request>) -> Result<()> {
    use tonic::transport::{ClientTlsConfig, Endpoint};
    let address = url
        .replacen("grpcs://", "https://", 1)
        .replacen("grpc://", "http://", 1);
    let mut endpoint = Endpoint::from_shared(address.clone())?;
    if address.starts_with("https://") {
        #[cfg(target_os = "linux")]
        let tls = {
            let certs = rustls_native_certs::load_native_certs();
            let mut store = rustls::RootCertStore::empty();
            store.add_parsable_certificates(certs.certs);
            ClientTlsConfig::new().trust_anchors(store.roots)
        };
        #[cfg(target_os = "macos")]
        let tls = ClientTlsConfig::new().with_webpki_roots();
        endpoint = endpoint.tls_config(tls)?
    }
    let mut client = tonic::client::Grpc::new(endpoint.connect().await?);
    client.ready().await?;
    let count = requests.len() as i64;
    let route = tonic::codegen::http::uri::PathAndQuery::from_static(
        "/google.devtools.build.v1.PublishBuildEvent/PublishBuildToolEventStream",
    );
    let mut replies = client
        .streaming(
            credentials::grpc(
                &address,
                "google.devtools.build.v1.PublishBuildEvent",
                tokio_stream::iter(requests),
            )?,
            route,
            tonic_prost::ProstCodec::<Request, Ack>::default(),
        )
        .await?
        .into_inner();
    for i in 1..=count {
        let reply = replies
            .message()
            .await?
            .context("BES stream closed before acknowledgement")?;
        ensure!(
            reply.stream_id.as_ref() == Some(&id) && reply.sequence_number == i,
            "invalid BES acknowledgement for sequence {i}"
        );
    }
    ensure!(
        replies.message().await?.is_none(),
        "unexpected BES acknowledgement"
    );
    Ok(())
}
