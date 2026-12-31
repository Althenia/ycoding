pub(super) use platform::{digest, export, import, prepare, read, retire};

#[cfg(unix)]
mod platform {
    use super::super::verify::{self, Expected};
    use crate::{
        cca::encoding,
        resources::staging::unix::{DIR, Entries, FLAGS, open_at},
    };
    use ring::digest::{Context, SHA256};
    use serde_json::{Value, json};
    use std::{
        borrow::Borrow,
        collections::VecDeque,
        ffi::{CStr, CString, OsStr},
        fs::{File, Metadata},
        io::{self, Read, Seek, SeekFrom, Write},
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::{ffi::OsStrExt, fs::MetadataExt},
        },
        path::{Component, Path, PathBuf},
        sync::Mutex,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    const MAX_BYTES: u64 = 128 * 1024 * 1024;
    const MAX_POSTER: u64 = 1024 * 1024;
    const MAX_RANGE: u32 = 524_288;
    const MARKER: &str = ".verified.json";
    const ORIGINAL: &str = "original.mp4";
    const POSTER: &str = "poster.jpg";
    const PARENT: &str = "generated-video";
    const STAGE: &str = ".video-";
    const INVALID: &str = "invalid_media";
    const CHANGED: &str = "media_changed";
    const IO: &str = "media_unavailable";
    const CONFLICT: &str = "media_conflict";
    const LIMIT: &str = "video_limit";
    type Result<T> = std::result::Result<T, &'static str>;

