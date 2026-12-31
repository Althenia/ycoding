use super::{Job, Media, ORIGINAL_LIMIT, POSTER_LIMIT, STATUS_LIMIT};
use crate::{
    attachment::matches_digest,
    export::Partial,
    graphics::{
        decode::{self, Format, Limits},
        store::Image,
    },
    wire,
};
use futures_channel::oneshot;
use futures_util::future::{Either, select};
use ring::digest::{Context, SHA256};
use serde_json::{Value, json};
use std::{
    future::Future,
    io::{self, Read, Seek, Write},
    path::PathBuf,
    pin::pin,
    time::Duration,
};
use ycoding_client::{Client, Domain, Scope};

const CHUNK: u64 = 524_288;
const INVALID: &str = "Video artifact changed or invalid";
const WRITE_FAILED: &str = "Could not write the local copy";
const TIMED_OUT: &str = "Video read timed out";
const CANCELLED: &str = "Video read cancelled";

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Asset {
    Status,
    Poster,
    Original,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Intent {
    Status,
    Poster,
    Open,
    Save,
}

impl Intent {
    pub(super) fn asset(self) -> Asset {
        match self {
            Self::Status => Asset::Status,
            Self::Poster => Asset::Poster,
            Self::Open | Self::Save => Asset::Original,
        }
    }
}

impl Asset {
    pub(super) fn id(self, job: &str) -> String {
        let suffix = match self {
            Self::Status => "status",
            Self::Poster => "poster",
            Self::Original => "original",
        };
        format!("video:{job}:{suffix}")
    }

    pub(super) fn mime(self) -> &'static str {
        match self {
            Self::Status => "application/json",
            Self::Poster => "image/jpeg",
            Self::Original => "video/mp4",
        }
    }

    pub(super) fn limit(self) -> u64 {
        match self {
            Self::Status => STATUS_LIMIT,
            Self::Poster => POSTER_LIMIT,
            Self::Original => ORIGINAL_LIMIT,
        }
    }

    fn chunk(self, value: Domain, size: u64, revision: &str, length: u64) -> Result<Vec<u8>> {
        let Domain::Object(mut fields) = value else {
            return Err(INVALID);
        };
        let at = fields
            .iter()
            .position(|(key, _)| key.iter().copied().eq("data".encode_utf16()))
            .ok_or(INVALID)?;
        let (_, Domain::Bytes(bytes)) = fields.swap_remove(at) else {
            return Err(INVALID);
        };
        let meta = wire::decode(Domain::Object(fields)).map_err(|_| INVALID)?;
        if meta["revision"] != revision
            || meta["mime"] != self.mime()
            || meta["size"].as_u64() != Some(size)
            || bytes.len() as u64 != length
        {
            return Err(INVALID);
        }
        Ok(bytes)
    }
}

pub(crate) struct Request {
    serial: u64,
    epoch: String,
    session: String,
    job: Job,
    intent: Intent,
    folder: Option<PathBuf>,
    cancel: oneshot::Receiver<()>,
}

pub(crate) struct Reply {
    pub(super) serial: u64,
    pub(super) id: String,
    pub(super) result: Result<Delivery>,
}

pub(super) enum Delivery {
    Status(Box<Job>),
    Poster(Image),
    Original(Partial),
}

impl Request {
    pub(super) fn new(
        serial: u64,
        epoch: &str,
        session: &str,
        job: Job,
        intent: Intent,
        folder: Option<PathBuf>,
    ) -> (oneshot::Sender<()>, Self) {
        let (sender, cancel) = oneshot::channel();
        (
            sender,
            Self {
                serial,
                epoch: epoch.to_owned(),
                session: session.to_owned(),
                job,
                intent,
                folder,
                cancel,
            },
        )
    }

    pub(crate) async fn perform(self, client: &Client) -> Reply {
        self.run(client.source_epoch(), |op, scope, args| {
            wire::read_domain(client, op, scope, wire::encode(args))
        })
        .await
    }

