use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use ycoding_core::platform::interaction::chrome::{EXTENSION_ID, issue_pairing};
use ycoding_core::resources::config::Roots;
use ycoding_core::ycoding_schema::{
    JsonObject, JsonValue, LosslessString, parse_json, stringify_json,
};
use ycoding_runtime::launch::{CHROME_DISCOVERY_FILENAME, EXIT_FAILURE, EXIT_OK};

const METHOD: &str = "service.address";
const LIMIT: usize = 64 * 1024;

fn main() -> ExitCode {
    ExitCode::from(if run().is_ok() { EXIT_OK } else { EXIT_FAILURE })
}

fn run() -> std::io::Result<()> {
    if std::env::args().nth(1).as_deref() != Some(&format!("chrome-extension://{EXTENSION_ID}/")) {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    while let Some(request) = read_message(&mut input)? {
        let response = answer(&request, discovery_file);
        write_message(&mut output, &response)?;
    }
    Ok(())
}

fn answer(request: &[u8], resolve: impl Fn() -> Option<PathBuf>) -> String {
    let Ok(text) = std::str::from_utf8(request) else {
        return unavailable();
    };
    let Ok(JsonValue::Object(object)) = parse_json(text) else {
        return unavailable();
    };
    let connect = match string_value(&object, "method").as_deref() {
        Some(METHOD) => false,
        Some("profile.connect") => true,
        _ => return unavailable(),
    };
    let Some(file) = resolve() else {
        return unavailable();
    };
    let Ok(text) = std::fs::read_to_string(&file) else {
        return unavailable();
    };
    let Ok(JsonValue::Object(record)) = parse_json(&text) else {
        return unavailable();
    };
    let Some(address) = string_value(&record, "address").and_then(loopback) else {
        return unavailable();
    };
    let mut reply = JsonObject::new();
    if connect {
        let Some(JsonValue::Number(pid)) = record.get(&LosslessString::from("pid")) else {
            return unavailable();
        };
        let Some(state) = file.parent() else {
            return unavailable();
        };
        if *pid < 1.0 || *pid > u32::MAX as f64 || pid.fract() != 0.0 {
            return unavailable();
        }
        let Ok(id) = issue_pairing(state, address.trim_end_matches('/'), *pid as u32) else {
            return unavailable();
        };
        reply.insert(
            LosslessString::from("profileID"),
            JsonValue::String(LosslessString::from(id)),
        );
    }
    reply.insert(
        LosslessString::from("address"),
        JsonValue::String(LosslessString::from(address)),
    );
    if let Some(channel) = string_value(&record, "channel") {
        reply.insert(
            LosslessString::from("channel"),
            JsonValue::String(LosslessString::from(channel)),
        );
    }
    stringify_json(&JsonValue::Object(reply))
}

fn unavailable() -> String {
    let mut object = JsonObject::new();
    object.insert(
        LosslessString::from("error"),
        JsonValue::String(LosslessString::from("unavailable")),
    );
    stringify_json(&JsonValue::Object(object))
}

fn loopback(address: String) -> Option<String> {
    let url = url::Url::parse(&address).ok()?;
    let host = url.host_str()?.trim_matches(['[', ']']);
    (url.scheme() == "http"
        && host == "127.0.0.1"
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(address)
}

fn string_value(object: &JsonObject, key: &str) -> Option<String> {
    let JsonValue::String(value) = object.get(&LosslessString::from(key))? else {
        return None;
    };
    value.as_str().map(str::to_owned)
}

fn discovery_file() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)?;
    let temp = std::env::var_os("TMPDIR")
        .or_else(|| std::env::var_os("TEMP"))
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let env = std::env::vars().collect::<BTreeMap<_, _>>();
    let mut roots = Roots::runtime(&home, &temp, &env).ok()?;
    let published = roots.state.join(CHROME_DISCOVERY_FILENAME);
    if published.is_file() {
        return Some(published);
    }
    roots.apply_channel("beta", &env);
    let beta = roots.state.join(CHROME_DISCOVERY_FILENAME);
    beta.is_file().then_some(beta)
}

fn read_message(input: &mut impl Read) -> std::io::Result<Option<Vec<u8>>> {
    let mut length = [0_u8; 4];
    if !read_all(input, &mut length)? {
        return Ok(None);
    }
    let size = u32::from_le_bytes(length) as usize;
    if size > LIMIT {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the native messaging frame exceeds the limit",
        ));
    }
    let mut buffer = vec![0_u8; size];
    read_all(input, &mut buffer)?;
    Ok(Some(buffer))
}

fn write_message(output: &mut impl Write, contents: &str) -> std::io::Result<()> {
    let bytes = contents.as_bytes();
    output.write_all(&(bytes.len() as u32).to_le_bytes())?;
    output.write_all(bytes)?;
    output.flush()
}

