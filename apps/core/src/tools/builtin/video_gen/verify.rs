use image::{ExtendedColorType, codecs::jpeg::JpegEncoder};
use ring::digest::{Context, SHA256};
use serde::Deserialize;
use std::{
    fs::{self, File, Metadata},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Default)]
pub(super) struct Expected {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) duration_ms: u64,
    pub(super) audio: Option<bool>,
}

pub(super) struct Verified {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) duration_ms: u64,
    pub(super) audio: bool,
    pub(super) digest: String,
    pub(super) bytes: u64,
    pub(super) poster: Vec<u8>,
}

const MAX_BYTES: u64 = 128 * 1024 * 1024;
const INVALID: &str = "invalid_video";
const UNAVAILABLE: &str = "video_unavailable";
const CHANGED: &str = "video_changed";
const LIMIT: &str = "video_limit";
const PROBE_BYTES: usize = 4 * 1024 * 1024;
const MAX_PIXELS: u64 = 4096 * 2160;

struct Budget<'a> {
    cancelled: &'a dyn Fn() -> bool,
    until: Instant,
}

impl Budget<'_> {
    fn check(&self) -> Result<(), &'static str> {
        if (self.cancelled)() {
            return Err("cancelled");
        }
        if Instant::now() >= self.until {
            return Err("video_timeout");
        }
        Ok(())
    }
}

fn binary(name: &str) -> Result<PathBuf, &'static str> {
    #[cfg(target_os = "macos")]
    const BINS: &[&str] = &[
        "/opt/homebrew/opt/ffmpeg/bin",
        "/usr/local/opt/ffmpeg/bin",
        "/opt/local/bin",
        "/usr/local/bin",
    ];
    #[cfg(windows)]
    const BINS: &[&str] = &[r"\\?\C:\Program Files\ffmpeg\bin"];
    #[cfg(not(any(target_os = "macos", windows)))]
    const BINS: &[&str] = &["/usr/bin", "/usr/local/bin"];
    if !matches!(name, "ffmpeg" | "ffprobe") {
        return Err(UNAVAILABLE);
    }
    BINS.iter()
        .find_map(|root| {
            let dir = fs::canonicalize(root).ok()?;
            let homebrew = cfg!(target_os = "macos")
                && dir.ends_with("bin")
                && matches!(
                    dir.ancestors().nth(2).and_then(Path::to_str),
                    Some("/opt/homebrew/Cellar/ffmpeg" | "/usr/local/Cellar/ffmpeg")
                );
            if dir != Path::new(root) && !homebrew {
                return None;
            }
            let path = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
            let info = fs::symlink_metadata(&path).ok()?;
            if !info.is_file() {
                return None;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let uid = unsafe { libc::geteuid() };
                let trusted =
                    |m: &fs::Metadata| (m.uid() == 0 || m.uid() == uid) && m.mode() & 0o022 == 0;
                if info.mode() & 0o111 == 0
                    || !trusted(&info)
                    || !trusted(&fs::metadata(&dir).ok()?)
                {
                    return None;
                }
            }
            Some(path)
        })
        .ok_or(UNAVAILABLE)
}

fn unchanged(initial: &Metadata, current: &Metadata) -> bool {
    #[cfg(unix)]
    let same = {
        use std::os::unix::fs::MetadataExt;
        initial.dev() == current.dev()
            && initial.ino() == current.ino()
            && initial.ctime() == current.ctime()
            && initial.ctime_nsec() == current.ctime_nsec()
    };
    #[cfg(not(unix))]
    let same = initial
        .created()
        .is_ok_and(|time| current.created().ok() == Some(time));
    same && current.is_file()
        && initial.len() == current.len()
        && initial
            .modified()
            .is_ok_and(|time| current.modified().ok() == Some(time))
}

fn read<const N: usize>(file: &mut File) -> Result<[u8; N], &'static str> {
    let mut bytes = [0; N];
    file.read_exact(&mut bytes).map_err(|_| INVALID)?;
    Ok(bytes)
}