    pub(crate) async fn run<F: Future<Output = io::Result<Domain>>>(
        self,
        epoch: &str,
        call: impl FnMut(&'static str, Scope, Value) -> F,
    ) -> Reply {
        let Self {
            serial,
            epoch: expected,
            session,
            job,
            intent,
            folder,
            mut cancel,
        } = self;
        let result = if expected != epoch || cancel.try_recv() != Ok(None) {
            Err(CANCELLED)
        } else {
            let read = pin!(compio::time::timeout(
                Duration::from_secs(300),
                read(&session, &job, intent, folder, call)
            ));
            match select(cancel, read).await {
                Either::Left(_) => Err(CANCELLED),
                Either::Right((result, _)) => result.unwrap_or(Err(TIMED_OUT)),
            }
        };
        Reply {
            serial,
            id: job.id,
            result,
        }
    }
}

fn failure(error: io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::TimedOut => TIMED_OUT,
        io::ErrorKind::ConnectionAborted => "Lost connection to the video store",
        io::ErrorKind::PermissionDenied => "Video access denied",
        io::ErrorKind::NotFound => "The Session or video no longer exists",
        io::ErrorKind::InvalidInput => INVALID,
        _ => "Could not read the video artifact",
    }
}

async fn read<F: Future<Output = io::Result<Domain>>>(
    session: &str,
    job: &Job,
    intent: Intent,
    folder: Option<PathBuf>,
    mut call: impl FnMut(&'static str, Scope, Value) -> F,
) -> Result<Delivery> {
    let asset = intent.asset();
    let descriptor = match asset {
        Asset::Original => Some(&job.movie.as_ref().ok_or(INVALID)?.data),
        Asset::Poster => Some(job.poster.as_ref().ok_or(INVALID)?),
        Asset::Status => None,
    };
    let id = asset.id(&job.id);
    let scope = Scope::Session(session.to_owned());
    let request = json!({"params":{"sessionID":session,"artifactID":id}});
    let meta = wire::decode(
        call("session.artifact.resolve", scope.clone(), request)
            .await
            .map_err(failure)?,
    )
    .map_err(|_| INVALID)?;
    let revision = wire::field(&meta, "revision")
        .filter(|r| r.len() <= 256 && !r.trim().is_empty() && !r.chars().any(char::is_control))
        .ok_or(INVALID)?;
    let size = meta["size"]
        .as_u64()
        .filter(|&n| (1..=asset.limit()).contains(&n))
        .ok_or(INVALID)?;
    let kind = match asset {
        Asset::Status => "json",
        Asset::Poster => "image",
        Asset::Original => "video",
    };
    if meta["ownerSessionID"] != session
        || meta["artifactID"] != id
        || meta["resolvedPath"] != id
        || meta["status"] != "ready"
        || meta["mime"] != asset.mime()
        || meta["kind"] != kind
        || descriptor.is_some_and(|expected| expected.bytes != size)
    {
        return Err(INVALID);
    }
    let actions = meta["actions"].as_array().ok_or(INVALID)?;
    if !actions.iter().any(|action| action == "preview")
        || asset != Asset::Status && !actions.iter().any(|action| action == "download")
    {
        return Err("Video access denied");
    }
    let mut copy = if asset == Asset::Original {
        Some(
            compio::runtime::spawn_blocking(move || match intent {
                Intent::Save => Partial::in_folder(&folder.ok_or(WRITE_FAILED)?, "video", "mp4")
                    .map_err(|_| WRITE_FAILED),
                _ => Partial::new("video", "mp4").map_err(|_| WRITE_FAILED),
            })
            .await
            .map_err(|_| WRITE_FAILED)??,
        )
    } else {
        None
    };
    let mut bytes = Vec::new();
    let mut offset = 0;
    while offset < size {
        let length = (size - offset).min(CHUNK);
        let params = json!({"params":{"sessionID":session,"artifactID":id,"path":id,"expectedRevision":revision,"offset":offset,"length":length}});
        let result = call("session.artifact.read", scope.clone(), params)
            .await
            .map_err(failure)?;
        let range = asset.chunk(result, size, revision, length)?;
        if let Some(mut file) = copy.take() {
            if offset == 0 && (range.get(4..8) != Some(b"ftyp") || range.len() < 16) {
                return Err(INVALID);
            }
            copy = Some(
                compio::runtime::spawn_blocking(move || file.open.write_all(&range).map(|()| file))
                    .await
                    .map_err(|_| WRITE_FAILED)?
                    .map_err(|_| WRITE_FAILED)?,
            );
        } else {
            bytes.extend_from_slice(&range);
        }
        offset += length;
    }
    match asset {
        Asset::Status => {
            let value: Value = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
            let status = Job::parse(&value)
                .filter(|status| status.follows(job))
                .ok_or(INVALID)?;
            Ok(Delivery::Status(Box::new(status)))
        }
        Asset::Poster => {
            let media = descriptor.ok_or(INVALID)?;
            if !matches_digest(&crate::graphics::store::digest(&bytes), &media.digest) {
                return Err(INVALID);
            }
            let image = compio::runtime::spawn_blocking(move || {
                let limits = Limits {
                    encoded: POSTER_LIMIT,
                    side: 480,
                    ..Limits::DEFAULT
                };
                if decode::sniff(&bytes) != Some(Format::Jpeg)
                    || decode::decode(&bytes, &limits).is_err()
                {
                    return Err(INVALID);
                }
                Ok(Image::new(bytes.into()))
            })
            .await
            .map_err(|_| INVALID)??;
            Ok(Delivery::Poster(image))
        }
        Asset::Original => {
            let file = copy.ok_or(INVALID)?;
            let media = descriptor.ok_or(INVALID)?.clone();
            compio::runtime::spawn_blocking(move || verify(file, &media))
                .await
                .map_err(|_| WRITE_FAILED)?
        }
    }
}

fn verify(mut file: Partial, media: &Media) -> Result<Delivery> {
    file.open.sync_all().map_err(|_| WRITE_FAILED)?;
    file.open.rewind().map_err(|_| WRITE_FAILED)?;
    let mut digest = Context::new(&SHA256);
    let mut reader = (&mut file.open).take(media.bytes + 1);
    let mut buffer = vec![0; 64 * 1024];
    let mut count = 0;
    loop {
        let filled = reader.read(&mut buffer).map_err(|_| WRITE_FAILED)?;
        if filled == 0 {
            break;
        }
        count += filled as u64;
        digest.update(&buffer[..filled]);
    }
    if count != media.bytes || !matches_digest(digest.finish().as_ref(), &media.digest) {
        return Err(INVALID);
    }
    Ok(Delivery::Original(file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{cell::Cell, fs, future::ready};

    const ID: &str = "vid_fedcba9876543210fedcba9876543210";
    const OWNER: &str = "ses_original";

    fn response(bytes: &[u8], size: usize, rev: &str) -> Domain {
        let Domain::Object(mut props) =
            wire::encode(json!({"size":size,"mime":"video/mp4","revision":rev}))
        else {
            unreachable!()
        };
        props.push((
            "data".encode_utf16().collect(),
            Domain::Bytes(bytes.to_vec()),
        ));
        Domain::Object(props)
    }

    fn resolved(size: usize) -> Value {
        let id = format!("video:{ID}:original");
        json!({"artifactID":id,"resolvedPath":id,"revision":"r4","status":"ready","ownerSessionID":OWNER,"size":size,"mime":"video/mp4",
            "kind":"video","displayName":"Generated video.mp4","modifiedMs":7,"actions":["preview","download"]})
    }

    fn sample(bytes: &[u8]) -> Job {
        let digest = crate::graphics::store::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        Job::parse(&json!({"jobID":ID,"revision":4,"route":"flow","stage":"completed","model":"omni_flash_1_2",
            "operation":"generate","duration":6,"aspectRatio":"16:9","resolution":"720p","original":{
                "artifactID":format!("video:{ID}:original"),"mime":"video/mp4","bytes":bytes.len(),"digest":digest,
                "width":1280,"height":720,"durationMs":6000,"audio":false}})).unwrap()
    }

    #[compio::test]
    async fn generated_video_reads_no_bytes_on_untrusted_resolution_and_pins_each_range() {
        let bytes = b"\x00\x00\x00\x18ftypisom\x00\x00\x00\x00isommp42";
        for (key, value) in [
            ("artifactID", json!("video:other:original")),
            ("ownerSessionID", json!("ses_foreign")),
            ("resolvedPath", json!("/private-url")),
            ("mime", json!("text/html")),
            ("size", json!(bytes.len() + 1)),
            ("revision", json!("")),
            ("revision", json!(null)),
            ("status", json!("expired")),
        ] {
            let mut wrong = resolved(bytes.len());
            wrong[key] = value;
            let (pending, request) =
                Request::new(1, "epoch", OWNER, sample(bytes), Intent::Open, None);
            let calls = Cell::new(0);
            let result = request
                .run("epoch", |op, scope, _| {
                    assert_eq!(scope, Scope::Session(OWNER.into()));
                    assert_eq!(op, "session.artifact.resolve");
                    calls.set(calls.get() + 1);
                    ready(Ok(wire::encode(wrong.clone())))
                })
                .await;
            drop(pending);
            assert!(result.result.is_err(), "{key}");
            assert_eq!(calls.get(), 1);
        }
        let asset = Asset::Original;
        for wrong in [
            response(bytes, bytes.len(), "r5"),
            response(&bytes[1..], bytes.len(), "r4"),
            response(bytes, bytes.len() + 1, "r4"),
            Domain::Bytes(bytes.to_vec()),
        ] {
            assert!(
                asset
                    .chunk(wrong, bytes.len() as u64, "r4", bytes.len() as u64)
                    .is_err()
            );
        }
        assert_eq!(
            asset
                .chunk(
                    response(bytes, bytes.len(), "r4"),
                    bytes.len() as u64,
                    "r4",
                    bytes.len() as u64
                )
                .unwrap(),
            bytes
        );
    }

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir(&self.0).unwrap();
        }
    }

    #[compio::test]
    async fn generated_video_original_streams_past_attachment_limit_then_publishes_unchanged_or_discards()
     {
        let root = Scratch(std::env::temp_dir().join(format!(
            "video-test-{}",
            crate::launch::random_hex().unwrap()
        )));
        fs::create_dir(&root.0).unwrap();
        let mut bytes = vec![0x5a; 20 * 1024 * 1024 + 39];
        bytes[..24].copy_from_slice(b"\x00\x00\x00\x18ftypisom\x00\x00\x00\x00isommp42");
        for failure in ["digest", "range", "revision", "denied", "stale", "success"] {
            let (pending, request) = Request::new(
                2,
                "epoch",
                OWNER,
                sample(&bytes),
                Intent::Save,
                Some(root.0.clone()),
            );
            let mut calls = 0;
            let reply = request.run("epoch", |op, scope, input| {
                assert_eq!(scope, Scope::Session(OWNER.into()));
                let params = &input["params"];
                let id = format!("video:{ID}:original");
                calls += 1;
                if calls == 1 {
                    assert_eq!(op, "session.artifact.resolve");
                    assert_eq!(params, &json!({"sessionID":OWNER,"artifactID":id}));
                    return ready(Ok(wire::encode(resolved(bytes.len()))));
                }
                assert_eq!(op, "session.artifact.read");
                let start = (calls - 2) * 524_288;
                let end = bytes.len().min(start + 524_288);
                assert_eq!(params,&json!({"sessionID":OWNER,"artifactID":id,"path":id,"offset":start,"length":end-start,"expectedRevision":"r4"}));
                if failure == "denied" && calls == 3 {
                    return ready(Err(io::Error::new(io::ErrorKind::PermissionDenied,"private-marker")));
                }
                let mut range = bytes[start..end].to_vec();
                if calls == 3 && failure == "digest" { range[0] ^= 1; }
                if calls == 3 && failure == "range" { range.pop(); }
                let rev = if calls == 3 && failure == "revision" {"r5"} else {"r4"};
                ready(Ok(response(&range,bytes.len(),rev)))
            }).await;
            drop(pending);
            assert_eq!(
                calls,
                if matches!(failure, "denied" | "revision" | "range") {
                    3
                } else {
                    42
                }
            );
            match failure {
                "success" => {
                    let Ok(Delivery::Original(file)) = reply.result else {
                        panic!("expected the verified original")
                    };
                    let path = file.publish().unwrap();
                    assert_eq!(fs::read(&path).unwrap(), bytes);
                    fs::remove_file(path).unwrap();
                }
                "stale" => {
                    assert!(reply.result.is_ok());
                    drop(reply);
                }
                _ => {
                    assert!(reply.result.is_err());
                }
            }
            assert_eq!(fs::read_dir(&root.0).unwrap().count(), 0, "{failure}");
        }
    }
}
