use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use imp::Dir;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Step {
    Open,
    Create,
    Copy,
    Link,
    Checked,
    Linked,
    Clean,
}

type Replacement = Option<Box<dyn Read>>;

#[derive(Default)]
pub(super) struct Outcome {
    pub placed: Vec<PathBuf>,
    pub kept: Vec<(PathBuf, PathBuf)>,
    pub strays: BTreeSet<PathBuf>,
    pub missed: Vec<(PathBuf, String)>,
}

struct Listed {
    relative: PathBuf,
    identity: (u64, u64),
    size: u64,
}

const CHANGED_SOURCE: &str = "the archived file was replaced or changed since it was listed";
const CHANGED_PARTIAL: &str = "the private copy was replaced before it was linked";
const NOT_THERE: &str =
    "another file is at the path, or a folder on the way was replaced; nothing there was changed";

struct Private {
    path: PathBuf,
    name: OsString,
    dir: Dir,
}

struct Restoring {
    harness: PathBuf,
    root: Dir,
    source: Dir,
    target: PathBuf,
    private: Option<Private>,
    outcome: Outcome,
}

pub(super) fn copy_missing(
    harness: &Path,
    archive: &str,
    target: &str,
    step: &mut impl FnMut(Step) -> Replacement,
) -> io::Result<Outcome> {
    let Some(root) = Dir::root(harness)? else {
        return Ok(Outcome::default());
    };
    let Some(source) = root.existing(OsStr::new(archive))? else {
        return Ok(Outcome::default());
    };
    let mut files = Vec::new();
    source.files(Path::new(""), &mut files)?;
    files.sort_by(|left, right| left.relative.cmp(&right.relative));
    let mut restoring = Restoring {
        harness: harness.to_path_buf(),
        root,
        source,
        target: PathBuf::from(target),
        private: None,
        outcome: Outcome::default(),
    };
    let placed = files
        .into_iter()
        .try_for_each(|listed| restoring.place(listed, step));
    if let Some(private) = &restoring.private {
        restoring.root.remove_folder(&private.name, &private.dir);
    }
    placed.map(|()| restoring.outcome)
}

