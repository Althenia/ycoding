use super::{
    backend::Geometry,
    console::{KeyRecord, Translator, raw_input_mode, raw_output_mode},
};
use std::{
    io,
    sync::{Mutex, MutexGuard, OnceLock},
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, TRUE, WAIT_FAILED},
    Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
    System::{
        Console::{
            CONSOLE_SCREEN_BUFFER_INFO, CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT,
            GetConsoleMode, GetConsoleScreenBufferInfo, GetNumberOfConsoleInputEvents,
            INPUT_RECORD, KEY_EVENT, ReadConsoleInputW, SetConsoleCtrlHandler, SetConsoleMode,
        },
        Threading::WaitForSingleObject,
    },
};

const POLL: u32 = 100;

struct Console {
    input: HANDLE,
    output: HANDLE,
}

// SAFETY: console handles are process-wide kernel handles that the console API accepts from
// any thread; this process never closes them.
unsafe impl Send for Console {}
unsafe impl Sync for Console {}

static CONSOLE: OnceLock<Console> = OnceLock::new();
static READING: Mutex<bool> = Mutex::new(false);
static SHUTDOWN: Mutex<Option<Box<dyn Fn() + Send>>> = Mutex::new(None);

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn console() -> io::Result<&'static Console> {
    if let Some(console) = CONSOLE.get() {
        return Ok(console);
    }
    let open = |name: &str| {
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            Ok(handle)
        }
    };
    let console = Console {
        input: open("CONIN$")?,
        output: open("CONOUT$")?,
    };
    Ok(CONSOLE.get_or_init(|| console))
}

#[derive(Clone, Copy)]
pub(super) struct Saved {
    input: u32,
    output: u32,
}

pub(super) fn enable() -> io::Result<Saved> {
    let console = console()?;
    let mut saved = Saved {
        input: 0,
        output: 0,
    };
    check(unsafe { GetConsoleMode(console.input, &mut saved.input) })?;
    check(unsafe { GetConsoleMode(console.output, &mut saved.output) })?;
    let mut reading = lock(&READING);
    check(unsafe { SetConsoleMode(console.input, raw_input_mode(saved.input)) }).map_err(
        |error| {
            io::Error::new(
                error.kind(),
                format!("console input has no VT mode: {error}"),
            )
        },
    )?;
    if let Err(error) =
        check(unsafe { SetConsoleMode(console.output, raw_output_mode(saved.output)) })
    {
        unsafe { SetConsoleMode(console.input, saved.input) };
        return Err(io::Error::new(
            error.kind(),
            format!("console output has no VT mode (Windows 10 or later): {error}"),
        ));
    }
    *reading = true;
    Ok(saved)
}

pub(super) fn restore(saved: &Saved) {
    let Some(console) = CONSOLE.get() else {
        return;
    };
    *lock(&READING) = false;
    unsafe {
        SetConsoleMode(console.input, saved.input);
        SetConsoleMode(console.output, saved.output);
    }
}

pub(super) fn geometry() -> Geometry {
    let fallback = Geometry {
        cols: 80,
        rows: 24,
        ..Geometry::default()
    };
    let Ok(console) = console() else {
        return fallback;
    };
    let mut info = unsafe { std::mem::zeroed::<CONSOLE_SCREEN_BUFFER_INFO>() };
    if unsafe { GetConsoleScreenBufferInfo(console.output, &mut info) } == 0 {
        return fallback;
    }
    let span = |low: i16, high: i16| u16::try_from(i32::from(high) - i32::from(low) + 1).ok();
    match (
        span(info.srWindow.Left, info.srWindow.Right),
        span(info.srWindow.Top, info.srWindow.Bottom),
    ) {
        (Some(cols), Some(rows)) if cols > 0 && rows > 0 => Geometry {
            cols,
            rows,
            ..Geometry::default()
        },
        _ => fallback,
    }
}

pub(super) enum Chunk {
    Bytes(Vec<u8>),
    Resized,
}

/// Console handles cannot join IOCP, so one thread waits on `CONIN$` and forwards decoded
/// bytes. It reads only while raw mode is active, so a suspended child owns the console.
pub(super) fn reader() -> io::Result<async_channel::Receiver<io::Result<Chunk>>> {
    let console = console()?;
    let (sender, receiver) = async_channel::unbounded();
    std::thread::Builder::new()
        .name("ycoding-console-input".into())
        .spawn(move || {
            let mut translator = Translator::default();
            let mut records = vec![unsafe { std::mem::zeroed::<INPUT_RECORD>() }; 128];
            let mut shown = geometry();
            while !sender.is_closed() {
                let mut bytes = Vec::new();
                if let Err(error) = poll(console, &mut translator, &mut records, &mut bytes) {
                    let _ = sender.send_blocking(Err(error));
                    return;
                }
                if !bytes.is_empty() && sender.send_blocking(Ok(Chunk::Bytes(bytes))).is_err() {
                    return;
                }
                let next = geometry();
                if next != shown {
                    shown = next;
                    if sender.send_blocking(Ok(Chunk::Resized)).is_err() {
                        return;
                    }
                }
            }
        })?;
    Ok(receiver)
}

fn poll(
    console: &Console,
    translator: &mut Translator,
    records: &mut [INPUT_RECORD],
    bytes: &mut Vec<u8>,
) -> io::Result<()> {
    if unsafe { WaitForSingleObject(console.input, POLL) } == WAIT_FAILED {
        return Err(io::Error::last_os_error());
    }
    let reading = lock(&READING);
    if !*reading {
        drop(reading);
        std::thread::sleep(Duration::from_millis(u64::from(POLL)));
        return Ok(());
    }
    let mut pending = 0;
    check(unsafe { GetNumberOfConsoleInputEvents(console.input, &mut pending) })?;
    if pending == 0 {
        return Ok(());
    }
    let mut read = 0;
    check(unsafe {
        ReadConsoleInputW(
            console.input,
            records.as_mut_ptr(),
            u32::try_from(records.len()).unwrap_or(u32::MAX),
            &mut read,
        )
    })?;
    for record in records.iter().take(read as usize) {
        if u32::from(record.EventType) == KEY_EVENT {
            let key = unsafe { record.Event.KeyEvent };
            translator.push(
                KeyRecord {
                    down: key.bKeyDown != 0,
                    virtual_key: key.wVirtualKeyCode,
                    unit: unsafe { key.uChar.UnicodeChar },
                    repeat: key.wRepeatCount,
                },
                bytes,
            );
        }
    }
    Ok(())
}

/// Routes Ctrl+Break and console close, logoff or shutdown to the session's shutdown path.
/// Ctrl+C arrives as input because raw mode clears `ENABLE_PROCESSED_INPUT`.
pub(crate) struct Shutdown;

impl Shutdown {
    pub(crate) fn install(notify: impl Fn() + Send + 'static) -> io::Result<Self> {
        *lock(&SHUTDOWN) = Some(Box::new(notify));
        if let Err(error) = check(unsafe { SetConsoleCtrlHandler(Some(control), TRUE) }) {
            *lock(&SHUTDOWN) = None;
            return Err(error);
        }
        Ok(Self)
    }
}

impl Drop for Shutdown {
    fn drop(&mut self) {
        unsafe { SetConsoleCtrlHandler(Some(control), 0) };
        *lock(&SHUTDOWN) = None;
    }
}

unsafe extern "system" fn control(event: u32) -> i32 {
    if let Some(notify) = lock(&SHUTDOWN).as_ref() {
        notify();
    }
    if matches!(
        event,
        CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT
    ) {
        super::backend::emergency_restore();
    }
    TRUE
}
