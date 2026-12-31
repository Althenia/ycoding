use super::error::Error;
use futures_util::StreamExt;
use ring::digest::{Context, SHA256};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

pub const MODEL_ID: &str = "BAAI/bge-small-en-v1.5";
pub const DIMENSIONS: usize = 384;
const HOST: &str = "https://huggingface.co";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Artifact {
    pub name: &'static str,
    pub remote: &'static str,
    pub sha256: &'static str,
    pub size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    pub repository: &'static str,
    pub revision: &'static str,
    pub artifacts: &'static [Artifact],
}

pub const BGE_SMALL: Pin = Pin {
    repository: "Xenova/bge-small-en-v1.5",
    revision: "ea104dacec62c0de699686887e3f920caeb4f3e3",
    artifacts: &[
        Artifact {
            name: "model.onnx",
            remote: "onnx/model.onnx",
            sha256: "828e1496d7fabb79cfa4dcd84fa38625c0d3d21da474a00f08db0f559940cf35",
            size: 133_093_490,
        },
        Artifact {
            name: "tokenizer.json",
            remote: "tokenizer.json",
            sha256: "d241a60d5e8f04cc1b2b3e9ef7a4921b27bf526d9f6050ab90f9267a1f9e5c66",
            size: 711_396,
        },
        Artifact {
            name: "config.json",
            remote: "config.json",
            sha256: "fa73f90bf92c8cace1fbcb709626306f2bdbc9ea3e5b5f94b440df9b6aa56350",
            size: 683,
        },
        Artifact {
            name: "special_tokens_map.json",
            remote: "special_tokens_map.json",
            sha256: "b6d346be366a7d1d48332dbc9fdf3bf8960b5d879522b7799ddba59e76237ee3",
            size: 125,
        },
        Artifact {
            name: "tokenizer_config.json",
            remote: "tokenizer_config.json",
            sha256: "9261e7d79b44c8195c1cada2b453e55b00aeb81e907a6664974b4d7776172ab3",
            size: 366,
        },
    ],
};

pub const MULTILINGUAL_E5_SMALL: Pin = Pin {
    repository: "intfloat/multilingual-e5-small",
    revision: "614241f622f53c4eeff9890bdc4f31cfecc418b3",
    artifacts: &[
        Artifact {
            name: "model.onnx",
            remote: "onnx/model.onnx",
            sha256: "ca456c06b3a9505ddfd9131408916dd79290368331e7d76bb621f1cba6bc8665",
            size: 470_268_510,
        },
        Artifact {
            name: "tokenizer.json",
            remote: "tokenizer.json",
            sha256: "0b44a9d7b51c3c62626640cda0e2c2f70fdacdc25bbbd68038369d14ebdf4c39",
            size: 17_082_730,
        },
        Artifact {
            name: "config.json",
            remote: "config.json",
            sha256: "69137736cab8b8903a07fe8afaafdda25aac55415a12a55d1bffa9f581abf959",
            size: 655,
        },
        Artifact {
            name: "special_tokens_map.json",
            remote: "special_tokens_map.json",
            sha256: "d05497f1da52c5e09554c0cd874037a083e1dc1b9cfd48034d1c717f1afc07a7",
            size: 167,
        },
        Artifact {
            name: "tokenizer_config.json",
            remote: "tokenizer_config.json",
            sha256: "a1d6bc8734a6f635dc158508bef000f8e2e5a759c7d92f984b2c86e5ff53425b",
            size: 443,
        },
    ],
};

impl Pin {
    fn model_id(&self) -> &'static str {
        if self.repository == MULTILINGUAL_E5_SMALL.repository {
            MULTILINGUAL_E5_SMALL.repository
        } else {
            MODEL_ID
        }
    }

    fn git_blob(&self, name: &str) -> Option<&'static str> {
        if self.repository != MULTILINGUAL_E5_SMALL.repository {
            return None;
        }
        match name {
            "config.json" => Some("60a2a84020f1d74cc53ea9e8c4e91cf4af6c2b68"),
            "special_tokens_map.json" => Some("e0b1d18ecd0ae4ff1d47bd297d910c0cf83e504b"),
            "tokenizer_config.json" => Some("059214673d9d6d2ee319411e2ffec8c024b816d5"),
            _ => None,
        }
    }
}

