use super::{World, query};
use serde_json::{Value, json};
use std::{
    env,
    fmt::Write as _,
    fs,
    io::{Read, Seek, SeekFrom, Write as _},
    path::{Path, PathBuf},
    process::Command,
    sync::Once,
};
use ycoding_core::{
    exec,
    meeting::{media::Media, sources::Recording},
};

const MIB: usize = 1024 * 1024;
const CHUNK: usize = 524_288;
const SPEECH: &str = "ไม่บังคับ data_date";

fn digest(bytes: &[u8]) -> String {
    openssl::sha::sha256(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn movie(directory: &Path, frames: usize) {
    assert!(
        Command::new("ffmpeg")
            .current_dir(directory)
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=320x240:r=10:d=3",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=330:duration=3",
                "-shortest",
                "-c:v",
                "mpeg4",
                "-c:a",
                "aac",
                "sample.mp4",
            ])
            .status()
            .unwrap()
            .success()
    );
    let mut labels = String::new();
    writeln!(
        labels,
        "{}",
        json!({
            "type":"speech", "track":"remote", "start_ms":100, "end_ms":600, "text":SPEECH,
            "precision":"segment", "languages":["th","en"], "final":true,
            "provenance":{"method":"input_transcription"}
        })
    )
    .unwrap();
    for index in 0..frames {
        let start = 1_000 + 100 * index;
        writeln!(
            labels,
            "{}",
            json!({
                "type":"ocr", "track":"screen", "start_ms":start, "end_ms":start+100,
                "text":"data_date: optional", "precision":"frame", "final":true,
                "provenance":{"method":"ocr"}
            })
        )
        .unwrap();
    }
    fs::write(directory.join("replay.jsonl"), labels).unwrap();
}

struct Sample {
    world: World,
    meeting: String,
    package: String,
    moments: Vec<Value>,
}

impl Sample {
    async fn new(sizes: &[usize], legacy: bool) -> Self {
        let project = PathBuf::from(env::var_os("YCODING_TEST_YMINUTES_PROJECT").unwrap());
        let source = if legacy {
            PathBuf::from(env::var_os("YCODING_TEST_YMINUTES_LEGACY")
                .expect("Point YCODING_TEST_YMINUTES_LEGACY to the verified 4053749b source's src directory"))
        } else {
            project.join("src")
        };
        let world = World::media(source).await;
        let tools = world.service.tools().await.unwrap();
        for method in ["get_screenshot", "get_clip"] {
            let tool = tools
                .iter()
                .find(|tool| tool.definition["name"] == method)
                .unwrap();
            assert_eq!(
                tool.definition["outputSchema"]["properties"]
                    .get("artifact_read_v1")
                    .is_some(),
                !legacy
            );
        }
        let frames = sizes.len().max(1);
        let directory = world.paths.directory.clone();
        exec::spawn_blocking(move || movie(&directory, frames))
            .await
            .unwrap();
        let recording = Recording::File {
            path: "sample.mp4".into(),
            provider: "replay".into(),
            replay: Some("replay.jsonl".into()),
            model: None,
        };
        let meeting = world
            .meeting
            .import_recording(&world.minutes(), "media", "Review", recording)
            .await
            .unwrap();
        let db = world.meeting.database();
        let record = db.retained(&meeting).await.unwrap();
        let package = record["package"].as_str().unwrap().to_owned();
        let moments = db.review(query(Some(&meeting))).await.unwrap().moments;
        assert_eq!(moments.len(), 1 + frames);
        assert_eq!(moments[0]["text"], SPEECH);
        if !sizes.is_empty() {
            let directory = world.paths.directory.clone();
            let home = world.home.clone();
            let handle = package.clone();
            let sizes = sizes.to_vec();
            exec::spawn_blocking(move || {
                let script = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/meeting_passive_support/media_probe/prepare.py");
                assert!(
                    Command::new("uv")
                        .current_dir(&directory)
                        .env("YMINUTES_HOME", &home)
                        .env("PYTHONPATH", project.join("src"))
                        .env("UV_OFFLINE", "1")
                        .args(["run", "--frozen", "--project"])
                        .arg(&project)
                        .args(["python", "-B"])
                        .arg(script)
                        .arg(handle)
                        .args(sizes.iter().map(usize::to_string))
                        .status()
                        .unwrap()
                        .success()
                );
            })
            .await
            .unwrap();
        }
        assert!(world.calls("read").is_empty());
        Self {
            world,
            meeting,
            package,
            moments,
        }
    }