impl Restoring {
    fn place(
        &mut self,
        listed: Listed,
        step: &mut impl FnMut(Step) -> Replacement,
    ) -> io::Result<()> {
        let relative = listed.relative.clone();
        let destination = self.target.join(&relative);
        let Some(name) = destination.file_name() else {
            return Ok(());
        };
        let mut path = self.harness.clone();
        let mut parent = None;
        for part in destination.parent().into_iter().flat_map(Path::iter) {
            path.push(part);
            step(Step::Open);
            match parent.as_ref().unwrap_or(&self.root).child(part)? {
                Some(child) => parent = Some(child),
                None => {
                    self.outcome.kept.push((relative, path));
                    return Ok(());
                }
            }
        }
        let parent = parent.as_ref().unwrap_or(&self.root);
        path.push(name);
        if parent.holds(name)? {
            self.outcome.kept.push((relative, path));
            return Ok(());
        }
        let Some(file) = reopen(&self.source, &listed)? else {
            self.outcome.missed.push((path, CHANGED_SOURCE.into()));
            return Ok(());
        };
        if self.private.is_none() {
            self.private = Some(create_private(&self.harness, &self.root)?);
        }
        let Some(private) = &self.private else {
            return Ok(());
        };
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let partial = OsString::from(format!("partial-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
        step(Step::Create);
        let mut output = private.dir.create(&partial)?;
        let created = imp::identity(&output)?;
        let linked = fill(file, &mut output, step).and_then(|bytes| {
            step(Step::Link);
            if !private.dir.matches(&partial, created, &bytes)? {
                return Ok((None, bytes));
            }
            step(Step::Checked);
            let linked = private.dir.link(&partial, parent, name)?;
            Ok((Some(linked), bytes))
        });
        step(Step::Linked);
        let settled = linked.map(|(linked, bytes)| match linked {
            None => self
                .outcome
                .missed
                .push((path.clone(), CHANGED_PARTIAL.into())),
            Some(false) => self.outcome.kept.push((relative.clone(), path.clone())),
            Some(true) => match resolves(&self.harness, &destination, created, &bytes) {
                Ok(true) => self.outcome.placed.push(relative.clone()),
                Ok(false) => self.outcome.missed.push((path.clone(), NOT_THERE.into())),
                Err(error) => self.outcome.missed.push((path.clone(), error.to_string())),
            },
        });
        drop(output);
        step(Step::Clean);
        if !private.dir.remove_created(&partial, created)? {
            self.outcome.strays.insert(private.path.join(&partial));
        }
        settled
    }
}

fn reopen(source: &Dir, listed: &Listed) -> io::Result<Option<std::fs::File>> {
    let mut parts: Vec<_> = listed.relative.iter().collect();
    let Some(name) = parts.pop() else {
        return Ok(None);
    };
    let mut folder = None;
    for part in parts {
        match folder.as_ref().unwrap_or(source).existing(part) {
            Ok(Some(child)) => folder = Some(child),
            Ok(None) => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => return Ok(None),
            Err(error) => return Err(error),
        }
    }
    let Some(file) = folder.as_ref().unwrap_or(source).file(name)? else {
        return Ok(None);
    };
    let metadata = file.metadata()?;
    let unchanged = metadata.is_file()
        && metadata.len() == listed.size
        && imp::identity(&file)? == listed.identity;
    Ok(unchanged.then_some(file))
}

fn resolves(
    harness: &Path,
    destination: &Path,
    created: (u64, u64),
    bytes: &[u8],
) -> io::Result<bool> {
    let mut parts: Vec<_> = destination.iter().collect();
    let (Some(name), Some(root)) = (parts.pop(), Dir::root(harness)?) else {
        return Ok(false);
    };
    let mut folder = root;
    for part in parts {
        match folder.existing(part)? {
            Some(child) => folder = child,
            None => return Ok(false),
        }
    }
    folder.matches(name, created, bytes)
}

fn fill(
    file: std::fs::File,
    output: &mut std::fs::File,
    step: &mut impl FnMut(Step) -> Replacement,
) -> io::Result<Vec<u8>> {
    let permissions = file.metadata()?.permissions();
    let mut input = step(Step::Copy).unwrap_or_else(|| Box::new(file));
    let mut bytes = Vec::new();
    input.read_to_end(&mut bytes)?;
    output.write_all(&bytes)?;
    output.set_permissions(permissions)?;
    output.sync_all()?;
    Ok(bytes)
}

fn create_private(harness: &Path, root: &Dir) -> io::Result<Private> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let name = OsString::from(format!(
            ".restore-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match root.create_folder(&name) {
            Ok(dir) => {
                dir.require_links()?;
                return Ok(Private {
                    path: harness.join(&name),
                    name,
                    dir,
                });
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
}

fn not_a_folder(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{} is not a plain folder", path.display()),
    )
}

#[cfg(unix)]
mod imp {
    use super::{Listed, not_a_folder};
    use crate::resources::{
        memory::format::sha256,
        staging::unix::{DIR, Entries, FLAGS, open_at},
    };
    use std::{
        ffi::{CString, OsStr},
        fs,
        io::{self, Read},
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::{
                ffi::OsStrExt,
                fs::{MetadataExt, OpenOptionsExt},
            },
        },
        path::Path,
    };

    pub(super) struct Dir(fs::File);

    fn c(name: &OsStr) -> io::Result<CString> {
        Ok(CString::new(name.as_bytes())?)
    }

    fn redirected(error: &io::Error) -> bool {
        matches!(error.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR))
    }

    fn checked(result: i32) -> io::Result<()> {
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn identity(file: &fs::File) -> io::Result<(u64, u64)> {
        let metadata = file.metadata()?;
        Ok((metadata.dev(), metadata.ino()))
    }

    impl Dir {
        pub(super) fn root(path: &Path) -> io::Result<Option<Self>> {
            match fs::OpenOptions::new()
                .read(true)
                .custom_flags(DIR)
                .open(path)
            {
                Ok(file) => Ok(Some(Self(file))),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) if redirected(&error) => Err(not_a_folder(path)),
                Err(error) => Err(error),
            }
        }

        fn open(&self, name: &OsStr, flags: i32) -> io::Result<fs::File> {
            open_at(self.0.as_raw_fd(), &c(name)?, flags)
        }

        pub(super) fn existing(&self, name: &OsStr) -> io::Result<Option<Self>> {
            match self.open(name, DIR) {
                Ok(file) => Ok(Some(Self(file))),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) if redirected(&error) => Err(not_a_folder(Path::new(name))),
                Err(error) => Err(error),
            }
        }

        fn make(&self, name: &OsStr, mode: libc::mode_t) -> io::Result<()> {
            let name = c(name)?;
            checked(unsafe { libc::mkdirat(self.0.as_raw_fd(), name.as_ptr(), mode) })
        }

        pub(super) fn child(&self, name: &OsStr) -> io::Result<Option<Self>> {
            match self.make(name, 0o777) {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
                _ => {}
            }
            match self.open(name, DIR) {
                Ok(file) => Ok(Some(Self(file))),
                Err(error) if redirected(&error) => Ok(None),
                Err(error) => Err(error),
            }
        }

        pub(super) fn file(&self, name: &OsStr) -> io::Result<Option<fs::File>> {
            match self.open(name, FLAGS) {
                Ok(file) => Ok(Some(file)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) if redirected(&error) => Ok(None),
                Err(error) => Err(error),
            }
        }

        pub(super) fn files(&self, prefix: &Path, found: &mut Vec<Listed>) -> io::Result<()> {
            let mut entries = Entries::new(self.open(OsStr::new("."), DIR)?)?;
            let mut names = Vec::new();
            while let Some(name) = entries.next() {
                if !matches!(name.to_bytes(), b"." | b"..") {
                    names.push(OsStr::from_bytes(name.to_bytes()).to_owned());
                }
            }
            drop(entries);
            for name in names {
                let file = match self.open(&name, FLAGS) {
                    Ok(file) => file,
                    Err(error) if redirected(&error) => continue,
                    Err(error) => return Err(error),
                };
                let metadata = file.metadata()?;
                if metadata.is_dir() {
                    Self(file).files(&prefix.join(&name), found)?;
                } else if metadata.is_file() {
                    found.push(Listed {
                        relative: prefix.join(&name),
                        identity: identity(&file)?,
                        size: metadata.len(),
                    });
                }
            }
            Ok(())
        }

        pub(super) fn holds(&self, name: &OsStr) -> io::Result<bool> {
            match self.open(name, FLAGS) {
                Ok(_) => Ok(true),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(_) => Ok(true),
            }
        }

        pub(super) fn matches(
            &self,
            name: &OsStr,
            created: (u64, u64),
            bytes: &[u8],
        ) -> io::Result<bool> {
            let Some(mut file) = self.file(name)? else {
                return Ok(false);
            };
            if identity(&file)? != created {
                return Ok(false);
            }
            let mut found = Vec::new();
            file.read_to_end(&mut found)?;
            Ok(sha256(found) == sha256(bytes))
        }

        pub(super) fn create_folder(&self, name: &OsStr) -> io::Result<Self> {
            self.make(name, 0o700)?;
            Ok(Self(self.open(name, DIR)?))
        }

        pub(super) fn require_links(&self) -> io::Result<()> {
            Ok(())
        }

        pub(super) fn create(&self, name: &OsStr) -> io::Result<fs::File> {
            let name = c(name)?;
            let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | FLAGS;
            let fd = unsafe {
                libc::openat(
                    self.0.as_raw_fd(),
                    name.as_ptr(),
                    flags,
                    0o600 as libc::c_uint,
                )
            };
            checked(fd)?;
            Ok(unsafe { fs::File::from_raw_fd(fd) })
        }

        pub(super) fn link(&self, name: &OsStr, to: &Self, target: &OsStr) -> io::Result<bool> {
            let (name, target) = (c(name)?, c(target)?);
            match checked(unsafe {
                libc::linkat(
                    self.0.as_raw_fd(),
                    name.as_ptr(),
                    to.0.as_raw_fd(),
                    target.as_ptr(),
                    0,
                )
            }) {
                Ok(()) => Ok(true),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
                Err(error) => Err(error),
            }
        }

        fn unlink(&self, name: &OsStr, flags: i32) -> io::Result<()> {
            let name = c(name)?;
            checked(unsafe { libc::unlinkat(self.0.as_raw_fd(), name.as_ptr(), flags) })
        }

        pub(super) fn remove_created(&self, name: &OsStr, created: (u64, u64)) -> io::Result<bool> {
            match self.open(name, FLAGS) {
                Ok(file) if identity(&file)? == created => {
                    self.unlink(name, 0)?;
                    Ok(true)
                }
                _ => Ok(false),
            }
        }

        pub(super) fn remove_folder(&self, name: &OsStr, held: &Self) {
            let same = self
                .open(name, DIR)
                .and_then(|current| Ok(identity(&current)? == identity(&held.0)?));
            if same.unwrap_or(false) {
                let _ = self.unlink(name, libc::AT_REMOVEDIR);
            }
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::{Listed, not_a_folder};
    use crate::resources::memory::format::sha256;
    use std::{
        ffi::OsStr,
        fs,
        io::{self, Read},
        os::windows::io::AsRawHandle,
        path::{Path, PathBuf},
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };

    pub(super) struct Dir(PathBuf);

    pub(super) fn identity(file: &fs::File) -> io::Result<(u64, u64)> {
        let mut information: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut information) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((
            u64::from(information.dwVolumeSerialNumber),
            u64::from(information.nFileIndexHigh) << 32 | u64::from(information.nFileIndexLow),
        ))
    }

    fn plain_folder(path: &Path) -> io::Result<Option<Dir>> {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() => Ok(Some(Dir(path.to_path_buf()))),
            Ok(_) => Err(not_a_folder(path)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    impl Dir {
        pub(super) fn root(path: &Path) -> io::Result<Option<Self>> {
            plain_folder(path)
        }

        pub(super) fn existing(&self, name: &OsStr) -> io::Result<Option<Self>> {
            plain_folder(&self.0.join(name))
        }

        pub(super) fn child(&self, name: &OsStr) -> io::Result<Option<Self>> {
            let path = self.0.join(name);
            match fs::create_dir(&path) {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
                _ => {}
            }
            Ok(fs::symlink_metadata(&path)?.is_dir().then_some(Self(path)))
        }

        pub(super) fn file(&self, name: &OsStr) -> io::Result<Option<fs::File>> {
            let path = self.0.join(name);
            match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_file() => Ok(Some(fs::File::open(path)?)),
                Ok(_) => Ok(None),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
            }
        }

        pub(super) fn files(&self, prefix: &Path, found: &mut Vec<Listed>) -> io::Result<()> {
            for entry in fs::read_dir(&self.0)? {
                let entry = entry?;
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    Self(entry.path()).files(&prefix.join(entry.file_name()), found)?;
                } else if kind.is_file() {
                    let file = fs::File::open(entry.path())?;
                    found.push(Listed {
                        relative: prefix.join(entry.file_name()),
                        identity: identity(&file)?,
                        size: file.metadata()?.len(),
                    });
                }
            }
            Ok(())
        }

        pub(super) fn holds(&self, name: &OsStr) -> io::Result<bool> {
            match fs::symlink_metadata(self.0.join(name)) {
                Ok(_) => Ok(true),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(error) => Err(error),
            }
        }

        pub(super) fn matches(
            &self,
            name: &OsStr,
            created: (u64, u64),
            bytes: &[u8],
        ) -> io::Result<bool> {
            let Some(mut file) = self.file(name)? else {
                return Ok(false);
            };
            if identity(&file)? != created {
                return Ok(false);
            }
            let mut found = Vec::new();
            file.read_to_end(&mut found)?;
            Ok(sha256(found) == sha256(bytes))
        }

        pub(super) fn create_folder(&self, name: &OsStr) -> io::Result<Self> {
            let path = self.0.join(name);
            fs::create_dir(&path)?;
            Ok(Self(path))
        }

        pub(super) fn require_links(&self) -> io::Result<()> {
            let (probe, link) = (self.0.join("probe"), self.0.join("probe-link"));
            fs::File::create_new(&probe)?;
            let linked = fs::hard_link(&probe, &link);
            fs::remove_file(&probe)?;
            linked?;
            fs::remove_file(link)
        }

        pub(super) fn create(&self, name: &OsStr) -> io::Result<fs::File> {
            fs::File::create_new(self.0.join(name))
        }

        pub(super) fn link(&self, name: &OsStr, to: &Self, target: &OsStr) -> io::Result<bool> {
            match fs::hard_link(self.0.join(name), to.0.join(target)) {
                Ok(()) => Ok(true),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
                Err(error) => Err(error),
            }
        }

        pub(super) fn remove_created(&self, name: &OsStr, created: (u64, u64)) -> io::Result<bool> {
            let path = self.0.join(name);
            match fs::File::open(&path) {
                Ok(file) if identity(&file)? == created => {
                    drop(file);
                    fs::remove_file(path)?;
                    Ok(true)
                }
                _ => Ok(false),
            }
        }

        pub(super) fn remove_folder(&self, name: &OsStr, _held: &Self) {
            let _ = fs::remove_dir(self.0.join(name));
        }
    }
}

#[cfg(all(unix, test))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    const ARCHIVE: &str = "experience-archive";
    const TARGET: &str = "experience";
    const FILES: [&str; 3] = [
        "a/experiences/1.md",
        "a/experiences/2.md",
        "a/experiences/3.md",
    ];

