use super::error::Error;
use futures_util::StreamExt;
use ring::digest::{Context, SHA256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub const MODEL_ID: &str = "BAAI/bge-small-en-v1.5";
pub const DIMENSIONS: usize = 384;
const HOST: &str = "https://huggingface.co";

#[derive(Clone, Copy, Debug)]
pub struct Artifact {
    pub name: &'static str,
    pub remote: &'static str,
    pub sha256: &'static str,
    pub size: u64,
}

#[derive(Clone, Copy, Debug)]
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

pub fn directory(root: &Path, pin: &Pin) -> PathBuf {
    root.join("bge-small-en-v1.5").join(pin.revision)
}

fn verified_marker(dir: &Path) -> PathBuf {
    dir.join(".verified")
}

pub fn is_marked(dir: &Path, pin: &Pin) -> bool {
    fs::read_to_string(verified_marker(dir)).is_ok_and(|revision| revision == pin.revision)
}

pub fn is_provisioned(dir: &Path, pin: &Pin) -> bool {
    is_marked(dir, pin)
        && pin.artifacts.iter().all(|a| {
            let path = dir.join(a.name);
            fs::metadata(&path).is_ok_and(|m| m.len() == a.size)
                && hash_file(&path).is_ok_and(|hash| hash == a.sha256)
        })
}

pub(super) fn read_artifact(dir: &Path, pin: &Pin, name: &str) -> Result<Vec<u8>, Error> {
    let artifact = pin
        .artifacts
        .iter()
        .find(|artifact| artifact.name == name)
        .ok_or_else(|| Error::Model(format!("{name} is not a pinned artifact")))?;
    let bytes = fs::read(dir.join(name)).map_err(|e| Error::Model(e.to_string()))?;
    if bytes.len() as u64 != artifact.size
        || hex(ring::digest::digest(&SHA256, &bytes).as_ref()) != artifact.sha256
    {
        return Err(Error::Model(format!(
            "{name} failed integrity verification"
        )));
    }
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub async fn provision(root: &Path, pin: &Pin, base: Option<&str>) -> Result<PathBuf, Error> {
    let dir = directory(root, pin);
    let check_dir = dir.clone();
    let check_pin = *pin;
    let provisioned = crate::exec::spawn_blocking(move || is_provisioned(&check_dir, &check_pin))
        .await
        .map_err(|e| Error::Provision(e.to_string()))?;
    if provisioned {
        return Ok(dir);
    }
    let fail = |e: &dyn std::fmt::Display| Error::Provision(e.to_string());
    crate::exec::fs::create_dir_all(&dir)
        .await
        .map_err(|e| fail(&e))?;
    let _ = compio::rustls::crypto::ring::default_provider().install_default();
    let client = crate::exec::http_client_builder()
        .use_rustls_default()
        .build()
        .map_err(|e| fail(&e))?;
    let base = base.unwrap_or(HOST);
    for artifact in pin.artifacts {
        let target = dir.join(artifact.name);
        let check_target = target.clone();
        let expected_size = artifact.size;
        let expected_sha = artifact.sha256;
        let already_valid = crate::exec::spawn_blocking(move || {
            fs::metadata(&check_target).is_ok_and(|m| m.len() == expected_size)
                && hash_file(&check_target).is_ok_and(|h| h == expected_sha)
        })
        .await
        .map_err(|e| fail(&e))?;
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
        let part = dir.join(format!("{}.part", artifact.name));
        let (chunk_tx, chunk_rx) = async_channel::bounded::<compio::bytes::Bytes>(8);
        let commit = Arc::new(AtomicBool::new(false));
        let writer_commit = commit.clone();
        let writer_part = part.clone();
        let writer_target = target.clone();
        let artifact_name = artifact.name;
        let writer = crate::exec::spawn_blocking(move || -> Result<(), Error> {
            let mut file =
                fs::File::create(&writer_part).map_err(|e| Error::Provision(e.to_string()))?;
            let mut context = Context::new(&SHA256);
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
                context.update(bytes);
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
            if written != expected_size || hex(context.finish().as_ref()) != expected_sha {
                let _ = fs::remove_file(&writer_part);
                return Err(Error::Provision(format!(
                    "{artifact_name} failed integrity verification"
                )));
            }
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
            let _ = crate::exec::fs::remove_file(&part).await;
            return Err(error);
        }
        write_result?;
    }
    crate::exec::fs::write(verified_marker(&dir), pin.revision)
        .await
        .map_err(|e| fail(&e))?;
    Ok(dir)
}

fn hash_file(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let mut context = Context::new(&SHA256);
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok(hex(context.finish().as_ref()));
        }
        context.update(&buffer[..n]);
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
