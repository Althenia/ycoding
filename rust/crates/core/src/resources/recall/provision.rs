use super::error::Error;
use ring::digest::{Context, SHA256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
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

pub fn is_provisioned(dir: &Path, pin: &Pin) -> bool {
    fs::read_to_string(verified_marker(dir)).is_ok_and(|revision| revision == pin.revision)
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
    if is_provisioned(&dir, pin) {
        return Ok(dir);
    }
    let fail = |e: &dyn std::fmt::Display| Error::Provision(e.to_string());
    fs::create_dir_all(&dir).map_err(|e| fail(&e))?;
    let client = reqwest::Client::builder().build().map_err(|e| fail(&e))?;
    let base = base.unwrap_or(HOST);
    for artifact in pin.artifacts {
        let target = dir.join(artifact.name);
        if fs::metadata(&target).is_ok_and(|m| m.len() == artifact.size)
            && hash_file(&target).is_ok_and(|h| h == artifact.sha256)
        {
            continue;
        }
        let url = format!(
            "{base}/{}/resolve/{}/{}",
            pin.repository, pin.revision, artifact.remote
        );
        let mut response = client
            .get(url)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| fail(&e))?;
        let part = dir.join(format!("{}.part", artifact.name));
        let mut file = fs::File::create(&part).map_err(|e| fail(&e))?;
        let mut context = Context::new(&SHA256);
        let mut written = 0u64;
        while let Some(chunk) = response.chunk().await.map_err(|e| fail(&e))? {
            written += chunk.len() as u64;
            if written > artifact.size {
                let _ = fs::remove_file(&part);
                return Err(Error::Provision(format!(
                    "{} exceeds its pinned size",
                    artifact.name
                )));
            }
            context.update(&chunk);
            file.write_all(&chunk).map_err(|e| fail(&e))?;
        }
        file.sync_all().map_err(|e| fail(&e))?;
        if written != artifact.size || hex(context.finish().as_ref()) != artifact.sha256 {
            let _ = fs::remove_file(&part);
            return Err(Error::Provision(format!(
                "{} failed integrity verification",
                artifact.name
            )));
        }
        fs::rename(&part, &target).map_err(|e| fail(&e))?;
    }
    fs::write(verified_marker(&dir), pin.revision).map_err(|e| fail(&e))?;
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
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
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