    struct Fixture {
        root: PathBuf,
        harness: PathBuf,
        outside: PathBuf,
    }

    impl Fixture {
        fn new(name: &str, files: &[&str]) -> Self {
            let root =
                std::env::temp_dir().join(format!("ycoding-restore-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            let (harness, outside) = (root.join("harness"), root.join("outside"));
            fs::create_dir_all(&outside).unwrap();
            for file in files {
                let path = harness.join(ARCHIVE).join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, format!("archived {file}")).unwrap();
            }
            Self {
                root,
                harness,
                outside,
            }
        }

        fn run(&self, step: &mut impl FnMut(Step) -> Replacement) -> io::Result<Outcome> {
            copy_missing(&self.harness, ARCHIVE, TARGET, step)
        }

        fn private_entry(&self) -> PathBuf {
            let folder = fs::read_dir(&self.harness)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| {
                    path.file_name()
                        .is_some_and(|name| name.to_string_lossy().starts_with(".restore-"))
                })
                .unwrap();
            fs::read_dir(folder)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path()
        }

        fn harness_tree(&self) -> Vec<(PathBuf, Vec<u8>)> {
            let mut found = Vec::new();
            let mut folders = vec![self.harness.clone()];
            while let Some(folder) = folders.pop() {
                for entry in fs::read_dir(folder).unwrap() {
                    let entry = entry.unwrap();
                    if entry.file_type().unwrap().is_dir() {
                        folders.push(entry.path());
                    } else {
                        found.push((entry.path(), fs::read(entry.path()).unwrap_or_default()));
                    }
                }
            }
            found.sort();
            found
        }