    fn segment(&self, index: usize) -> &str {
        self.moments[index]["id"].as_str().unwrap()
    }

    fn frame(&self, index: usize) -> String {
        let frame = self.moments[index]["frameID"].as_str().unwrap();
        format!("{}/screenshots/{frame}.png", self.package)
    }

    fn local_file(&self, handle: &str) -> PathBuf {
        let path = self
            .world
            .home
            .join(handle.strip_prefix("yminutes://").unwrap())
            .canonicalize()
            .unwrap();
        assert!(path.starts_with(&self.world.home));
        path
    }

    async fn select(
        &self,
        index: usize,
        action: &str,
        revision: Option<&str>,
    ) -> Result<Media, String> {
        self.world
            .minutes()
            .media(
                &self.world.meeting.database(),
                &self.meeting,
                self.segment(index),
                action,
                revision,
            )
            .await
    }

    async fn verified(&self, index: usize, action: &str, handle: &str) -> usize {
        let before = self.world.calls("read").len();
        let result = self.select(index, action, Some("1")).await.unwrap();
        assert_eq!(result.handle, handle);
        let preview = result
            .preview
            .expect("a requested media revision requires verified bytes");
        assert_eq!(preview.revision, 1);
        let path = self.local_file(handle);
        let expected = exec::fs::read(&path).await.unwrap();
        let sha = digest(&expected);
        assert_eq!(preview.sha256, sha);
        assert_eq!(preview.data.len(), expected.len());
        assert!(
            preview.data == expected,
            "consumer returned different media bytes"
        );
        if action == "frame" {
            assert_eq!(preview.mime, "image/png");
            assert!(preview.data.starts_with(b"\x89PNG\r\n\x1a\n"));
        } else {
            assert!(matches!(
                preview.mime.as_str(),
                "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/vnd.wave"
            ));
            assert_eq!(&preview.data[..4], b"RIFF");
            assert_eq!(&preview.data[8..12], b"WAVE");
        }
        let requests = self.world.calls("read");
        let replies = self.world.calls("blob");
        assert_eq!(requests.len() - before, expected.len().div_ceil(CHUNK));
        assert_eq!(replies.len(), requests.len());
        for (i, chunk) in expected.chunks(CHUNK).enumerate() {
            let offset = i * CHUNK;
            assert_eq!(
                requests[before + i],
                format!("{handle}?v=1&offset={offset}&sha256={sha}")
            );
            assert_eq!(replies[before + i], chunk.len().div_ceil(3) * 4);
        }
        expected.len()
    }

    async fn text(&self) {
        let meeting = self
            .package
            .strip_suffix("/package")
            .unwrap()
            .rsplit('/')
            .next()
            .unwrap();
        let result = self
            .world
            .service
            .call_tool(
                "yminutes",
                "get_transcript",
                json!({"meeting_id":meeting,"limit":1}),
                None,
            )
            .await
            .unwrap();
        assert!(!result.is_error);
        assert_eq!(result.structured.unwrap()["items"][0]["text"], SPEECH);
        let page = self
            .world
            .meeting
            .database()
            .review(query(Some(&self.meeting)))
            .await
            .unwrap();
        assert_eq!(page.moments, self.moments);
        assert_eq!(
            self.world.calls("peer").len(),
            1,
            "the original stdio server must survive"
        );
        let calls = self.world.calls("tool");
        assert_eq!(calls.iter().filter(|name| *name == "ingest").count(), 1);
        assert_eq!(calls.last().unwrap(), "get_transcript");
    }
}

