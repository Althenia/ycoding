use super::{Expected, inspect};
use std::{
    cell::Cell,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

struct Sample(PathBuf);

impl Sample {
    fn new() -> Self {
        let root = std::env::temp_dir().join(crate::platform::identifier("video-verify-").unwrap());
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn clip(&self, name: &str, video: bool, audio: bool) -> PathBuf {
        let executable = super::binary("ffmpeg").expect("a trusted local FFmpeg is required");
        let mut command = Command::new(executable);
        command
            .env_clear()
            .current_dir(&self.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .args(["-nostdin", "-n", "-v", "error", "-filter_threads", "1"]);
        if video {
            command.args([
                "-f",
                "lavfi",
                "-i",
                concat!(
                    "testsrc2=size=160x90:rate=8:duration=3,",
                    "drawbox=x=46:y=20:w=68:h=50:color=red:t=fill,",
                    "drawbox=x=46:y=20:w=68:h=50:color=lime:t=fill:enable='gte(t,1)',",
                    "drawbox=x=46:y=20:w=68:h=50:color=blue:t=fill:enable='gte(t,2)'"
                ),
            ]);
        }
        if audio {
            command.args([
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=330:duration=3:sample_rate=48000",
                "-c:a",
                "aac",
            ]);
        }
        if video {
            command.args(["-c:v", "mpeg4", "-q:v", "2", "-g", "1", "-threads:v", "1"]);
        }
        let status = command
            .args(["-movflags", "+faststart", "-f", "mp4", name])
            .status()
            .unwrap();
        assert!(status.success(), "synthetic MP4 fixture failed");
        self.0.join(name)
    }
}

impl Drop for Sample {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn exact() -> Expected {
    Expected {
        width: 160,
        height: 90,
        duration_ms: 3000,
        audio: Some(true),
    }
}

fn failure(path: &Path, expected: &Expected) -> &'static str {
    inspect(path, expected, &|| false)
        .err()
        .expect("invalid or mismatched video accepted")
}

#[test]
fn the_selected_original_yields_exact_bytes_audio_time_and_a_real_middle_frame() {
    let sample = Sample::new();
    let path = sample.clip("selected original #1.mp4", true, true);
    let original = fs::read(&path).unwrap();
    fs::write(sample.0.join("newer.mp4"), b"not the selected item").unwrap();
    let verified = inspect(&path, &exact(), &|| false).unwrap();
    assert_eq!(
        (verified.width, verified.height, verified.duration_ms),
        (160, 90, 3000)
    );
    assert!(verified.audio);
    assert_eq!(verified.bytes, original.len() as u64);
    assert_eq!(
        verified.digest,
        crate::cca::encoding::hex(&openssl::sha::sha256(&original))
    );
    assert!(verified.poster.len() <= 512 * 1024);
    let poster = image::load_from_memory_with_format(&verified.poster, image::ImageFormat::Jpeg)
        .unwrap()
        .to_rgb8();
    assert_eq!(poster.dimensions(), (160, 90));
    let [r, g, b] = poster.get_pixel(80, 45).0;
    assert!(
        g > 180 && r < 60 && b < 60,
        "expected the lime middle, not the red start or blue end"
    );
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(fs::read_dir(&sample.0).unwrap().count(), 2);
}

#[test]
fn missing_audio_and_every_explicit_numeric_constraint_reject_substitutions() {
    let sample = Sample::new();
    let silent = sample.clip("silent.mp4", true, false);
    let actual = inspect(&silent, &Expected::default(), &|| false).unwrap();
    assert_eq!(
        (
            actual.width,
            actual.height,
            actual.duration_ms,
            actual.audio
        ),
        (160, 90, 3000, false)
    );
    assert_eq!(failure(&silent, &exact()), "video_mismatch");
    let sound = sample.clip("sound.mp4", true, true);
    for expected in [
        Expected {
            width: 159,
            ..exact()
        },
        Expected {
            height: 89,
            ..exact()
        },
        Expected {
            duration_ms: 3001,
            ..exact()
        },
        Expected {
            audio: Some(false),
            ..exact()
        },
    ] {
        assert_eq!(failure(&sound, &expected), "video_mismatch");
    }
}

#[test]
fn html_partial_boxes_wrong_brand_and_audio_only_are_not_video() {
    let sample = Sample::new();
    let audio = sample.clip("audio.mp4", false, true);
    assert_eq!(failure(&audio, &Expected::default()), "invalid_video");
    let path = sample.clip("clip.mp4", true, false);
    let bytes = fs::read(&path).unwrap();
    assert_eq!(&bytes[4..8], b"ftyp");
    let mut mov = bytes.clone();
    mov[8..12].copy_from_slice(b"qt  ");
    for data in [
        b"<html>private-marker: signed link expired</html>".as_slice(),
        &bytes[..12],
        &bytes[..bytes.len() - 1],
        &mov,
    ] {
        fs::write(&path, data).unwrap();
        assert_eq!(failure(&path, &Expected::default()), "invalid_video");
    }
}

#[test]
fn intact_metadata_cannot_hide_missing_start_middle_or_final_picture() {
    let sample = Sample::new();
    let path = sample.clip("damaged.mp4", true, false);
    let original = fs::read(&path).unwrap();
    let pictures = original
        .windows(4)
        .enumerate()
        .filter_map(|(offset, tag)| (tag == [0, 0, 1, 0xb6]).then_some(offset))
        .collect::<Vec<_>>();
    assert_eq!(pictures.len(), 24, "expected one MPEG-4 VOP per test frame");
    for index in [0, 12, 23] {
        let mut damaged = original.clone();
        let at = pictures[index];
        damaged[at..at + 4].fill(0);
        fs::write(&path, &damaged).unwrap();
        assert_eq!(failure(&path, &Expected::default()), "invalid_video");
    }
    fs::write(&path, &original).unwrap();
    assert!(inspect(&path, &Expected::default(), &|| false).is_ok());
}

#[test]
fn video_above_the_attachment_cap_verifies_without_an_unbounded_read() {
    let sample = Sample::new();
    let path = sample.clip("larger.mp4", true, false);
    let mut out = fs::OpenOptions::new().append(true).open(&path).unwrap();
    let old_size = out.metadata().unwrap().len();
    let padding = 21_u32 * 1024 * 1024;
    out.write_all(&padding.to_be_bytes()).unwrap();
    out.write_all(b"free").unwrap();
    out.set_len(old_size + u64::from(padding)).unwrap();
    drop(out);
    let verified = inspect(&path, &Expected::default(), &|| false).unwrap();
    assert_eq!(verified.bytes, old_size + u64::from(padding));
    assert_eq!(
        verified.digest,
        crate::cca::encoding::hex(&openssl::sha::sha256(&fs::read(&path).unwrap()))
    );
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(128 * 1024 * 1024 + 1)
        .unwrap();
    assert_eq!(failure(&path, &Expected::default()), "video_limit");
}

#[test]
fn cancellation_and_non_regular_inputs_never_publish_a_result() {
    let sample = Sample::new();
    let path = sample.0.join("private-marker.mp4");
    assert_eq!(
        inspect(&path, &Expected::default(), &|| true).err(),
        Some("cancelled")
    );
    assert_eq!(failure(&sample.0, &Expected::default()), "invalid_video");
    let original = sample.clip("source.mp4", true, false);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&original, &path).unwrap();
        assert_eq!(failure(&path, &Expected::default()), "invalid_video");
    }
    let calls = Cell::new(0);
    let result = inspect(&original, &Expected::default(), &|| {
        calls.set(calls.get() + 1);
        calls.get() >= 3
    });
    assert_eq!(result.err(), Some("cancelled"));
    assert!(inspect(&original, &Expected::default(), &|| false).is_ok());
}

#[test]
fn replacement_during_verification_cannot_relabel_an_open_original() {
    let sample = Sample::new();
    let path = sample.clip("source.mp4", true, false);
    let saved = sample.0.join("original.mp4");
    let replacement = sample.clip("other.mp4", true, true);
    let polls = Cell::new(0);
    let result = inspect(&path, &Expected::default(), &|| {
        polls.set(polls.get() + 1);
        if polls.get() == 2 {
            fs::rename(&path, &saved).unwrap();
            fs::rename(&replacement, &path).unwrap();
        }
        false
    });
    assert_eq!(result.err(), Some("video_changed"));
    assert!(
        !inspect(&saved, &Expected::default(), &|| false)
            .unwrap()
            .audio
    );
    assert!(inspect(&path, &exact(), &|| false).unwrap().audio);
}

#[test]
fn decoder_accepts_only_the_pinned_descriptor_and_stops_on_output_cancel_or_time_limit() {
    let sample = Sample::new();
    let path = sample.clip("private-marker.mp4", true, false);
    let mut file = fs::File::open(&path).unwrap();
    let program = super::binary("ffprobe").unwrap();
    let mut command = super::decoder(&program, &mut file).unwrap();
    assert_eq!(command.get_program(), program.as_os_str());
    let args: Vec<_> = command
        .get_args()
        .map(|arg| arg.to_str().unwrap())
        .collect();
    for pair in [
        ["-protocol_whitelist", "fd"],
        ["-f", "mov"],
        ["-enable_drefs", "0"],
        ["-use_absolute_path", "0"],
    ] {
        assert_eq!(args.windows(2).filter(|values| *values == pair).count(), 1);
    }
    assert!(args.iter().all(|arg| !arg.contains("private-marker")));
    command.args(["-show_entries", "format=size", "-of", "json", "-i", "fd:"]);
    let mut budget = super::Budget {
        cancelled: &|| false,
        until: Instant::now() + Duration::from_secs(10),
    };
    assert_eq!(super::capture(&mut command, 1, &budget), Err("video_limit"));
    let started = Cell::new(false);
    let stop_after_start = || started.replace(true);
    budget.cancelled = &stop_after_start;
    assert_eq!(
        super::capture(&mut command, 1024, &budget),
        Err("cancelled")
    );
    budget.cancelled = &|| false;
    budget.until = Instant::now();
    assert_eq!(
        super::capture(&mut command, 1024, &budget),
        Err("video_timeout")
    );
    assert!(inspect(&path, &Expected::default(), &|| false).is_ok());
}