struct Verification {
    sha256: Context,
    blob: Option<(Context, &'static str)>,
}

impl Verification {
    fn new(pin: &Pin, artifact: &Artifact) -> Self {
        let blob = pin.git_blob(artifact.name).map(|expected| {
            let mut git = Context::new(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY);
            git.update(format!("blob {}\0", artifact.size).as_bytes());
            (git, expected)
        });
        Self {
            sha256: Context::new(&SHA256),
            blob,
        }
    }

    fn update(&mut self, bytes: &[u8]) {
        self.sha256.update(bytes);
        if let Some((blob, _)) = &mut self.blob {
            blob.update(bytes);
        }
    }

    fn matches(self, expected: &str) -> bool {
        hex(self.sha256.finish().as_ref()) == expected
            && self
                .blob
                .is_none_or(|(blob, id)| hex(blob.finish().as_ref()) == id)
    }
}

pub fn directory(root: &Path, pin: &Pin) -> PathBuf {
    profile_directory(root, pin, pin.model_id())
}

pub(super) fn profile_directory(root: &Path, pin: &Pin, model_id: &str) -> PathBuf {
    if model_id == MODEL_ID {
        return root.join("bge-small-en-v1.5").join(pin.revision);
    }
    let id = hex(ring::digest::digest(&SHA256, model_id.as_bytes()).as_ref());
    root.join("profiles").join(id).join(pin.revision)
}

pub(super) fn valid_pin(pin: &Pin) -> bool {
    let component = |name: &str| {
        !name.is_empty()
            && name != "."
            && name != ".."
            && name.len() <= 128
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    };
    for built_in in [BGE_SMALL, MULTILINGUAL_E5_SMALL] {
        if pin.repository == built_in.repository || pin.revision == built_in.revision {
            return *pin == built_in;
        }
    }
    component(pin.revision)
        && pin.repository.split('/').all(component)
        && (1..=32).contains(&pin.artifacts.len())
        && pin.artifacts.iter().enumerate().all(|(index, artifact)| {
            component(artifact.name)
                && artifact.name != ".verified"
                && artifact.remote.split('/').all(component)
                && artifact.size > 0
                && artifact.size <= 512 * 1024 * 1024
                && artifact.sha256.len() == 64
                && artifact.sha256.bytes().all(|c| c.is_ascii_hexdigit())
                && pin.artifacts[..index]
                    .iter()
                    .all(|other| other.name != artifact.name)
        })
        && pin.artifacts.iter().map(|a| a.size).sum::<u64>() <= 512 * 1024 * 1024
}

pub(super) fn model_directory(root: &Path, dir: &Path, create: bool) -> io::Result<()> {
    let relative = dir
        .strip_prefix(root)
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    let mut current = root.to_owned();
    if current.as_os_str().is_empty() {
        current.push(".");
    }
    if create {
        fs::create_dir_all(&current)?;
    }
    if !fs::symlink_metadata(&current)?.is_dir() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        current.push(name);
        if create
            && let Err(error) = fs::create_dir(&current)
            && error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(error);
        }
        if !fs::symlink_metadata(&current)?.is_dir() {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    Ok(())
}

pub(super) fn verified_marker(dir: &Path) -> PathBuf {
    dir.join(".verified")
}

fn open_file(path: &Path, expected: u64) -> io::Result<fs::File> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() != expected {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

pub fn is_marked(dir: &Path, pin: &Pin) -> bool {
    let size = pin.revision.len() as u64;
    let mut marker = Vec::new();
    valid_pin(pin)
        && fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir())
        && open_file(&verified_marker(dir), size)
            .and_then(|file| file.take(size + 1).read_to_end(&mut marker))
            .is_ok()
        && marker == pin.revision.as_bytes()
}

pub fn is_provisioned(dir: &Path, pin: &Pin) -> bool {
    is_marked(dir, pin) && pin.artifacts.iter().all(|a| verified_file(dir, pin, a))
}

pub(super) fn read_artifact(dir: &Path, pin: &Pin, name: &str) -> Result<Vec<u8>, Error> {
    let artifact = pin
        .artifacts
        .iter()
        .find(|a| a.name == name && valid_pin(pin))
        .ok_or_else(|| Error::Model(format!("{name} is not a pinned artifact")))?;
    let file =
        open_file(&dir.join(name), artifact.size).map_err(|e| Error::Model(e.to_string()))?;
    let mut bytes = Vec::with_capacity(artifact.size as usize);
    file.take(artifact.size + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| Error::Model(e.to_string()))?;
    let mut check = Verification::new(pin, artifact);
    check.update(&bytes);
    if bytes.len() as u64 != artifact.size || !check.matches(artifact.sha256) {
        return Err(Error::Model(format!(
            "{name} failed integrity verification"
        )));
    }
    Ok(bytes)
}

pub(super) fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[usize::from(byte >> 4)] as char);
        out.push(HEX[usize::from(byte & 15)] as char);
    }
    out
}