        fn target(&self, file: &str) -> PathBuf {
            self.harness.join(TARGET).join(file)
        }

        fn archive(&self) -> Vec<String> {
            FILES
                .iter()
                .map(|file| {
                    fs::read_to_string(self.harness.join(ARCHIVE).join(file)).unwrap_or_default()
                })
                .collect()
        }

        fn leftovers(&self) -> usize {
            fs::read_dir(&self.harness)
                .unwrap()
                .filter(|entry| {
                    entry
                        .as_ref()
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".restore-")
                })
                .count()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn entries(path: &Path) -> usize {
        fs::read_dir(path).unwrap().count()
    }

    fn redirect(folder: &Path, outside: &Path) {
        fs::rename(folder, folder.with_extension("moved")).unwrap();
        symlink(outside, folder).unwrap();
    }

    struct Failing(bool);

    impl Read for Failing {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if std::mem::replace(&mut self.0, true) {
                return Err(io::Error::other("synthetic read failure"));
            }
            buffer[0] = b'x';
            Ok(1)
        }
    }

    fn failing() -> Replacement {
        Some(Box::new(Failing(false)))
    }

    #[test]
    fn a_parent_replaced_by_a_link_after_it_was_opened_receives_nothing_outside() {
        let fixture = Fixture::new("after-open", &FILES[..1]);
        let parent = fixture.target("a/experiences");
        fixture
            .run(&mut |step| {
                if step == Step::Create {
                    redirect(&parent, &fixture.outside);
                }
                None
            })
            .unwrap();
        assert_eq!(entries(&fixture.outside), 0);
    }