fn container(file: &mut File, size: u64, budget: &Budget<'_>) -> Result<(), &'static str> {
    let mut movie = false;
    let mut media = false;
    let mut offset = 0;
    for index in 0..16_384 {
        budget.check()?;
        if offset == size {
            return (movie && media).then_some(()).ok_or(INVALID);
        }
        file.seek(SeekFrom::Start(offset)).map_err(|_| INVALID)?;
        let length = u32::from_be_bytes(read(file)?);
        let kind: [u8; 4] = read(file)?;
        let (length, header) = match length {
            0 => (size - offset, 8),
            1 => (u64::from_be_bytes(read(file)?), 16),
            n => (u64::from(n), 8),
        };
        if length < header || length > size - offset || (index == 0 && &kind != b"ftyp") {
            return Err(INVALID);
        }
        match &kind {
            b"ftyp" => {
                if index != 0 || length < header + 8 || !(length - header).is_multiple_of(4) {
                    return Err(INVALID);
                }
                let brand: [u8; 4] = read(file)?;
                if !matches!(
                    &brand,
                    b"isom" | b"mp41" | b"mp42" | b"avc1" | b"hvc1" | b"av01" | b"dash" | b"M4V "
                ) && !matches!(brand, [b'i', b's', b'o', b'2'..=b'9'])
                {
                    return Err(INVALID);
                }
            }
            b"moov" if movie || length == header => return Err(INVALID),
            b"moov" => movie = true,
            b"mdat" if length > header => media = true,
            _ => {}
        }
        offset += length;
    }
    Err(LIMIT)
}

fn hash(file: &mut File, bytes: u64, budget: &Budget<'_>) -> Result<String, &'static str> {
    file.rewind().map_err(|_| CHANGED)?;
    let mut reader = file.take(bytes + 1);
    let mut block = vec![0; 64 * 1024];
    let mut digest = Context::new(&SHA256);
    let mut count = 0;
    loop {
        budget.check()?;
        let n = reader.read(&mut block).map_err(|_| CHANGED)?;
        if n == 0 {
            break;
        }
        count += n as u64;
        digest.update(&block[..n]);
    }
    if count != bytes {
        return Err(CHANGED);
    }
    Ok(crate::cca::encoding::hex(digest.finish().as_ref()))
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn capture(
    command: &mut Command,
    limit: usize,
    budget: &Budget<'_>,
) -> Result<Vec<u8>, &'static str> {
    budget.check()?;
    thread::scope(|scope| {
        let mut child = Running(
            command
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|_| UNAVAILABLE)?,
        );
        let stdout = child.0.stdout.take().ok_or(UNAVAILABLE)?;
        let mut stderr = child.0.stderr.take().ok_or(UNAVAILABLE)?;
        let output = thread::Builder::new()
            .spawn_scoped(scope, move || {
                let mut bytes = Vec::new();
                stdout
                    .take(limit as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map(|_| bytes)
            })
            .map_err(|_| UNAVAILABLE)?;
        let errors = thread::Builder::new()
            .spawn_scoped(scope, move || stderr.read(&mut [0]))
            .map_err(|_| UNAVAILABLE)?;
        let status = loop {
            budget.check()?;
            if let Some(status) = child.0.try_wait().map_err(|_| UNAVAILABLE)? {
                break status;
            }
            thread::park_timeout(Duration::from_millis(10));
        };
        let bytes = output
            .join()
            .map_err(|_| UNAVAILABLE)?
            .map_err(|_| INVALID)?;
        if bytes.len() > limit {
            return Err(LIMIT);
        }
        if !status.success() || !matches!(errors.join(), Ok(Ok(0))) {
            return Err(INVALID);
        }
        Ok(bytes)
    })
}

fn decoder(path: &Path, file: &mut File) -> Result<Command, &'static str> {
    file.rewind().map_err(|_| CHANGED)?;
    let mut command = Command::new(path);
    command
        .env_clear()
        .current_dir(path.parent().ok_or(UNAVAILABLE)?)
        .stdin(Stdio::from(file.try_clone().map_err(|_| CHANGED)?))
        .args([
            "-v",
            "error",
            "-max_alloc",
            "67108864",
            "-threads",
            "1",
            "-max_pixels",
        ])
        .arg(MAX_PIXELS.to_string())
        .args([
            "-max_streams",
            "2",
            "-err_detect",
            "explode",
            "-protocol_whitelist",
            "fd",
            "-f",
            "mov",
            "-enable_drefs",
            "0",
            "-use_absolute_path",
            "0",
        ]);
    Ok(command)
}

#[derive(Deserialize)]
struct Probe {
    format: Format,
    streams: Vec<Stream>,
    frames: Vec<Frame>,
}

#[derive(Deserialize)]
struct Format {
    format_name: String,
    size: String,
    duration: String,
}

#[derive(Deserialize)]
struct Disposition {
    attached_pic: u8,
}

#[derive(Deserialize)]
struct SideData {
    rotation: Option<i32>,
}

#[derive(Deserialize)]
#[serde(tag = "codec_type", rename_all = "lowercase")]
enum Stream {
    Video {
        width: u32,
        height: u32,
        duration: String,
        nb_frames: Option<String>,
        disposition: Disposition,
        #[serde(default)]
        side_data_list: Vec<SideData>,
    },
    Audio,
}

#[derive(Deserialize)]
#[serde(tag = "media_type", rename_all = "lowercase")]
enum Frame {
    Video {
        width: u32,
        height: u32,
        best_effort_timestamp_time: String,
        duration_time: Option<String>,
    },
    Audio {
        nb_samples: u32,
    },
}

fn millis(value: &str) -> Result<u64, &'static str> {
    let seconds: f64 = value.parse().map_err(|_| INVALID)?;
    if !(0.0..=86_400.0).contains(&seconds) {
        return Err(INVALID);
    }
    Ok((seconds * 1000.0).round() as u64)
}

