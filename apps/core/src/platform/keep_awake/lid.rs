use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use ycoding_schema::keep_awake::LidState;

pub(super) type Guard = Box<dyn FnMut(&Path) -> bool + Send>;

pub(super) const GUARD_GRACE: Duration = Duration::from_secs(30);
pub(super) const MACHINE_LOCK: &str = "/Users/Shared/.ycoding-keep-awake-lid.lock";
pub(super) const GUARD_ARGUMENT: &str = "--ycoding-internal-keep-awake-guard-v1";

#[cfg(unix)]
fn account_home() -> Option<PathBuf> {
    use std::{ffi::CStr, os::unix::ffi::OsStrExt};

    let mut record = std::mem::MaybeUninit::uninit();
    let mut result = std::ptr::null_mut();
    let mut buffer = [0; 16384];
    unsafe {
        if libc::getpwuid_r(
            libc::getuid(),
            record.as_mut_ptr(),
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut result,
        ) != 0
            || result.is_null()
            || (*result).pw_dir.is_null()
        {
            return None;
        }
        let home = CStr::from_ptr((*result).pw_dir).to_bytes();
        Some(PathBuf::from(std::ffi::OsStr::from_bytes(home)))
    }
}

#[cfg(not(unix))]
fn account_home() -> Option<PathBuf> {
    None
}

fn in_account_state(home: &Path, file: &Path) -> bool {
    [".ycoding/state", ".ycoding/beta/state"]
        .iter()
        .any(|state| file.parent() == Some(home.join(state).as_path()))
}

pub(super) fn owns_machine(file: &Path) -> bool {
    account_home().is_some_and(|home| in_account_state(&home, file))
}

fn lock_file(path: PathBuf) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn machine_file(path: &Path) -> Option<File> {
    if let Ok(_created) = OpenOptions::new().write(true).create_new(true).open(path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = _created.set_permissions(std::fs::Permissions::from_mode(0o644));
        }
    }
    File::open(path).ok()
}

/// Gives a lock back at once. A process that starts at this moment holds a copy of the file, and
/// closing ours alone would leave the lock with it for a while.
fn release(file: &mut Option<File>) {
    if let Some(file) = file.take() {
        let _ = file.unlock();
    }
}

fn nobody_else_holds(path: Option<&Path>) -> Option<Option<File>> {
    let Some(file) = path.and_then(machine_file) else {
        return Some(None);
    };
    match file.try_lock() {
        Err(std::fs::TryLockError::WouldBlock) => None,
        _ => Some(Some(file)),
    }
}

fn marked(file: &Path) -> Option<bool> {
    let value = std::fs::read(file).ok()?;
    serde_json::from_slice::<serde_json::Value>(&value)
        .ok()?
        .get("armed")?
        .as_bool()
}

fn write_marker(file: &Path, armed: bool) -> std::io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(file)?;
    file.write_all(if armed {
        br#"{"armed":true}"#
    } else {
        br#"{"armed":false}"#
    })?;
    file.sync_all()
}

pub(super) fn guard(
    file: &Path,
    shared: &Path,
    mut native: Box<dyn FnMut(bool) -> LidState + Send>,
    grace: Duration,
) {
    let Ok(single) = lock_file(file.with_extension("guard")) else {
        return;
    };
    if single.try_lock().is_err() {
        return;
    }
    let Ok(owner) = lock_file(file.with_extension("lock")) else {
        return;
    };
    loop {
        if owner.lock().is_err() || owner.unlock().is_err() {
            return;
        }
        std::thread::sleep(grace);
        match owner.try_lock() {
            Ok(()) => {
                if marked(file) != Some(false) {
                    let claim = nobody_else_holds(Some(shared));
                    if claim.is_none() || native(false) == LidState::Off {
                        let _ = write_marker(file, false);
                    }
                }
                let _ = owner.unlock();
                return;
            }
            Err(std::fs::TryLockError::WouldBlock) => {}
            Err(std::fs::TryLockError::Error(_)) => return,
        }
    }
}