#[compio::test]
async fn bounded_frames_and_clip_round_trip_on_one_stdio_connection() {
    let sizes = [5 * MIB, 6 * MIB, 16 * MIB, CHUNK + 17, 16 * MIB + 1];
    let sample = Sample::new(&sizes, false).await;
    let metadata = sample.select(1, "frame", None).await.unwrap();
    assert_eq!(metadata.handle, sample.frame(1));
    assert!(metadata.preview.is_none());
    assert!(sample.world.calls("read").is_empty());
    for (position, expected) in sizes[..4].iter().enumerate() {
        let index = position + 1;
        assert_eq!(
            sample.verified(index, "frame", &sample.frame(index)).await,
            *expected
        );
        sample.text().await;
    }
    let before = sample.world.calls("read");
    let Err(reason) = sample.select(5, "frame", Some("1")).await else {
        panic!("received an over-limit preview");
    };
    assert!(reason.contains("16 MiB"), "{reason}");
    assert_eq!(sample.world.calls("read"), before);
    sample.text().await;
    let root = sample.package.strip_suffix("/package").unwrap();
    let key = digest(br#"["remote",100,600]"#);
    let clip = format!("{root}/clips/{key}.wav");
    assert!(sample.verified(0, "clip", &clip).await > 44);
    sample.text().await;
    sample.world.finish().await;
}

#[compio::test]
async fn changed_frame_between_chunks_discards_partial_bytes_and_keeps_text() {
    let sample = Sample::new(&[2 * MIB], false).await;
    let handle = sample.frame(1);
    let path = sample.local_file(&handle);
    let sha = digest(&exec::fs::read(&path).await.unwrap());
    let first_reply = sample.world.home.join("returned");
    let changed = Once::new();
    let current = || {
        if first_reply.exists() {
            changed.call_once(|| {
                let mut file = fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&path)
                    .unwrap();
                file.seek(SeekFrom::Start(CHUNK as u64 + 1)).unwrap();
                let mut byte = [0];
                file.read_exact(&mut byte).unwrap();
                file.seek(SeekFrom::Current(-1)).unwrap();
                file.write_all(&[byte[0] ^ 1]).unwrap();
            });
        }
        true
    };
    let mut minutes = sample.world.minutes();
    minutes.project.current = &current;
    let Err(reason) = minutes
        .media(
            &sample.world.meeting.database(),
            &sample.meeting,
            sample.segment(1),
            "frame",
            Some("1"),
        )
        .await
    else {
        panic!("a changed frame must not produce a preview");
    };
    assert!(reason.contains("changed"), "{reason}");
    assert!(changed.is_completed());
    assert_eq!(sample.world.calls("blob"), vec![json!(699_052)]);
    assert_eq!(
        sample.world.calls("read"),
        vec![
            json!(format!("{handle}?v=1&offset=0&sha256={sha}")),
            json!(format!("{handle}?v=1&offset=524288&sha256={sha}")),
        ]
    );
    sample.text().await;
    sample.world.finish().await;
}

#[compio::test]
async fn cancelled_selection_stops_after_one_chunk_and_can_be_reopened() {
    let sample = Sample::new(&[2 * MIB], false).await;
    let first_reply = sample.world.home.join("returned");
    let current = || !first_reply.exists();
    let mut minutes = sample.world.minutes();
    minutes.project.current = &current;
    assert!(
        minutes
            .media(
                &sample.world.meeting.database(),
                &sample.meeting,
                sample.segment(1),
                "frame",
                Some("1")
            )
            .await
            .is_err()
    );
    assert_eq!(sample.world.calls("blob"), vec![json!(699_052)]);
    assert_eq!(sample.world.calls("read").len(), 1);
    sample.text().await;
    assert_eq!(sample.verified(1, "frame", &sample.frame(1)).await, 2 * MIB);
    sample.text().await;
    sample.world.finish().await;
}

#[compio::test]
async fn legacy_server_without_descriptor_never_receives_an_unbounded_read() {
    let sample = Sample::new(&[], true).await;
    let result = sample.select(1, "frame", None).await.unwrap();
    assert_eq!(result.handle, sample.frame(1));
    assert!(result.preview.is_none());
    let Err(reason) = sample.select(1, "frame", Some("1")).await else {
        panic!("a legacy handle alone must not authorize a preview");
    };
    assert!(reason.contains("Update YMinutes"), "{reason}");
    assert!(sample.world.calls("read").is_empty());
    assert!(sample.world.calls("blob").is_empty());
    sample.text().await;
    sample.world.finish().await;
}