struct Timeline {
    width: u32,
    height: u32,
    duration_ms: u64,
    audio: bool,
    middle: usize,
    last: usize,
}

impl Probe {
    fn timeline(self, bytes: u64, expected: &Expected) -> Result<Timeline, &'static str> {
        if !self.format.format_name.split(',').any(|name| name == "mp4")
            || self.format.size.parse::<u64>().ok() != Some(bytes)
        {
            return Err(INVALID);
        }
        let duration_ms = millis(&self.format.duration)?;
        let (video, audio) = match self.streams.as_slice() {
            [video] => (video, false),
            [video, Stream::Audio] | [Stream::Audio, video] => (video, true),
            _ => return Err(INVALID),
        };
        let Stream::Video {
            width,
            height,
            duration,
            nb_frames,
            disposition,
            side_data_list,
        } = video
        else {
            return Err(INVALID);
        };
        let video_ms = millis(duration)?;
        if *width == 0
            || *height == 0
            || video_ms == 0
            || duration_ms == 0
            || disposition.attached_pic != 0
        {
            return Err(INVALID);
        }
        if u64::from(*width) * u64::from(*height) > MAX_PIXELS {
            return Err(LIMIT);
        }
        let mut sound = false;
        let mut times = Vec::new();
        let mut end = None;
        for frame in self.frames {
            match frame {
                Frame::Video {
                    width: w,
                    height: h,
                    best_effort_timestamp_time,
                    duration_time,
                } => {
                    let start = millis(&best_effort_timestamp_time)?;
                    if (w, h) != (*width, *height)
                        || times.last().is_some_and(|last| *last >= start)
                        || end.is_some_and(|previous: u64| previous.abs_diff(start) > 2)
                    {
                        return Err(INVALID);
                    }
                    times.push(start);
                    end = duration_time
                        .as_deref()
                        .map(millis)
                        .transpose()?
                        .map(|len| start + len);
                }
                Frame::Audio { nb_samples } if audio && nb_samples != 0 => sound = true,
                _ => return Err(INVALID),
            }
        }
        if sound != audio
            || times.len() < 3
            || times[0] > 1
            || nb_frames
                .as_ref()
                .is_some_and(|n| n.parse::<usize>().ok() != Some(times.len()))
        {
            return Err(INVALID);
        }
        let last = times.len() - 1;
        let period = times[last] - times[last - 1];
        if end.unwrap_or(times[last] + period).abs_diff(video_ms) > 2
            || video_ms.abs_diff(duration_ms) > period
            || times[last] >= video_ms
        {
            return Err(INVALID);
        }
        let middle = times
            .iter()
            .enumerate()
            .min_by_key(|(_, t)| t.abs_diff(video_ms / 2))
            .ok_or(INVALID)?
            .0;
        if middle == 0 || middle == last {
            return Err(INVALID);
        }
        let rotation = side_data_list
            .iter()
            .find_map(|side| side.rotation)
            .unwrap_or(0);
        let (width, height) = match rotation.rem_euclid(360) {
            0 | 180 => (*width, *height),
            90 | 270 => (*height, *width),
            _ => return Err(INVALID),
        };
        if expected.width != 0 && expected.width != width
            || expected.height != 0 && expected.height != height
            || expected.duration_ms != 0
                && (expected.duration_ms != duration_ms || expected.duration_ms != video_ms)
            || expected.audio.is_some_and(|wanted| wanted != sound)
        {
            return Err("video_mismatch");
        }
        Ok(Timeline {
            width,
            height,
            duration_ms,
            audio: sound,
            middle,
            last,
        })
    }
}