pub(super) fn spawn_guard() -> Option<Guard> {
    let executable = std::env::current_exe().ok()?;
    if !cfg!(target_os = "macos")
        || !executable
            .file_name()?
            .to_str()?
            .starts_with("ycoding-runtime")
    {
        return None;
    }
    Some(Box::new(move |file: &Path| {
        let mut command = std::process::Command::new(&executable);
        command
            .arg(GUARD_ARGUMENT)
            .arg(file)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        match command.spawn() {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                true
            }
            Err(_) => false,
        }
    }))
}

pub(super) struct Controller {
    file: Option<PathBuf>,
    owner: Option<File>,
    native: Box<dyn FnMut(bool) -> LidState + Send>,
    guard: Option<Guard>,
    guarded: bool,
    shared: Option<PathBuf>,
    machine: Option<File>,
    pub state: LidState,
}

impl Controller {
    pub fn unsupported() -> Self {
        Self {
            file: None,
            owner: None,
            native: Box::new(|_| LidState::Unsupported),
            guard: None,
            guarded: false,
            shared: None,
            machine: None,
            state: LidState::Unsupported,
        }
    }
    pub fn new(file: PathBuf, native: Box<dyn FnMut(bool) -> LidState + Send>) -> Self {
        Self {
            file: Some(file),
            owner: None,
            native,
            guard: None,
            guarded: false,
            shared: None,
            machine: None,
            state: LidState::Off,
        }
    }
    pub fn guarded_by(mut self, guard: Option<Guard>) -> Self {
        self.guard = guard;
        self
    }
    pub fn sharing(mut self, shared: PathBuf) -> Self {
        self.shared = Some(shared);
        self
    }
    fn start_guard(&mut self) -> bool {
        match (&mut self.guard, &self.file) {
            (Some(guard), Some(file)) => guard(file),
            _ => false,
        }
    }
    pub fn recover(&mut self) {
        if self.owner.is_none() && self.armed() && self.start_guard() {
            return;
        }
        self.apply(false);
    }
    pub fn close(&mut self) {
        if self.owner.is_some() && self.guarded {
            release(&mut self.owner);
            release(&mut self.machine);
            self.guarded = false;
            self.state = LidState::Off;
        } else {
            self.apply(false);
        }
    }
    fn armed(&self) -> bool {
        self.file.as_deref().and_then(marked) == Some(true)
    }
    fn write(&self, armed: bool) -> std::io::Result<()> {
        write_marker(self.file.as_ref().expect("configured lid marker"), armed)
    }
    pub fn apply(&mut self, enabled: bool) {
        let Some(file) = &self.file else { return };
        if self.owner.is_none() {
            if !enabled && !self.armed() {
                self.state = LidState::Off;
                return;
            }
            let opened = file
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|_| lock_file(file.with_extension("lock")));
            let owner = match opened {
                Ok(owner) => owner,
                Err(_) => {
                    self.state = LidState::Error;
                    return;
                }
            };
            match owner.try_lock() {
                Ok(()) => self.owner = Some(owner),
                Err(std::fs::TryLockError::WouldBlock) => {
                    self.state = LidState::Held;
                    return;
                }
                Err(std::fs::TryLockError::Error(error)) => {
                    self.state = if error.kind() == ErrorKind::Unsupported {
                        LidState::Unsupported
                    } else {
                        LidState::Error
                    };
                    return;
                }
            }
        }
        let previously_armed = self.armed();
        if enabled && !previously_armed && self.write(true).is_err() {
            self.state = LidState::Error;
            release(&mut self.owner);
            return;
        }
        if enabled {
            if self.machine.is_none() {
                self.machine = self
                    .shared
                    .as_deref()
                    .and_then(machine_file)
                    .filter(|file| file.try_lock_shared().is_ok());
            }
        } else {
            release(&mut self.machine);
        }
        let claim = (!enabled).then(|| nobody_else_holds(self.shared.as_deref()));
        self.state = if matches!(claim, Some(None)) {
            LidState::Off
        } else {
            (self.native)(enabled)
        };
        release(&mut claim.flatten().flatten());
        if enabled && !self.guarded && self.state != LidState::Unsupported {
            self.guarded = self.start_guard();
        }
        if !enabled || self.state == LidState::Unsupported {
            if (self.state == LidState::Off
                || (enabled && self.state == LidState::Unsupported && !previously_armed))
                && self.write(false).is_err()
            {
                self.state = LidState::Error;
            }
            release(&mut self.owner);
            self.guarded = false;
        }
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        if self.owner.is_some() {
            self.close();
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn native() -> Box<dyn FnMut(bool) -> LidState + Send> {
    Box::new(|_| LidState::Unsupported)
}

#[cfg(target_os = "macos")]
pub(super) fn native() -> Box<dyn FnMut(bool) -> LidState + Send> {
    let mut connection: Option<Native> = None;
    Box::new(move |enabled| {
        if connection.is_none() {
            connection = Native::open();
        }
        let Some(active) = connection.as_ref() else {
            return LidState::Error;
        };
        let scalar = u64::from(enabled);
        let code = unsafe {
            IOConnectCallScalarMethod(
                active.connect,
                12,
                &scalar,
                1,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if !enabled {
            connection = None;
        }
        if code != 0 {
            return LidState::Error;
        }
        if enabled { LidState::On } else { LidState::Off }
    })
}

#[cfg(target_os = "macos")]
struct Native {
    service: u32,
    connect: u32,
}

#[cfg(target_os = "macos")]
impl Native {
    fn open() -> Option<Self> {
        let service = unsafe {
            IOServiceGetMatchingService(0, IOServiceMatching(c"IOPMrootDomain".as_ptr()))
        };
        if service == 0 {
            return None;
        }
        let mut connect = 0;
        let code = unsafe { IOServiceOpen(service, mach_task_self_, 0, &mut connect) };
        if code != 0 || connect == 0 {
            unsafe {
                IOObjectRelease(service);
            }
            return None;
        }
        Some(Self { service, connect })
    }
}

#[cfg(target_os = "macos")]
static RECORDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(target_os = "macos")]
const CLAMSHELL_RECORD_WRITTEN: u32 = 0xe003_4100;

#[cfg(not(target_os = "macos"))]
pub(super) fn observe() -> super::Mac {
    super::Mac::default()
}

#[cfg(target_os = "macos")]
pub(super) fn observe() -> super::Mac {
    super::Mac {
        record: RECORDS.load(std::sync::atomic::Ordering::Acquire),
        causes_sleep: causes_sleep(),
        on_battery: unsafe { IOPSGetTimeRemainingEstimate() } != -2.0,
    }
}

#[cfg(target_os = "macos")]
fn causes_sleep() -> Option<bool> {
    unsafe {
        let service = IOServiceGetMatchingService(0, IOServiceMatching(c"IOPMrootDomain".as_ptr()));
        if service == 0 {
            return None;
        }
        let key = CFStringCreateWithCString(
            std::ptr::null(),
            c"AppleClamshellCausesSleep".as_ptr(),
            0x0800_0100,
        );
        if key.is_null() {
            IOObjectRelease(service);
            return None;
        }
        let value = IORegistryEntryCreateCFProperty(service, key, std::ptr::null(), 0);
        CFRelease(key);
        IOObjectRelease(service);
        if value.is_null() {
            return None;
        }
        let result = CFBooleanGetValue(value) != 0;
        CFRelease(value);
        Some(result)
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn events() -> async_channel::Receiver<()> {
    async_channel::bounded(1).1
}

#[cfg(target_os = "macos")]
unsafe extern "C" fn changed(
    context: *mut std::ffi::c_void,
    _service: u32,
    message: u32,
    _argument: *mut std::ffi::c_void,
) {
    let sender = unsafe { &*context.cast::<async_channel::Sender<()>>() };
    if message == CLAMSHELL_RECORD_WRITTEN {
        RECORDS.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
    let _ = sender.try_send(());
}

#[cfg(target_os = "macos")]
pub(super) fn events() -> async_channel::Receiver<()> {
    let (sender, receiver) = async_channel::bounded(1);
    unsafe {
        let service = IOServiceGetMatchingService(0, IOServiceMatching(c"IOPMrootDomain".as_ptr()));
        if service == 0 {
            return receiver;
        }
        let port = IONotificationPortCreate(0);
        if !port.is_null() {
            IONotificationPortSetDispatchQueue(
                port,
                dispatch_queue_create(c"ycoding.keep-awake".as_ptr(), std::ptr::null()),
            );
            let mut notification = 0;
            IOServiceAddInterestNotification(
                port,
                service,
                c"IOGeneralInterest".as_ptr(),
                changed,
                Box::into_raw(Box::new(sender)).cast(),
                &mut notification,
            );
        }
        IOObjectRelease(service);
    }
    receiver
}

#[cfg(target_os = "macos")]
impl Drop for Native {
    fn drop(&mut self) {
        unsafe {
            IOServiceClose(self.connect);
            IOObjectRelease(self.service);
        }
    }
}

#[cfg(target_os = "macos")]
#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    static mach_task_self_: u32;
    fn IOServiceMatching(name: *const libc::c_char) -> *mut libc::c_void;
    fn IOServiceGetMatchingService(port: u32, matching: *mut libc::c_void) -> u32;
    fn IOServiceOpen(service: u32, task: u32, kind: u32, connect: *mut u32) -> i32;
    fn IOConnectCallScalarMethod(
        connect: u32,
        selector: u32,
        input: *const u64,
        input_count: u32,
        output: *mut u64,
        output_count: *mut u32,
    ) -> i32;
    fn IOServiceClose(connect: u32) -> i32;
    fn IOObjectRelease(service: u32) -> i32;
    fn IOPSGetTimeRemainingEstimate() -> f64;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: *const std::ffi::c_void,
        allocator: *const std::ffi::c_void,
        options: u32,
    ) -> *const std::ffi::c_void;
    fn IONotificationPortCreate(port: u32) -> *mut std::ffi::c_void;
    fn IONotificationPortSetDispatchQueue(
        port: *mut std::ffi::c_void,
        queue: *mut std::ffi::c_void,
    );
    fn IOServiceAddInterestNotification(
        port: *mut std::ffi::c_void,
        service: u32,
        interest: *const libc::c_char,
        callback: unsafe extern "C" fn(*mut std::ffi::c_void, u32, u32, *mut std::ffi::c_void),
        context: *mut std::ffi::c_void,
        notification: *mut u32,
    ) -> i32;
    fn dispatch_queue_create(
        label: *const libc::c_char,
        attributes: *const std::ffi::c_void,
    ) -> *mut std::ffi::c_void;
}

#[cfg(target_os = "macos")]
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(
        allocator: *const std::ffi::c_void,
        text: *const libc::c_char,
        encoding: u32,
    ) -> *const std::ffi::c_void;
    fn CFBooleanGetValue(value: *const std::ffi::c_void) -> u8;
    fn CFRelease(value: *const std::ffi::c_void);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn marker() -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "ycoding-lid-guard-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        directory.join("lid.json")
    }

    fn hook(calls: &Arc<Mutex<Vec<bool>>>) -> Box<dyn FnMut(bool) -> LidState + Send> {
        let calls = calls.clone();
        Box::new(move |enabled| {
            calls.lock().unwrap().push(enabled);
            if enabled { LidState::On } else { LidState::Off }
        })
    }

    #[test]
    fn only_the_account_state_folder_may_change_the_machine_flag() {
        let home = Path::new("/Users/someone");
        for owned in [".ycoding/state", ".ycoding/beta/state"] {
            let file = home.join(owned).join("keep-awake-lid.json");
            assert!(in_account_state(home, &file), "{owned}");
        }
        for private in [
            "/tmp/run/.ycoding/state/keep-awake-lid.json",
            "/tmp/run/xdg_state/ycoding/keep-awake-lid.json",
            "/Users/someone/.ycoding/data/tasks/run/home/.ycoding/state/keep-awake-lid.json",
        ] {
            assert!(!in_account_state(home, Path::new(private)), "{private}");
        }
    }

    #[test]
    fn a_guard_clears_the_flag_its_owner_left_behind() {
        let file = marker();
        write_marker(&file, true).unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        guard(
            &file,
            &file.with_extension("machine"),
            hook(&calls),
            Duration::from_millis(10),
        );
        assert_eq!(*calls.lock().unwrap(), [false]);
        assert_eq!(marked(&file), Some(false));
    }

    #[test]
    fn a_guard_clears_the_flag_when_the_marker_was_uninstalled() {
        let file = marker();
        let calls = Arc::new(Mutex::new(Vec::new()));
        guard(
            &file,
            &file.with_extension("machine"),
            hook(&calls),
            Duration::from_millis(10),
        );
        assert_eq!(*calls.lock().unwrap(), [false]);
    }

    #[test]
    fn a_guard_leaves_a_flag_that_was_turned_off() {
        let file = marker();
        write_marker(&file, false).unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        guard(
            &file,
            &file.with_extension("machine"),
            hook(&calls),
            Duration::from_millis(10),
        );
        assert!(calls.lock().unwrap().is_empty());
    }

    #[test]
    fn a_guard_leaves_the_flag_to_a_successor_that_takes_over_in_time() {
        let file = marker();
        write_marker(&file, true).unwrap();
        let first = lock_file(file.with_extension("lock")).unwrap();
        first.lock().unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let watching = {
            let file = file.clone();
            let native = hook(&calls);
            std::thread::spawn(move || {
                guard(
                    &file,
                    &file.with_extension("machine"),
                    native,
                    Duration::from_millis(200),
                )
            })
        };
        std::thread::sleep(Duration::from_millis(50));
        drop(first);
        let successor = lock_file(file.with_extension("lock")).unwrap();
        successor.lock().unwrap();
        std::thread::sleep(Duration::from_millis(400));
        assert!(calls.lock().unwrap().is_empty());
        drop(successor);
        watching.join().unwrap();
        assert_eq!(*calls.lock().unwrap(), [false]);
    }

    #[test]
    fn closing_or_recovering_with_a_guard_keeps_the_flag_set() {
        let file = marker();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut first =
            Controller::new(file.clone(), hook(&calls)).guarded_by(Some(Box::new(|_: &Path| true)));
        first.apply(true);
        first.close();
        drop(first);
        let mut second =
            Controller::new(file.clone(), hook(&calls)).guarded_by(Some(Box::new(|_: &Path| true)));
        second.recover();
        assert_eq!(*calls.lock().unwrap(), [true]);
        assert_eq!(marked(&file), Some(true));
    }

    #[test]
    fn closing_without_a_guard_clears_the_flag() {
        let file = marker();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut controller = Controller::new(file.clone(), hook(&calls));
        controller.apply(true);
        controller.close();
        assert_eq!(*calls.lock().unwrap(), [true, false]);
        assert_eq!(marked(&file), Some(false));
    }

    #[test]
    fn neither_guard_nor_turning_off_clears_a_flag_another_service_holds() {
        let file = marker();
        let shared = file.with_extension("machine");
        let other = machine_file(&shared).unwrap();
        other.lock_shared().unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        write_marker(&file, true).unwrap();
        guard(&file, &shared, hook(&calls), Duration::from_millis(10));
        let mut controller = Controller::new(file.clone(), hook(&calls)).sharing(shared.clone());
        controller.apply(true);
        controller.apply(false);
        assert_eq!(*calls.lock().unwrap(), [true]);
        assert_eq!(marked(&file), Some(false));
        drop(other);
        controller.apply(true);
        controller.apply(false);
        assert_eq!(*calls.lock().unwrap(), [true, true, false]);
    }
}