fn read_all(input: &mut impl Read, buffer: &mut [u8]) -> std::io::Result<bool> {
    let mut filled = 0;
    while filled < buffer.len() {
        match input.read(&mut buffer[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => {
                return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
            }
            Ok(count) => filled += count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(method: &str) -> String {
        stringify_json(&{
            let mut object = JsonObject::new();
            object.insert(
                LosslessString::from("method"),
                JsonValue::String(LosslessString::from(method)),
            );
            JsonValue::Object(object)
        })
    }

    static SEQUENCE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    type Resolver = Box<dyn Fn() -> Option<PathBuf>>;

    fn published(address: &str, channel: &str) -> Resolver {
        let directory = std::env::temp_dir().join(format!(
            "ycoding-chrome-discovery-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let file = directory.join(CHROME_DISCOVERY_FILENAME);
        std::fs::write(
            &file,
            stringify_json(&{
                let mut object = JsonObject::new();
                object.insert(
                    LosslessString::from("address"),
                    JsonValue::String(LosslessString::from(address)),
                );
                object.insert(
                    LosslessString::from("channel"),
                    JsonValue::String(LosslessString::from(channel)),
                );
                object.insert(
                    LosslessString::from("pid"),
                    JsonValue::Number(std::process::id() as f64),
                );
                JsonValue::Object(object)
            }),
        )
        .unwrap();
        Box::new(move || Some(file.clone()))
    }

    #[test]
    fn only_connect_issues_a_profile_id() {
        let resolve = published("http://127.0.0.1:43094", "latest");
        let discover = answer(request(METHOD).as_bytes(), &resolve);
        assert!(!discover.contains("profileID"));
        let connect = answer(request("profile.connect").as_bytes(), &resolve);
        let JsonValue::Object(reply) = parse_json(&connect).unwrap() else {
            panic!()
        };
        assert_eq!(
            string_value(&reply, "profileID").map(|id| id.len()),
            Some(43)
        );
        std::fs::remove_dir_all(resolve().unwrap().parent().unwrap()).unwrap();
    }

    #[test]
    fn the_published_loopback_address_is_the_only_answer() {
        let resolve = published("http://127.0.0.1:42188", "latest");
        let answer = answer(request(METHOD).as_bytes(), resolve);
        let JsonValue::Object(object) = parse_json(&answer).unwrap() else {
            panic!("the answer is an object");
        };
        assert_eq!(
            string_value(&object, "address").as_deref(),
            Some("http://127.0.0.1:42188")
        );
        assert_eq!(string_value(&object, "channel").as_deref(), Some("latest"));
        assert!(string_value(&object, "password").is_none());
    }

    #[test]
    fn every_other_request_or_record_answers_unavailable() {
        let cases: Vec<(String, Resolver)> = vec![
            (
                request("service.password"),
                published("http://127.0.0.1:42188", "latest"),
            ),
            (
                "not json".to_owned(),
                published("http://127.0.0.1:42188", "latest"),
            ),
            (request(METHOD), Box::new(|| None)),
            (
                request(METHOD),
                published("http://10.0.0.5:42188", "latest"),
            ),
            (
                request(METHOD),
                published("http://127.0.0.1:42188/admin", "latest"),
            ),
            (
                request(METHOD),
                published("http://user:pw@127.0.0.1:42188", "latest"),
            ),
            (request(METHOD), published("ws://127.0.0.1:42188", "latest")),
            (request(METHOD), malformed()),
        ];
        for (request, resolve) in cases {
            assert_eq!(
                answer(request.as_bytes(), resolve),
                unavailable(),
                "{request}"
            );
        }
    }

    fn malformed() -> Resolver {
        let directory = std::env::temp_dir().join(format!(
            "ycoding-chrome-discovery-malformed-{}",
            SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let file = directory.join(CHROME_DISCOVERY_FILENAME);
        std::fs::write(&file, "{").unwrap();
        Box::new(move || Some(file.clone()))
    }

    #[test]
    fn frames_round_trip_and_an_oversized_frame_is_refused() {
        let mut buffer = Vec::new();
        write_message(&mut buffer, "{}").unwrap();
        assert_eq!(buffer, [2, 0, 0, 0, b'{', b'}']);
        let mut cursor = std::io::Cursor::new(buffer);
        assert_eq!(read_message(&mut cursor).unwrap(), Some(b"{}".to_vec()));
        assert!(read_message(&mut cursor).unwrap().is_none());

        let mut oversized = (LIMIT as u32 + 1).to_le_bytes().to_vec();
        oversized.extend_from_slice(&[0_u8; 4]);
        let mut cursor = std::io::Cursor::new(oversized);
        assert!(read_message(&mut cursor).is_err());

        let mut truncated = 8_u32.to_le_bytes().to_vec();
        truncated.extend_from_slice(&[0_u8; 3]);
        let mut cursor = std::io::Cursor::new(truncated);
        assert!(read_message(&mut cursor).is_err());
    }
}