    struct Budget<'a> {
        stop: &'a dyn Fn() -> bool,
        until: Instant,
    }

    impl<'a> Budget<'a> {
        fn new(stop: &'a dyn Fn() -> bool) -> Self {
            Self {
                stop,
                until: Instant::now() + Duration::from_secs(60),
            }
        }
        fn check(&self) -> Result<()> {
            if (self.stop)() {
                return Err("cancelled");
            }
            if Instant::now() >= self.until {
                return Err("video_timeout");
            }
            Ok(())
        }
    }

    fn hex(value: &str, length: usize) -> bool {
        value.len() == length
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }

    fn job(path: &Path) -> Result<&str> {
        path.file_name()
            .and_then(OsStr::to_str)
            .filter(|id| {
                id.strip_prefix("vid_")
                    .is_some_and(|suffix| hex(suffix, 32))
            })
            .ok_or(INVALID)
    }

    fn name(value: &OsStr) -> Result<CString> {
        let bytes = value.as_bytes();
        if bytes.is_empty() || matches!(bytes, b"." | b"..") || bytes.contains(&b'/') {
            return Err(INVALID);
        }
        CString::new(bytes).map_err(|_| INVALID)
    }

    fn owned(meta: &Metadata, private: bool) -> bool {
        meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & (if private { 0o077 } else { 0o022 }) == 0
    }

    fn same(left: &File, right: &File) -> Result<bool> {
        let a = left.metadata().map_err(|_| IO)?;
        let b = right.metadata().map_err(|_| IO)?;
        Ok(a.dev() == b.dev() && a.ino() == b.ino())
    }

    fn publish_at(dir: &File, from: &CStr, to: &CStr) -> Result<bool> {
        let fd = dir.as_raw_fd();
        #[cfg(target_os = "macos")]
        let result =
            unsafe { libc::renameatx_np(fd, from.as_ptr(), fd, to.as_ptr(), libc::RENAME_EXCL) };
        #[cfg(target_os = "linux")]
        let result = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                fd,
                from.as_ptr(),
                fd,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let result = unsafe { libc::linkat(fd, from.as_ptr(), fd, to.as_ptr(), 0) };
        if result == 0 {
            return Ok(true);
        }
        if io::Error::last_os_error().kind() == io::ErrorKind::AlreadyExists {
            return Ok(false);
        }
        Err(IO)
    }

    struct MediaLock<F: Borrow<File>>(F);

    impl<F: Borrow<File>> MediaLock<F> {
        fn exclusive(file: F) -> Result<Self> {
            file.borrow().try_lock().map_err(|_| IO)?;
            Ok(Self(file))
        }

        fn shared(file: F) -> Result<Self> {
            file.borrow().try_lock_shared().map_err(|_| IO)?;
            Ok(Self(file))
        }
    }

    impl<F: Borrow<File>> Drop for MediaLock<F> {
        fn drop(&mut self) {
            if self.0.borrow().unlock().is_err() {
                tracing::warn!("Could not release the video media lock");
            }
        }
    }

    struct Dir {
        file: File,
        path: PathBuf,
    }

    impl Dir {
        fn child(parent: &File, segment: &OsStr, create: bool) -> Result<Option<File>> {
            let fd = parent.as_raw_fd();
            let segment = name(segment)?;
            match open_at(fd, &segment, DIR) {
                Ok(next) => return Ok(Some(next)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    if !create {
                        return Ok(None);
                    }
                }
                Err(_) => return Err(IO),
            }
            if unsafe { libc::mkdirat(fd, segment.as_ptr(), 0o700) } < 0
                && io::Error::last_os_error().kind() != io::ErrorKind::AlreadyExists
            {
                return Err(IO);
            }
            open_at(fd, &segment, DIR).map(Some).map_err(|_| IO)
        }

        fn lookup(path: &Path, create: bool) -> Result<Option<Self>> {
            if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
                return Err(INVALID);
            }
            let mut file = File::open("/").map_err(|_| IO)?;
            for component in path.components() {
                let segment = match component {
                    Component::RootDir => continue,
                    Component::Normal(segment) => segment,
                    _ => return Err(INVALID),
                };
                let Some(child) = Self::child(&file, segment, create)? else {
                    return Ok(None);
                };
                file = child;
            }
            Ok(Some(Self {
                file,
                path: path.to_owned(),
            }))
        }

        fn open(path: &Path, create: bool) -> Result<Self> {
            Self::lookup(path, create)?.ok_or(IO)
        }

        fn secure(&self) -> Result<()> {
            let meta = self.file.metadata().map_err(|_| IO)?;
            if !owned(&meta, true) || meta.mode() & 0o700 != 0o700 {
                return Err(INVALID);
            }
            self.live()
        }

        fn private_child(&self, part: &str, create: bool) -> Result<Option<Self>> {
            let Some(file) = Self::child(&self.file, OsStr::new(part), create)? else {
                return Ok(None);
            };
            let child = Self {
                file,
                path: self.path.join(part),
            };
            child.secure()?;
            Ok(Some(child))
        }

        fn private(path: &Path) -> Result<Self> {
            let id = job(path)?;
            let parent = Self::open(path.parent().ok_or(INVALID)?, false)?;
            parent.secure()?;
            parent.private_child(id, false)?.ok_or(IO)
        }

        fn live(&self) -> Result<()> {
            if !same(&self.file, &Self::open(&self.path, false)?.file)? {
                return Err(CHANGED);
            }
            Ok(())
        }

        fn get(&self, entry: &OsStr) -> Result<Option<File>> {
            match open_at(self.file.as_raw_fd(), &name(entry)?, FLAGS) {
                Ok(file) => Ok(Some(file)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(_) => Err(IO),
            }
        }

        fn remove_owned(&self, entry: &OsStr, held: &File) -> Result<()> {
            let Some(link) = self.get(entry)? else {
                return Ok(());
            };
            if !same(held, &link)? {
                return Err(CHANGED);
            }
            if unsafe { libc::unlinkat(self.file.as_raw_fd(), name(entry)?.as_ptr(), 0) } < 0
                && io::Error::last_os_error().kind() != io::ErrorKind::NotFound
            {
                return Err(IO);
            }
            Ok(())
        }
    }

    fn location(root: &Path, create: bool) -> Result<Option<(Dir, Dir)>> {
        let id = job(root)?;
        let parent = root
            .parent()
            .filter(|parent| parent.file_name() == Some(OsStr::new(PARENT)))
            .ok_or(INVALID)?;
        let Some(data) = Dir::lookup(parent.parent().ok_or(INVALID)?, false)? else {
            return Ok(None);
        };
        let Some(container) = data.private_child(PARENT, create)? else {
            return Ok(None);
        };
        let Some(dir) = container.private_child(id, create)? else {
            return Ok(None);
        };
        container.secure()?;
        Ok(Some((container, dir)))
    }

    pub fn prepare(root: &Path) -> Result<()> {
        let (parent, dir) = location(root, true)?.ok_or(IO)?;
        let _lock = MediaLock::shared(&dir.file)?;
        parent.secure()?;
        dir.secure()
    }

    fn media_name(entry: &str) -> bool {
        matches!(entry, ORIGINAL | POSTER | MARKER)
            || entry
                .strip_prefix(STAGE)
                .and_then(|suffix| suffix.split_at_checked(12))
                .is_some_and(|(time, nonce)| {
                    hex(time, 12)
                        && nonce.len() == 14
                        && nonce.bytes().all(|b| b.is_ascii_alphanumeric())
                })
    }

    fn removable(file: &File) -> Result<()> {
        let meta = file.metadata().map_err(|_| IO)?;
        if !meta.is_file() || meta.nlink() != 1 || !owned(&meta, true) {
            return Err(INVALID);
        }
        Ok(())
    }

    pub fn retire(root: &Path) -> Result<()> {
        let Some((parent, dir)) = location(root, false)? else {
            return Ok(());
        };
        let _lock = MediaLock::exclusive(&dir.file)?;
        dir.secure()?;
        let mut entries = Entries::new(dir.file.try_clone().map_err(|_| IO)?).map_err(|_| IO)?;
        let mut selected = Vec::new();
        while let Some(entry) = entries.next() {
            let Ok(entry) = entry.to_str() else {
                continue;
            };
            if !media_name(entry) {
                continue;
            }
            if selected.len() >= 64 {
                return Err(LIMIT);
            }
            let Some(file) = dir.get(OsStr::new(entry))? else {
                continue;
            };
            removable(&file)?;
            selected.push((entry.to_owned(), MediaLock::exclusive(file)?));
        }
        drop(entries);
        selected.sort_unstable_by_key(|(entry, _)| match entry.as_str() {
            MARKER => 0,
            ORIGINAL => 2,
            _ => 1,
        });
        for (entry, file) in selected {
            parent.secure()?;
            dir.secure()?;
            removable(&file.0)?;
            dir.remove_owned(OsStr::new(&entry), &file.0)?;
        }
        parent.secure()?;
        dir.secure()?;
        dir.file.sync_all().map_err(|_| IO)?;
        let leaf = name(OsStr::new(job(root)?))?;
        if unsafe { libc::unlinkat(parent.file.as_raw_fd(), leaf.as_ptr(), libc::AT_REMOVEDIR) } < 0
            && !matches!(
                io::Error::last_os_error().kind(),
                io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
            )
        {
            return Err(IO);
        }
        parent.file.sync_all().map_err(|_| IO)
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    struct Stamp {
        device: u64,
        inode: u64,
        size: u64,
        modified: (i64, i64),
        changed: (i64, i64),
    }

    impl Stamp {
        fn of(file: &File) -> Result<Self> {
            let meta = file.metadata().map_err(|_| IO)?;
            if !meta.is_file() || meta.nlink() != 1 {
                return Err(INVALID);
            }
            if !(1..=MAX_BYTES).contains(&meta.len()) {
                return Err(LIMIT);
            }
            Ok(Self {
                device: meta.dev(),
                inode: meta.ino(),
                size: meta.len(),
                modified: (meta.mtime(), meta.mtime_nsec()),
                changed: (meta.ctime(), meta.ctime_nsec()),
            })
        }
    }

    struct Entry<'a> {
        dir: &'a Dir,
        name: &'a OsStr,
        file: File,
        stamp: Stamp,
    }

    impl<'a> Entry<'a> {
        fn open(dir: &'a Dir, name: &'a OsStr, private: bool) -> Result<Self> {
            let file = dir.get(name)?.ok_or(IO)?;
            let stamp = Stamp::of(&file)?;
            if private && !owned(&file.metadata().map_err(|_| IO)?, true) {
                return Err(INVALID);
            }
            Ok(Self {
                dir,
                name,
                file,
                stamp,
            })
        }

        fn live(&self) -> Result<()> {
            self.dir.live()?;
            let current = self.dir.get(self.name)?.ok_or(CHANGED)?;
            if Stamp::of(&self.file)? != self.stamp || Stamp::of(&current)? != self.stamp {
                return Err(CHANGED);
            }
            Ok(())
        }

        fn stream(&mut self, mut to: Option<&mut File>, budget: &Budget<'_>) -> Result<String> {
            budget.check()?;
            self.file.rewind().map_err(|_| IO)?;
            let mut hash = Context::new(&SHA256);
            let mut block = vec![0; 64 * 1024];
            let mut left = self.stamp.size;
            while left != 0 {
                budget.check()?;
                let count = block.len().min(left as usize);
                let block = &mut block[..count];
                self.file.read_exact(block).map_err(|_| CHANGED)?;
                hash.update(block);
                if let Some(output) = &mut to {
                    output.write_all(block).map_err(|_| IO)?;
                }
                left -= count as u64;
            }
            self.live()?;
            Ok(encoding::hex(hash.finish().as_ref()))
        }

        fn range(&mut self, offset: u64, length: u32) -> Result<Vec<u8>> {
            if offset > self.stamp.size || length > MAX_RANGE {
                return Err("invalid_range");
            }
            let size = (self.stamp.size - offset).min(u64::from(length)) as usize;
            let mut bytes = vec![0; size];
            self.file.seek(SeekFrom::Start(offset)).map_err(|_| IO)?;
            self.file.read_exact(&mut bytes).map_err(|_| CHANGED)?;
            self.live()?;
            Ok(bytes)
        }

        fn verify(&mut self, expected: &str, budget: &Budget<'_>) -> Result<()> {
            static RECENT: Mutex<VecDeque<(Stamp, String)>> = Mutex::new(VecDeque::new());
            let known = RECENT
                .lock()
                .map_err(|_| IO)?
                .iter()
                .any(|(stamp, digest)| *stamp == self.stamp && digest == expected);
            if known {
                return self.live();
            }
            if self.stream(None, budget)? != expected {
                return Err(CHANGED);
            }
            let mut cache = RECENT.lock().map_err(|_| IO)?;
            cache.push_front((self.stamp, expected.to_owned()));
            cache.truncate(64);
            Ok(())
        }
    }

    struct Stage<'a> {
        dir: &'a Dir,
        local: String,
        file: File,
        published: Option<(&'a OsStr, Stamp)>,
    }

    impl<'a> Stage<'a> {
        fn new(dir: &'a Dir) -> Result<Self> {
            dir.live()?;
            let local = crate::platform::identifier(STAGE).map_err(|_| IO)?;
            let path = name(local.as_ref())?;
            let fd = unsafe {
                libc::openat(
                    dir.file.as_raw_fd(),
                    path.as_ptr(),
                    FLAGS | libc::O_RDWR | libc::O_EXCL | libc::O_CREAT,
                    0o600 as libc::c_uint,
                )
            };
            if fd < 0 {
                return Err(IO);
            }
            let file = unsafe { File::from_raw_fd(fd) };
            Ok(Self {
                dir,
                local,
                file,
                published: None,
            })
        }

        fn bytes(dir: &'a Dir, bytes: &[u8]) -> Result<Self> {
            let mut stage = Self::new(dir)?;
            stage.file.write_all(bytes).map_err(|_| IO)?;
            stage.file.sync_all().map_err(|_| IO)?;
            Ok(stage)
        }

        fn publish(
            &mut self,
            dest: &'a OsStr,
            digest: &str,
            private: bool,
            budget: &Budget<'_>,
        ) -> Result<Entry<'a>> {
            budget.check()?;
            self.dir.live()?;
            let initial = self.dir.get(self.local.as_ref())?.ok_or(CHANGED)?;
            if !same(&self.file, &initial)? || !owned(&initial.metadata().map_err(|_| IO)?, true) {
                return Err(CHANGED);
            }
            let (from, to) = (name(self.local.as_ref())?, name(dest)?);
            if publish_at(&self.dir.file, &from, &to)? {
                #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                self.dir.remove_owned(self.local.as_ref(), &self.file)?;
                self.published = Some((dest, Stamp::of(&self.file)?));
            } else {
                self.dir.remove_owned(self.local.as_ref(), &self.file)?;
            }
            let mut published = Entry::open(self.dir, dest, private)?;
            if self
                .published
                .is_some_and(|(_, stamp)| stamp != published.stamp)
            {
                return Err(CHANGED);
            }
            if published.stream(None, budget)? != digest {
                return Err(CONFLICT);
            }
            Ok(published)
        }

        fn keep(&mut self) {
            self.published = None;
        }
    }

    impl Drop for Stage<'_> {
        fn drop(&mut self) {
            let _ = self.dir.remove_owned(self.local.as_ref(), &self.file);
            if let Some((entry, stamp)) = self.published
                && Stamp::of(&self.file) == Ok(stamp)
            {
                let _ = self.dir.remove_owned(entry, &self.file);
            }
        }
    }

    fn descriptor<'a>(
        id: &str,
        part: &str,
        value: &'a Value,
    ) -> Result<(&'static OsStr, &'a str, u64)> {
        let (name, mime, cap, fields) = match part {
            "original" => {
                if !["width", "height", "durationMs"].into_iter().all(|key| {
                    value[key]
                        .as_u64()
                        .is_some_and(|n| n > 0 && n <= u64::from(u32::MAX))
                }) || !value["audio"].is_boolean()
                {
                    return Err(INVALID);
                }
                (ORIGINAL, "video/mp4", MAX_BYTES, 8)
            }
            "poster" => (POSTER, "image/jpeg", MAX_POSTER, 4),
            _ => return Err(INVALID),
        };
        let bytes = value["bytes"].as_u64().ok_or(INVALID)?;
        let digest = value["digest"].as_str().ok_or(INVALID)?;
        if value
            .as_object()
            .is_none_or(|object| object.len() != fields)
            || value["artifactID"] != format!("video:{id}:{part}")
            || value["mime"] != mime
            || !hex(digest, 64)
            || !(1..=cap).contains(&bytes)
        {
            return Err(INVALID);
        }
        Ok((OsStr::new(name), digest, bytes))
    }

    fn receipt(dir: &Dir) -> Result<Option<Value>> {
        if dir.get(OsStr::new(MARKER))?.is_none() {
            return Ok(None);
        }
        let mut marker = Entry::open(dir, OsStr::new(MARKER), true)?;
        if marker.stamp.size > 4096 {
            return Err(INVALID);
        }
        let bytes = marker.range(0, 4096)?;
        let record: Value = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        let media = &record["media"];
        if record.as_object().is_none_or(|map| map.len() != 3)
            || !record["transfer"].as_str().is_some_and(|s| hex(s, 32))
            || record["createdMs"].as_u64().is_none()
            || media.as_object().is_none_or(|map| map.len() != 2)
        {
            return Err(INVALID);
        }
        let id = job(&dir.path)?;
        descriptor(id, "original", &media["original"])?;
        descriptor(id, "poster", &media["poster"])?;
        Ok(Some(record))
    }

    fn checked<'a>(
        dir: &'a Dir,
        part: &str,
        data: &Value,
        budget: &Budget<'_>,
    ) -> Result<Entry<'a>> {
        let (name, digest, bytes) = descriptor(job(&dir.path)?, part, data)?;
        if receipt(dir)?.ok_or(IO)?["media"][part] != *data {
            return Err(CHANGED);
        }
        let mut file = Entry::open(dir, name, true)?;
        if file.stamp.size != bytes {
            return Err(CHANGED);
        }
        file.verify(digest, budget)?;
        Ok(file)
    }

    fn unix_ms(time: io::Result<SystemTime>) -> Result<u64> {
        let elapsed = time
            .map_err(|_| INVALID)?
            .duration_since(UNIX_EPOCH)
            .map_err(|_| INVALID)?;
        elapsed.as_millis().try_into().map_err(|_| INVALID)
    }

    pub fn digest(path: &Path) -> Result<(String, u64)> {
        let dir = Dir::open(path.parent().ok_or(INVALID)?, false)?;
        let mut file = Entry::open(&dir, path.file_name().ok_or(INVALID)?, false)?;
        Ok((file.stream(None, &Budget::new(&|| false))?, file.stamp.size))
    }

    pub fn import(
        root: &Path,
        downloads: &Path,
        transfer: &str,
        expected_bytes: u64,
        earliest_ms: u64,
        expected: &Expected,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Value> {
        let budget = Budget::new(cancel);
        budget.check()?;
        if !hex(transfer, 32) {
            return Err(INVALID);
        }
        if !(1..=MAX_BYTES).contains(&expected_bytes) {
            return Err(LIMIT);
        }
        let dir = Dir::private(root)?;
        let id = job(root)?;
        let _lock = MediaLock::exclusive(&dir.file)?;
        #[cfg(test)]
        super::tests::capture_import_lock(&dir.file);
        if let Some(mut existing) = receipt(&dir)? {
            let media = existing["media"].take();
            let original = &media["original"];
            if existing["transfer"] != transfer
                || existing["createdMs"]
                    .as_u64()
                    .is_none_or(|created| created < earliest_ms)
                || original["bytes"] != expected_bytes
            {
                return Err(CONFLICT);
            }
            if expected.width != 0 && original["width"] != expected.width
                || expected.height != 0 && original["height"] != expected.height
                || expected.duration_ms != 0 && original["durationMs"] != expected.duration_ms
                || expected
                    .audio
                    .is_some_and(|audio| original["audio"] != audio)
            {
                return Err("video_mismatch");
            }
            let video = checked(&dir, "original", original, &budget)?;
            let poster = checked(&dir, "poster", &media["poster"], &budget)?;
            budget.check()?;
            video.live()?;
            poster.live()?;
            return Ok(media);
        }
        let downloads = Dir::open(downloads, false)?;
        let folder = Dir::open(&downloads.path.join("YCoding"), false)?;
        let selected = format!("{transfer}.mp4");
        let mut source = Entry::open(&folder, selected.as_ref(), false)?;
        let info = source.file.metadata().map_err(|_| IO)?;
        let now = unix_ms(Ok(SystemTime::now()))?;
        let created = unix_ms(info.created())?;
        if source.stamp.size != expected_bytes
            || !owned(&downloads.file.metadata().map_err(|_| IO)?, false)
            || !owned(&folder.file.metadata().map_err(|_| IO)?, false)
            || !owned(&info, false)
            || !(earliest_ms..=now).contains(&created)
            || !(earliest_ms..=now).contains(&unix_ms(info.modified())?)
        {
            return Err(INVALID);
        }
        budget.check()?;
        let mut original = Stage::new(&dir)?;
        let before = source.stream(Some(&mut original.file), &budget)?;
        original.file.sync_all().map_err(|_| IO)?;
        dir.live()?;
        let inspected = verify::inspect(&dir.path.join(&original.local), expected, &|| {
            budget.check().is_err()
        });
        budget.check()?;
        let inspected = inspected?;
        if inspected.bytes != expected_bytes || inspected.digest != before {
            return Err(CHANGED);
        }
        if inspected.poster.is_empty() || inspected.poster.len() as u64 > MAX_POSTER {
            return Err(LIMIT);
        }
        let mut poster = Stage::bytes(&dir, &inspected.poster)?;
        let poster_digest = encoding::sha256_hex(&inspected.poster);
        let media = json!({
            "original":{"artifactID":format!("video:{id}:original"), "mime":"video/mp4", "bytes":expected_bytes, "digest":before,
                "width":inspected.width, "height":inspected.height, "durationMs":inspected.duration_ms, "audio":inspected.audio},
            "poster":{"artifactID":format!("video:{id}:poster"), "mime":"image/jpeg", "bytes":inspected.poster.len(), "digest":poster_digest},
        });
        let record =
            serde_json::to_vec(&json!({"transfer":transfer, "createdMs":created, "media":media}))
                .map_err(|_| INVALID)?;
        let mut marker = Stage::bytes(&dir, &record)?;
        source.live()?;
        downloads.live()?;
        let video = original.publish(OsStr::new(ORIGINAL), &before, true, &budget)?;
        let jpeg = poster.publish(OsStr::new(POSTER), &poster_digest, true, &budget)?;
        source.live()?;
        video.live()?;
        dir.file.sync_all().map_err(|_| IO)?;
        let receipt = marker.publish(
            OsStr::new(MARKER),
            &encoding::sha256_hex(&record),
            true,
            &budget,
        )?;
        dir.file.sync_all().map_err(|_| IO)?;
        budget.check()?;
        source.live()?;
        video.live()?;
        jpeg.live()?;
        receipt.live()?;
        marker.keep();
        poster.keep();
        original.keep();
        Ok(media)
    }

    pub fn read(
        root: &Path,
        part: &str,
        descriptor: &Value,
        offset: u64,
        length: u32,
    ) -> Result<Vec<u8>> {
        if length > MAX_RANGE
            || descriptor["bytes"]
                .as_u64()
                .is_none_or(|bytes| offset > bytes)
        {
            return Err("invalid_range");
        }
        let dir = Dir::private(root)?;
        let _lock = MediaLock::shared(&dir.file)?;
        let mut file = checked(&dir, part, descriptor, &Budget::new(&|| false))?;
        file.range(offset, length)
    }

    pub fn export(
        root: &Path,
        descriptor: &Value,
        destination: &Path,
        cancel: &dyn Fn() -> bool,
    ) -> Result<()> {
        let budget = Budget::new(cancel);
        budget.check()?;
        if destination.starts_with(root) {
            return Err(INVALID);
        }
        let origin = Dir::private(root)?;
        let _lock = MediaLock::shared(&origin.file)?;
        let mut source = checked(&origin, "original", descriptor, &budget)?;
        let expected = descriptor["digest"].as_str().ok_or(INVALID)?;
        budget.check()?;
        let folder = Dir::open(destination.parent().ok_or(INVALID)?, true)?;
        let target = destination.file_name().ok_or(INVALID)?;
        if folder.get(target)?.is_some() {
            let mut previous = Entry::open(&folder, target, false)?;
            if previous.stamp.size != source.stamp.size
                || previous.stream(None, &budget)? != expected
            {
                return Err(CONFLICT);
            }
            budget.check()?;
            source.live()?;
            return previous.live();
        }
        let mut stage = Stage::new(&folder)?;
        if source.stream(Some(&mut stage.file), &budget)? != expected {
            return Err(CHANGED);
        }
        stage.file.sync_all().map_err(|_| IO)?;
        let delivered = stage.publish(target, expected, false, &budget)?;
        folder.file.sync_all().map_err(|_| IO)?;
        budget.check()?;
        source.live()?;
        delivered.live()?;
        stage.keep();
        Ok(())
    }
}

#[cfg(not(unix))]
mod platform {
    use super::super::verify::Expected;
    use serde_json::Value;
    use std::path::Path;

    const UNSUPPORTED: &str = "secure_media_unavailable";

    pub fn prepare(_: &Path) -> Result<(), &'static str> {
        Err(UNSUPPORTED)
    }
    pub fn retire(_: &Path) -> Result<(), &'static str> {
        Err(UNSUPPORTED)
    }

    pub fn digest(_: &Path) -> Result<(String, u64), &'static str> {
        Err(UNSUPPORTED)
    }
    pub fn import(
        _: &Path,
        _: &Path,
        _: &str,
        _: u64,
        _: u64,
        _: &Expected,
        _: &dyn Fn() -> bool,
    ) -> Result<Value, &'static str> {
        Err(UNSUPPORTED)
    }
    pub fn read(_: &Path, _: &str, _: &Value, _: u64, _: u32) -> Result<Vec<u8>, &'static str> {
        Err(UNSUPPORTED)
    }
    pub fn export(_: &Path, _: &Value, _: &Path, _: &dyn Fn() -> bool) -> Result<(), &'static str> {
        Err(UNSUPPORTED)
    }
}

#[cfg(all(test, unix))]
mod tests;
