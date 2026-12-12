use ring::digest::{SHA256, digest};
use serde_json::{Map, Value};
use std::{collections::BTreeSet, fs::File, io::Read, path::Path};

const MAX_BYTES: u64 = 32 * 1024;
const MAX_ROUTES: usize = 12;
const MAX_LINES: usize = 16;
const MAX_LINE_BYTES: usize = 512;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Unsupported,
    Integrity,
    Invalid,
    Unavailable,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Manifest {
    pub id: String,
    pub routes: Vec<Route>,
    pub slots: Vec<SlotText>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Route {
    pub name: String,
    pub title: String,
    pub lines: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Slot {
    AppBottom,
    HomeBottom,
    SidebarContent,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SlotText {
    pub name: Slot,
    pub lines: Vec<String>,
}

impl Manifest {
    /// Load only a successful, locally resolved frontend package descriptor.
    pub(crate) fn load(
        allowed_cache_packages: &Path,
        root: &Path,
        entrypoint: &str,
        sha256: &str,
    ) -> Result<Self, Error> {
        if !allowed_cache_packages.is_absolute()
            || !root.is_absolute()
            || entrypoint.len() > 1024
            || entrypoint.contains('\\')
            || entrypoint
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
            || entrypoint.contains(':')
            || sha256.len() != 64
            || !sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Error::Integrity);
        }
        if Path::new(entrypoint)
            .extension()
            .and_then(|ext| ext.to_str())
            != Some("json")
        {
            return Err(Error::Unsupported);
        }
        let cache = allowed_cache_packages
            .canonicalize()
            .map_err(|_| Error::Unavailable)?;
        let canonical_root = root.canonicalize().map_err(|_| Error::Unavailable)?;
        let package = canonical_root
            .strip_prefix(&cache)
            .map_err(|_| Error::Integrity)?;
        if root != canonical_root.as_path() || package.as_os_str().is_empty() {
            return Err(Error::Integrity);
        }
        let file = open_entry(&cache, &package.join(entrypoint))?;
        let info = file.metadata().map_err(|_| Error::Unavailable)?;
        if !info.is_file() || info.len() > MAX_BYTES {
            return Err(Error::Invalid);
        }
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Unavailable)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(Error::Invalid);
        }
        if sha256_hex(&bytes) != sha256 {
            return Err(Error::Integrity);
        }
        Self::parse(&bytes)
    }

    fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let value: Value = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
        let top = object(&value, &["version", "id", "routes", "slots"])?;
        if top.get("version").and_then(Value::as_u64) != Some(1) {
            return Err(Error::Unsupported);
        }
        let id = identifier(top.get("id"))?;
        let mut names = BTreeSet::new();
        let routes = items(top.get("routes"), MAX_ROUTES)?
            .iter()
            .map(|item| {
                let item = object(item, &["name", "title", "lines"])?;
                let name = identifier(item.get("name"))?;
                if !names.insert(name.clone()) {
                    return Err(Error::Invalid);
                }
                Ok(Route {
                    name,
                    title: text(item.get("title"), 80)?,
                    lines: lines(item.get("lines"))?,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut occupied = BTreeSet::new();
        let slots = items(top.get("slots"), 3)?
            .iter()
            .map(|item| {
                let item = object(item, &["name", "lines"])?;
                let name = match item.get("name").and_then(Value::as_str) {
                    Some("app.bottom") => Slot::AppBottom,
                    Some("home.bottom") => Slot::HomeBottom,
                    Some("sidebar.content") => Slot::SidebarContent,
                    _ => return Err(Error::Unsupported),
                };
                if !occupied.insert(name) {
                    return Err(Error::Invalid);
                }
                Ok(SlotText {
                    name,
                    lines: lines(item.get("lines"))?,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        if routes.is_empty() && slots.is_empty() {
            return Err(Error::Invalid);
        }
        Ok(Self { id, routes, slots })
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    digest(&SHA256, bytes)
        .as_ref()
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

#[cfg(unix)]
fn open_entry(cache: &Path, relative: &Path) -> Result<File, Error> {
    use std::{
        ffi::CString,
        fs::OpenOptions,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::{ffi::OsStrExt, fs::OpenOptionsExt},
        },
        path::Component,
    };
    let no_follow = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let mut directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(cache)
        .map_err(|_| Error::Unavailable)?;
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            return Err(Error::Integrity);
        };
        let name = CString::new(name.as_bytes()).map_err(|_| Error::Integrity)?;
        let last = components.peek().is_none();
        let flags = no_follow
            | if last {
                libc::O_NONBLOCK
            } else {
                libc::O_DIRECTORY
            };
        // Every path lookup is relative to its already-open parent and forbids symlinks.
        let fd = unsafe { libc::openat(directory.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(match std::io::Error::last_os_error().raw_os_error() {
                Some(libc::ELOOP | libc::ENOTDIR) => Error::Integrity,
                _ => Error::Unavailable,
            });
        }
        // A successful openat returns one owned descriptor.
        let opened = unsafe { File::from_raw_fd(fd) };
        if last {
            return Ok(opened);
        }
        directory = opened;
    }
    Err(Error::Integrity)
}

#[cfg(not(unix))]
fn open_entry(_cache: &Path, _relative: &Path) -> Result<File, Error> {
    Err(Error::Unsupported)
}

fn object<'a>(value: &'a Value, keys: &[&str]) -> Result<&'a Map<String, Value>, Error> {
    value
        .as_object()
        .filter(|object| object.keys().all(|key| keys.contains(&key.as_str())))
        .ok_or(Error::Invalid)
}

fn items(value: Option<&Value>, max: usize) -> Result<&[Value], Error> {
    match value {
        None => Ok(&[]),
        Some(Value::Array(items)) if items.len() <= max => Ok(items),
        _ => Err(Error::Invalid),
    }
}

fn identifier(value: Option<&Value>) -> Result<String, Error> {
    let value = value.and_then(Value::as_str).ok_or(Error::Invalid)?;
    if value.len() > 64
        || !value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(Error::Invalid);
    }
    Ok(value.to_owned())
}

fn text(value: Option<&Value>, max: usize) -> Result<String, Error> {
    let value = value.and_then(Value::as_str).ok_or(Error::Invalid)?;
    if value.is_empty() || value.len() > max || value.chars().any(|ch| {
        ch.is_control() || matches!(ch, '\u{061C}' | '\u{200E}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
    }) {
        return Err(Error::Invalid);
    }
    Ok(value.to_owned())
}

fn lines(value: Option<&Value>) -> Result<Vec<String>, Error> {
    let values = items(value, MAX_LINES)?;
    if values.is_empty() {
        return Err(Error::Invalid);
    }
    values
        .iter()
        .map(|value| text(Some(value), MAX_LINE_BYTES))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::{fs, path::PathBuf};

    const FIXTURE: &[u8] = br#"{
      "version": 1,
      "id": "fixture.startup",
      "routes": [
        {"name":"startup","title":"Fixture extension","lines":["Fixture extension page"]}
      ],
      "slots": [
        {"name":"app.bottom","lines":["Fixture status"]}
      ]
    }"#;

    #[cfg(unix)]
    struct Fixture {
        directory: PathBuf,
        cache: PathBuf,
        root: PathBuf,
    }

    #[cfg(unix)]
    impl Fixture {
        fn create() -> Self {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let directory = std::env::temp_dir().join(format!(
                "ycoding-frontend-manifest-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&directory).unwrap();
            let directory = directory.canonicalize().unwrap();
            let cache = directory.join("packages");
            let root = cache.join("fixture@1.0.0/node_modules/fixture");
            fs::create_dir_all(&root).unwrap();
            fs::write(root.join("tui.json"), FIXTURE).unwrap();
            Self {
                directory,
                cache,
                root,
            }
        }
    }

    #[cfg(unix)]
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.directory);
        }
    }

    #[cfg(unix)]
    #[test]
    fn verified_json_projects_the_observed_bun_fixture_route_as_plain_text() {
        let fixture = Fixture::create();
        let manifest = Manifest::load(
            &fixture.cache,
            &fixture.root,
            "tui.json",
            &sha256_hex(FIXTURE),
        )
        .unwrap();
        assert_eq!(manifest.id, "fixture.startup");
        assert_eq!(manifest.routes[0].name, "startup");
        assert_eq!(manifest.routes[0].lines, ["Fixture extension page"]);
        assert_eq!(manifest.slots[0].name, Slot::AppBottom);
        assert_eq!(manifest.slots[0].lines, ["Fixture status"]);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_wrong_digests_foreign_paths_executable_types_and_oversized_files() {
        let fixture = Fixture::create();
        let sha = sha256_hex(FIXTURE);
        assert_eq!(
            Manifest::load(&fixture.cache, &fixture.root, "tui.json", &"0".repeat(64)),
            Err(Error::Integrity)
        );
        assert_eq!(
            Manifest::load(&fixture.cache, &fixture.directory, "tui.json", &sha),
            Err(Error::Integrity)
        );
        assert_eq!(
            Manifest::load(&fixture.cache, &fixture.root, "../tui.json", &sha),
            Err(Error::Integrity)
        );
        assert_eq!(
            Manifest::load(&fixture.cache, &fixture.root, "tui.tsx", &sha),
            Err(Error::Unsupported)
        );

        let oversize = vec![b' '; MAX_BYTES as usize + 1];
        fs::write(fixture.root.join("tui.json"), &oversize).unwrap();
        assert_eq!(
            Manifest::load(
                &fixture.cache,
                &fixture.root,
                "tui.json",
                &sha256_hex(&oversize)
            ),
            Err(Error::Invalid)
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_even_with_verified_target_digest() {
        let fixture = Fixture::create();
        std::os::unix::fs::symlink("tui.json", fixture.root.join("alias.json")).unwrap();
        assert_eq!(
            Manifest::load(
                &fixture.cache,
                &fixture.root,
                "alias.json",
                &sha256_hex(FIXTURE)
            ),
            Err(Error::Integrity)
        );
    }

    #[test]
    fn rejects_duplicate_routes_controls_unknown_hooks_and_unowned_slots() {
        let mut fixture: Value = serde_json::from_slice(FIXTURE).unwrap();
        let routes = fixture["routes"].as_array_mut().unwrap();
        routes.push(routes[0].clone());
        assert_eq!(
            Manifest::parse(fixture.to_string().as_bytes()),
            Err(Error::Invalid)
        );
        fixture["routes"].as_array_mut().unwrap().pop();
        fixture["routes"][0]["lines"][0] = Value::String("\x1b[2J".into());
        assert_eq!(
            Manifest::parse(fixture.to_string().as_bytes()),
            Err(Error::Invalid)
        );
        fixture["routes"][0]["lines"][0] = Value::String("Fixture extension page".into());
        fixture["slots"][0]["name"] = Value::String("session.composer.top".into());
        assert_eq!(
            Manifest::parse(fixture.to_string().as_bytes()),
            Err(Error::Unsupported)
        );
        fixture["setup"] = Value::String("unknown hook".into());
        assert_eq!(
            Manifest::parse(fixture.to_string().as_bytes()),
            Err(Error::Invalid)
        );
    }
}