    #[test]
    fn a_parent_replaced_by_a_link_before_it_is_opened_is_kept() {
        let fixture = Fixture::new("before-open", &FILES[..1]);
        let parent = fixture.target("a/experiences");
        fs::create_dir_all(&parent).unwrap();
        let mut opened = 0;
        let outcome = fixture
            .run(&mut |step| {
                opened += usize::from(step == Step::Open);
                if opened == 3 && step == Step::Open {
                    redirect(&parent, &fixture.outside);
                }
                None
            })
            .unwrap();
        assert_eq!(entries(&fixture.outside), 0);
        assert!(outcome.placed.is_empty());
        assert_eq!(outcome.kept, vec![(PathBuf::from(FILES[0]), parent)]);
    }

    #[test]
    fn a_file_placed_at_the_target_before_the_link_keeps_its_content() {
        let fixture = Fixture::new("before-link", &FILES[..1]);
        let target = fixture.target(FILES[0]);
        let outcome = fixture
            .run(&mut |step| {
                if step == Step::Link {
                    fs::write(&target, "someone else's").unwrap();
                }
                None
            })
            .unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "someone else's");
        assert_eq!(outcome.kept, vec![(PathBuf::from(FILES[0]), target)]);
        assert_eq!(fixture.leftovers(), 0);
    }

    #[test]
    fn a_copy_failing_half_way_leaves_no_target_and_keeps_a_file_placed_meanwhile() {
        let fixture = Fixture::new("half-way", &FILES[..2]);
        let (first, second) = (fixture.target(FILES[0]), fixture.target(FILES[1]));
        let mut copies = 0;
        let failed = fixture.run(&mut |step| {
            copies += usize::from(step == Step::Copy);
            if step != Step::Copy || copies != 2 {
                return None;
            }
            fs::write(&second, "someone else's").unwrap();
            failing()
        });
        assert!(failed.is_err());
        assert_eq!(
            fs::read_to_string(first).unwrap(),
            format!("archived {}", FILES[0])
        );
        assert_eq!(fs::read_to_string(second).unwrap(), "someone else's");
        assert_eq!(fixture.leftovers(), 0);
    }

    #[test]
    fn an_entry_swapped_in_the_private_folder_stays_and_is_reported() {
        let fixture = Fixture::new("swapped", &FILES[..1]);
        let mut swapped = PathBuf::new();
        let outcome = fixture
            .run(&mut |step| {
                if step == Step::Clean {
                    swapped = fixture.private_entry();
                    fs::rename(&swapped, fixture.outside.join("ours")).unwrap();
                    fs::write(&swapped, "swapped in").unwrap();
                }
                None
            })
            .unwrap();
        assert_eq!(fs::read_to_string(&swapped).unwrap(), "swapped in");
        assert_eq!(outcome.strays, BTreeSet::from([swapped]));
    }

    #[test]
    fn a_harness_folder_that_is_a_link_is_an_error_and_nothing_is_written() {
        let fixture = Fixture::new("linked-harness", &FILES[..1]);
        let link = fixture.root.join("linked");
        symlink(&fixture.harness, &link).unwrap();
        assert!(copy_missing(&link, ARCHIVE, TARGET, &mut |_| None).is_err());
        assert!(!fixture.harness.join(TARGET).exists());
        assert_eq!(fixture.leftovers(), 0);
    }

    #[test]
    fn a_second_run_after_a_failure_restores_the_rest_and_leaves_the_archive_unchanged() {
        let fixture = Fixture::new("second-run", &FILES);
        let archived = fixture.archive();
        let mut copies = 0;
        let failed = fixture.run(&mut |step| {
            copies += usize::from(step == Step::Copy);
            (step == Step::Copy && copies == 2).then(failing).flatten()
        });
        assert!(failed.is_err());
        let outcome = fixture.run(&mut |_| None).unwrap();
        assert_eq!(
            outcome.placed,
            vec![PathBuf::from(FILES[1]), PathBuf::from(FILES[2])]
        );
        assert_eq!(
            outcome.kept,
            vec![(PathBuf::from(FILES[0]), fixture.target(FILES[0]))]
        );
        assert_eq!(fixture.archive(), archived);
        assert_eq!(fixture.leftovers(), 0);
    }

    fn many() -> Vec<String> {
        (0..100)
            .map(|index| format!("a/experiences/{index:03}.md"))
            .collect()
    }

    #[test]
    fn more_lessons_than_the_handle_limit_are_all_restored() {
        let names = many();
        let names: Vec<_> = names.iter().map(String::as_str).collect();
        if std::env::var_os("YCODING_RESTORE_LOW_LIMIT").is_some() {
            let limit = libc::rlimit {
                rlim_cur: 32,
                rlim_max: 32,
            };
            assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) }, 0);
            let fixture = Fixture::new("low-limit", &names);
            let outcome = fixture.run(&mut |_| None).unwrap();
            assert_eq!(outcome.placed.len(), names.len());
            return;
        }
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "harness::restore::tests::more_lessons_than_the_handle_limit_are_all_restored",
                "--test-threads=1",
            ])
            .env("YCODING_RESTORE_LOW_LIMIT", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success(), "{stdout}");
        assert!(stdout.contains("1 passed"), "{stdout}");
    }

    fn replace_folder(folder: &Path) {
        fs::rename(folder, folder.with_extension("moved")).unwrap();
        fs::create_dir(folder).unwrap();
        fs::write(folder.join("theirs"), "someone else's").unwrap();
    }

    fn swapped_parent(name: &str, at: Step) {
        let fixture = Fixture::new(name, &FILES);
        let parent = fixture.target("a/experiences");
        let mut swapped = false;
        let outcome = fixture
            .run(&mut |step| {
                if step == at && !swapped {
                    swapped = true;
                    replace_folder(&parent);
                }
                None
            })
            .unwrap();
        assert_eq!(outcome.missed.len(), 1);
        assert_eq!(outcome.missed[0].0, fixture.target(FILES[0]));
        assert_eq!(
            outcome.placed,
            vec![PathBuf::from(FILES[1]), PathBuf::from(FILES[2])]
        );
        assert_eq!(
            fs::read_to_string(parent.join("theirs")).unwrap(),
            "someone else's"
        );
        assert!(!fixture.target(FILES[0]).exists());
        let second = fixture.run(&mut |_| None).unwrap();
        assert_eq!(second.placed, vec![PathBuf::from(FILES[0])]);
        assert_eq!(second.kept.len(), 2);
        assert!(second.missed.is_empty());
    }

    #[test]
    fn a_parent_replaced_before_the_link_is_not_reported_as_restored() {
        swapped_parent("swap-before-link", Step::Link);
    }

    #[test]
    fn a_parent_replaced_after_the_link_is_not_reported_as_restored() {
        swapped_parent("swap-after-link", Step::Linked);
    }

    #[test]
    fn a_partial_replaced_before_the_link_is_not_published() {
        let fixture = Fixture::new("partial-before", &FILES[..1]);
        let mut swapped = PathBuf::new();
        let outcome = fixture
            .run(&mut |step| {
                if step == Step::Link {
                    swapped = fixture.private_entry();
                    fs::rename(&swapped, fixture.outside.join("ours")).unwrap();
                    fs::write(&swapped, "swapped in").unwrap();
                }
                None
            })
            .unwrap();
        assert!(outcome.placed.is_empty());
        assert_eq!(outcome.missed.len(), 1);
        assert!(!fixture.target(FILES[0]).exists());
        assert_eq!(fs::read_to_string(&swapped).unwrap(), "swapped in");
        assert_eq!(outcome.strays, BTreeSet::from([swapped]));
    }

    #[test]
    fn a_partial_replaced_after_the_check_leaves_the_foreign_target_untouched() {
        let fixture = Fixture::new("partial-after-check", &FILES[..1]);
        let outcome = fixture
            .run(&mut |step| {
                if step == Step::Checked {
                    let partial = fixture.private_entry();
                    fs::rename(&partial, fixture.outside.join("ours")).unwrap();
                    fs::write(&partial, "swapped in").unwrap();
                }
                None
            })
            .unwrap();
        assert!(outcome.placed.is_empty());
        assert_eq!(outcome.missed.len(), 1);
        assert_eq!(
            fs::read_to_string(fixture.target(FILES[0])).unwrap(),
            "swapped in"
        );
    }

    #[test]
    fn a_target_replaced_after_the_link_is_left_as_it_is() {
        let fixture = Fixture::new("target-after", &FILES[..1]);
        let target = fixture.target(FILES[0]);
        let outcome = fixture
            .run(&mut |step| {
                if step == Step::Linked {
                    fs::remove_file(&target).unwrap();
                    fs::write(&target, "someone else's").unwrap();
                }
                None
            })
            .unwrap();
        assert!(outcome.placed.is_empty());
        assert_eq!(outcome.missed.len(), 1);
        assert_eq!(fs::read_to_string(&target).unwrap(), "someone else's");
    }

    #[test]
    fn an_archived_file_replaced_after_listing_is_refused_by_name() {
        let fixture = Fixture::new("source-swapped", &FILES[..2]);
        let second = fixture.harness.join(ARCHIVE).join(FILES[1]);
        let mut swapped = false;
        let outcome = fixture
            .run(&mut |step| {
                if step == Step::Open && !swapped {
                    swapped = true;
                    fs::rename(&second, fixture.outside.join("listed")).unwrap();
                    fs::write(&second, "another file").unwrap();
                }
                None
            })
            .unwrap();
        assert_eq!(outcome.placed, vec![PathBuf::from(FILES[0])]);
        assert_eq!(outcome.missed.len(), 1);
        assert_eq!(outcome.missed[0].0, fixture.target(FILES[1]));
        let before = fixture.harness_tree();
        assert_eq!(fixture.run(&mut |_| None).unwrap().placed.len(), 1);
        assert!(
            before
                .iter()
                .all(|entry| fixture.harness_tree().contains(entry))
        );
    }
}