fn poster(
    input: &mut Command,
    video: &Timeline,
    budget: &Budget<'_>,
) -> Result<Vec<u8>, &'static str> {
    let longest = video.width.max(video.height).max(480);
    let scale = |side: u32| {
        ((u64::from(side) * 480 + u64::from(longest) / 2) / u64::from(longest)).max(1) as u32
    };
    let width = scale(video.width);
    let height = scale(video.height);
    let frame_size = (width * height * 3) as usize;
    let filter = format!(
        r"select=eq(n\,0)+eq(n\,{})+eq(n\,{}),scale={width}:{height}:flags=area",
        video.middle, video.last
    );
    input.args([
        "-nostdin",
        "-xerror",
        "-filter_threads",
        "1",
        "-i",
        "fd:",
        "-map",
        "0:v:0",
        "-vf",
        &filter,
        "-fps_mode",
        "passthrough",
        "-threads:v",
        "1",
        "-pix_fmt",
        "rgb24",
        "-f",
        "rawvideo",
        "pipe:1",
    ]);
    let frames = capture(input, frame_size * 3, budget)?;
    if frames.len() != frame_size * 3 {
        return Err(INVALID);
    }
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 85)
        .encode(
            &frames[frame_size..frame_size * 2],
            width,
            height,
            ExtendedColorType::Rgb8,
        )
        .map_err(|_| INVALID)?;
    if jpeg.len() > 512 * 1024 {
        return Err(LIMIT);
    }
    Ok(jpeg)
}

pub(super) fn inspect(
    path: &Path,
    expected: &Expected,
    cancelled: &dyn Fn() -> bool,
) -> Result<Verified, &'static str> {
    let budget = Budget {
        cancelled,
        until: Instant::now() + Duration::from_secs(30),
    };
    budget.check()?;
    let info = fs::symlink_metadata(path).map_err(|_| INVALID)?;
    let bytes = info.len();
    if !info.is_file() || bytes == 0 {
        return Err(INVALID);
    }
    if bytes > MAX_BYTES {
        return Err(LIMIT);
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut file = options.open(path).map_err(|_| INVALID)?;
    if !unchanged(&info, &file.metadata().map_err(|_| CHANGED)?) {
        return Err(CHANGED);
    }
    container(&mut file, bytes, &budget)?;
    let digest = hash(&mut file, bytes, &budget)?;
    let ffmpeg = binary("ffmpeg")?;
    let ffprobe = binary("ffprobe")?;
    if ffmpeg.parent() != ffprobe.parent() {
        return Err(UNAVAILABLE);
    }
    let metadata = capture(decoder(&ffprobe, &mut file)?.args([
        "-show_entries", concat!(
            "format=format_name,size,duration:stream=codec_type,width,height,duration,nb_frames:",
            "stream_disposition=attached_pic:stream_side_data=rotation:",
            "frame=media_type,width,height,best_effort_timestamp_time,duration_time,nb_samples"),
        "-of", "json=compact=1", "-i", "fd:",
    ]), PROBE_BYTES, &budget)?;
    let probe: Probe = serde_json::from_slice(&metadata).map_err(|_| INVALID)?;
    let video = probe.timeline(bytes, expected)?;
    let poster = poster(&mut decoder(&ffmpeg, &mut file)?, &video, &budget)?;
    if digest != hash(&mut file, bytes, &budget)?
        || !unchanged(&info, &fs::symlink_metadata(path).map_err(|_| CHANGED)?)
    {
        return Err(CHANGED);
    }
    budget.check()?;
    Ok(Verified {
        width: video.width,
        height: video.height,
        duration_ms: video.duration_ms,
        audio: video.audio,
        digest,
        bytes,
        poster,
    })
}

#[cfg(test)]
mod tests;