fn staging(dir: &Path, name: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    dir.join(format!(
        ".{name}.{}.{}.part",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn publish_marker(dir: &Path, revision: &str) -> io::Result<()> {
    let path = staging(dir, "verified");
    let mut file = fs::File::create_new(&path)?;
    let result = (|| {
        file.write_all(revision.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&path, verified_marker(dir))
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(path);
        return Err(error);
    }
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

pub async fn provision(root: &Path, pin: &Pin, base: Option<&str>) -> Result<PathBuf, Error> {
    provision_for(root, pin, base, pin.model_id()).await
}

pub(super) async fn provision_for(
    root: &Path,
    pin: &Pin,
    base: Option<&str>,
    model_id: &str,
) -> Result<PathBuf, Error> {
    if !valid_pin(pin) {
        return Err(Error::Provision("invalid model pin".into()));
    }
    let dir = profile_directory(root, pin, model_id);
    let check_dir = dir.clone();
    let check_root = root.to_owned();
    let check_pin = *pin;
    let (marked, valid) = crate::exec::spawn_blocking(move || {
        model_directory(&check_root, &check_dir, true)
            .map_err(|_| Error::Provision("unsafe model directory".into()))?;
        for leaf in std::iter::once(verified_marker(&check_dir))
            .chain(check_pin.artifacts.iter().map(|a| check_dir.join(a.name)))
        {
            match fs::symlink_metadata(leaf) {
                Ok(meta) if meta.is_file() => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                _ => return Err(Error::Provision("unsafe model file".into())),
            }
        }
        let marked = is_marked(&check_dir, &check_pin);
        let valid = check_pin
            .artifacts
            .iter()
            .map(|a| verified_file(&check_dir, &check_pin, a))
            .collect::<Vec<_>>();
        Ok((marked, valid))
    })
    .await
    .map_err(|e| Error::Provision(e.to_string()))??;
    if marked && valid.iter().all(|ok| *ok) {
        return Ok(dir);
    }
    let fail = |e: &dyn std::fmt::Display| Error::Provision(e.to_string());
    let _ = compio::rustls::crypto::ring::default_provider().install_default();
    let client = crate::exec::http_client_builder()
        .use_rustls_default()
        .build()
        .map_err(|e| fail(&e))?;
    let base = base.unwrap_or(HOST);
    for (artifact, already_valid) in pin.artifacts.iter().zip(valid) {
        let target = dir.join(artifact.name);
        let expected_size = artifact.size;
        let expected_sha = artifact.sha256;
        let mut check = Verification::new(pin, artifact);
        if already_valid {
            continue;
        }
        let url = format!(
            "{base}/{}/resolve/{}/{}",
            pin.repository, pin.revision, artifact.remote
        );
        let response = client
            .get(url)
            .map_err(|e| fail(&e))?
            .send()
            .await
            .map_err(|e| fail(&e))?;
        if !response.status().is_success() {
            return Err(Error::Provision(format!(
                "HTTP status {} for {}",
                response.status(),
                artifact.name
            )));
        }
        let mut stream = std::pin::pin!(response.bytes_stream());
        let part = staging(&dir, artifact.name);
        let (chunk_tx, chunk_rx) = async_channel::bounded::<compio::bytes::Bytes>(8);
        let commit = Arc::new(AtomicBool::new(false));
        let writer_commit = commit.clone();
        let writer_part = part;
        let writer_target = target;
        let writer_root = root.to_owned();
        let writer_dir = dir.clone();
        let artifact_name = artifact.name;
        let writer = crate::exec::spawn_blocking(move || -> Result<(), Error> {
            let check_directory = || {
                model_directory(&writer_root, &writer_dir, false)
                    .map_err(|_| Error::Provision("unsafe model directory".into()))
            };
            check_directory()?;
            let mut file =
                fs::File::create_new(&writer_part).map_err(|e| Error::Provision(e.to_string()))?;
            let mut written = 0u64;
            while let Ok(chunk) = chunk_rx.recv_blocking() {
                let bytes: &[u8] = chunk.as_ref();
                written += bytes.len() as u64;
                if written > expected_size {
                    drop(file);
                    let _ = fs::remove_file(&writer_part);
                    return Err(Error::Provision(format!(
                        "{artifact_name} exceeds its pinned size"
                    )));
                }
                check.update(bytes);
                if let Err(error) = file.write_all(bytes) {
                    drop(file);
                    let _ = fs::remove_file(&writer_part);
                    return Err(Error::Provision(error.to_string()));
                }
            }
            if !writer_commit.load(Ordering::Acquire) {
                drop(file);
                let _ = fs::remove_file(&writer_part);
                return Ok(());
            }
            if let Err(error) = file.sync_all() {
                drop(file);
                let _ = fs::remove_file(&writer_part);
                return Err(Error::Provision(error.to_string()));
            }
            drop(file);
            if written != expected_size || !check.matches(expected_sha) {
                let _ = fs::remove_file(&writer_part);
                return Err(Error::Provision(format!(
                    "{artifact_name} failed integrity verification"
                )));
            }
            check_directory()?;
            if let Err(error) = fs::rename(&writer_part, &writer_target) {
                let _ = fs::remove_file(&writer_part);
                return Err(Error::Provision(error.to_string()));
            }
            Ok(())
        });
        let mut stream_error = None;
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(chunk) => {
                    if chunk_tx.send(chunk).await.is_err() {
                        break;
                    }
                }
                Err(error) => {
                    stream_error = Some(fail(&error));
                    break;
                }
            }
        }
        if stream_error.is_none() {
            commit.store(true, Ordering::Release);
        }
        drop(chunk_tx);
        let write_result = writer.await.map_err(|e| fail(&e))?;
        if let Some(error) = stream_error {
            return Err(error);
        }
        write_result?;
    }
    let target = dir.clone();
    let root = root.to_owned();
    let revision = pin.revision;
    crate::exec::spawn_blocking(move || {
        model_directory(&root, &target, false)?;
        publish_marker(&target, revision)
    })
    .await
    .map_err(|e| fail(&e))?
    .map_err(|e| fail(&e))?;
    Ok(dir)
}

fn verified_file(dir: &Path, pin: &Pin, artifact: &Artifact) -> bool {
    let expected = artifact.size;
    let Ok(file) = open_file(&dir.join(artifact.name), expected) else {
        return false;
    };
    let mut file = file.take(expected + 1);
    let mut check = Verification::new(pin, artifact);
    let mut buffer = vec![0u8; (expected as usize).min(1 << 20)];
    let mut size = 0;
    loop {
        let Ok(n) = file.read(&mut buffer) else {
            return false;
        };
        if n == 0 {
            return size == expected && check.matches(artifact.sha256);
        }
        size += n as u64;
        check.update(&buffer[..n]);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(crate) struct Scratch(pub(crate) PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    const HELLO: [Artifact; 2] = [
        Artifact {
            name: "model.onnx",
            remote: "onnx/model.onnx",
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            size: 3,
        },
        Artifact {
            name: "config.json",
            remote: "config.json",
            sha256: "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
            size: 5,
        },
    ];
    pub(crate) const FIXTURE: Pin = Pin {
        repository: "fixture/model",
        revision: "pinned-revision",
        artifacts: &HELLO,
    };

    pub(crate) fn serve(
        files: Vec<(&'static str, &'static [u8])>,
    ) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                let path = line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_owned();
                seen.lock().unwrap().push(path.clone());
                let body = files
                    .iter()
                    .find(|(suffix, _)| path.ends_with(suffix))
                    .map(|(_, body)| *body);
                let response = match body {
                    Some(body) => {
                        let mut bytes = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .into_bytes();
                        bytes.extend_from_slice(body);
                        bytes
                    }
                    None => {
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_vec()
                    }
                };
                let _ = stream.write_all(&response);
            }
        });
        (base, requests)
    }

    pub(crate) fn scratch(name: &str) -> Scratch {
        let path = std::env::temp_dir().join(format!(
            "cue-recall-provision-{name}-{}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Scratch(path)
    }

    #[test]
    fn multilingual_e5_pin_is_complete_and_immutable() {
        let pin = MULTILINGUAL_E5_SMALL;
        assert!(valid_pin(&BGE_SMALL));
        assert!(valid_pin(&pin));
        assert_eq!(pin.repository, "intfloat/multilingual-e5-small");
        assert_eq!(pin.revision, "614241f622f53c4eeff9890bdc4f31cfecc418b3");
        assert_eq!(pin.artifacts.len(), 5);
        let mut manifest = Context::new(&SHA256);
        for artifact in pin.artifacts {
            assert_eq!(artifact.remote.rsplit('/').next(), Some(artifact.name));
            manifest.update(
                format!(
                    "{} {} {}\n",
                    artifact.remote, artifact.size, artifact.sha256
                )
                .as_bytes(),
            );
        }
        assert_eq!(
            hex(manifest.finish().as_ref()),
            "b8fec465154f11fef4768b5ad9af243f99f227c9d705d2e6f8805ba40dbaa484"
        );
        assert_eq!(
            pin.artifacts.iter().map(|a| a.size).sum::<u64>(),
            487_352_505
        );
        for (pin, other) in [(pin, BGE_SMALL), (BGE_SMALL, pin)] {
            assert!(!valid_pin(&Pin {
                revision: other.revision,
                ..pin
            }));
            assert!(!valid_pin(&Pin {
                repository: other.repository,
                ..pin
            }));
            assert!(!valid_pin(&Pin {
                artifacts: other.artifacts,
                ..pin
            }));
            assert!(!valid_pin(&Pin {
                artifacts: &pin.artifacts[..4],
                ..pin
            }));
        }
    }

    #[compio::test]
    async fn provision_downloads_only_the_pinned_revision_verifies_and_is_idempotent() {
        let (base, requests) = serve(vec![("onnx/model.onnx", b"abc"), ("config.json", b"hello")]);
        let root = scratch("install");
        let dir = provision(&root.0, &FIXTURE, Some(&base)).await.unwrap();
        assert_eq!(dir, directory(&root.0, &FIXTURE));
        assert_eq!(fs::read(dir.join("model.onnx")).unwrap(), b"abc");
        assert_eq!(fs::read(dir.join("config.json")).unwrap(), b"hello");
        assert_eq!(
            fs::read_to_string(dir.join(".verified")).unwrap(),
            "pinned-revision"
        );
        assert!(is_provisioned(&dir, &FIXTURE));
        let mut names = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, [".verified", "config.json", "model.onnx"]);
        let first = requests.lock().unwrap().clone();
        assert_eq!(
            first,
            [
                "/fixture/model/resolve/pinned-revision/onnx/model.onnx",
                "/fixture/model/resolve/pinned-revision/config.json"
            ]
        );
        provision(&root.0, &FIXTURE, Some(&base)).await.unwrap();
        assert_eq!(requests.lock().unwrap().clone(), first);
    }

    #[compio::test]
    async fn provision_refuses_a_mismatching_file_without_installing_it() {
        let (base, _) = serve(vec![("onnx/model.onnx", b"xyz"), ("config.json", b"hello")]);
        let root = scratch("mismatch");
        let error = provision(&root.0, &FIXTURE, Some(&base)).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "model provisioning failed: model.onnx failed integrity verification"
        );
        let dir = directory(&root.0, &FIXTURE);
        assert!(!dir.join("model.onnx").exists());
        assert!(!dir.join("model.onnx.part").exists());
        assert!(!dir.join(".verified").exists());
        assert!(!is_provisioned(&dir, &FIXTURE));
    }

    #[compio::test]
    async fn provision_refuses_an_oversized_file_without_installing_it() {
        let (base, _) = serve(vec![
            ("onnx/model.onnx", b"abcd"),
            ("config.json", b"hello"),
        ]);
        let root = scratch("oversize");
        let error = provision(&root.0, &FIXTURE, Some(&base)).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "model provisioning failed: model.onnx exceeds its pinned size"
        );
        assert!(!directory(&root.0, &FIXTURE).join("model.onnx").exists());
    }

    #[cfg(unix)]
    #[compio::test]
    async fn model_install_rejects_redirected_profile_ancestors_before_creating_directories() {
        let root = scratch("linked-profile-parent");
        let models = root.0.join("models");
        let outside = root.0.join("disallowed");
        fs::create_dir(&models).unwrap();
        fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, models.join("profiles")).unwrap();
        let result = provision(&models, &MULTILINGUAL_E5_SMALL, Some("")).await;
        assert!(result.is_err());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        assert!(models.join("profiles").is_symlink());
    }

    #[test]
    fn audit_regression_same_size_tampering_invalidates_provisioned_artifact() {
        const ARTIFACTS: [Artifact; 1] = [Artifact {
            name: "model.onnx",
            remote: "model.onnx",
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            size: 3,
        }];
        let pin = Pin {
            repository: "fixture",
            revision: "one",
            artifacts: &ARTIFACTS,
        };
        let path =
            std::env::temp_dir().join(format!("cue-recall-audit-integrity-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let dir = Scratch(path);
        fs::write(dir.0.join("model.onnx"), b"abc").unwrap();
        fs::write(dir.0.join(".verified"), pin.revision).unwrap();
        assert!(is_provisioned(&dir.0, &pin));
        fs::write(dir.0.join("model.onnx"), b"xyz").unwrap();
        assert!(!is_provisioned(&dir.0, &pin));
    }

    #[test]
    fn audit_regression_model_loader_rejects_changed_or_unpinned_bytes() {
        const ARTIFACTS: [Artifact; 1] = [Artifact {
            name: "model.onnx",
            remote: "model.onnx",
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            size: 3,
        }];
        let pin = Pin {
            repository: "fixture",
            revision: "one",
            artifacts: &ARTIFACTS,
        };
        let path =
            std::env::temp_dir().join(format!("cue-recall-audit-load-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let dir = Scratch(path);
        fs::write(dir.0.join("model.onnx"), b"abc").unwrap();
        fs::write(dir.0.join(".verified"), pin.revision).unwrap();
        assert!(is_provisioned(&dir.0, &pin));
        assert_eq!(read_artifact(&dir.0, &pin, "model.onnx").unwrap(), b"abc");
        fs::write(dir.0.join("model.onnx"), b"xyz").unwrap();
        assert!(read_artifact(&dir.0, &pin, "model.onnx").is_err());
        fs::write(dir.0.join("model.onnx"), b"ab").unwrap();
        assert!(read_artifact(&dir.0, &pin, "model.onnx").is_err());
        fs::remove_file(dir.0.join("model.onnx")).unwrap();
        assert!(read_artifact(&dir.0, &pin, "model.onnx").is_err());
        fs::write(dir.0.join("unpinned"), b"abc").unwrap();
        assert!(read_artifact(&dir.0, &pin, "unpinned").is_err());
    }
}
