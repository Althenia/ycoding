#[path = "support/launcher_service.rs"]
mod launcher;

use launcher::{Directory, Runtime, read, string};
use std::{
    io::{Read, Write},
    net::TcpStream,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};
use ycoding_core::ycoding_schema::{JsonValue, parse_json};

trait Isolated {
    fn isolated(&self, version: &str, channel: &str) -> Command;
    fn real_command(&self, channel: &str) -> Command;
}

impl Isolated for Directory {
    fn isolated(&self, version: &str, channel: &str) -> Command {
        let mut command = self.command(version, channel);
        for key in ["YCODING_DB", "YCODING_DISABLE_CHANNEL_DB"] {
            command.env_remove(key);
        }
        command
    }

    fn real_command(&self, channel: &str) -> Command {
        let mut command = self.isolated("", channel);
        command.env_remove("YCODING_VERSION");
        command
    }
}

fn real_binary_version() -> String {
    let output = Command::new(launcher::runtime_binary())
        .arg("--version")
        .env_remove("YCODING_VERSION")
        .output()
        .unwrap();
    assert!(output.status.success(), "ycoding-runtime --version failed");
    let stdout = String::from_utf8(output.stdout).unwrap();
    stdout
        .trim()
        .strip_prefix("ycoding-runtime ")
        .unwrap_or_else(|| panic!("unexpected --version output: {stdout:?}"))
        .to_string()
}

fn base64(input: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    input
        .chunks(3)
        .flat_map(|chunk| {
            let value = chunk.iter().enumerate().fold(0u32, |value, (i, byte)| {
                value | (u32::from(*byte) << (16 - 8 * i))
            });
            (0..4).map(move |i| {
                if i > chunk.len() {
                    '='
                } else {
                    ABC[((value >> (18 - 6 * i)) & 63) as usize] as char
                }
            })
        })
        .collect()
}

fn request(url: &str, path: &str, password: &str, body: Option<&str>) -> (u16, String) {
    let address = url.strip_prefix("http://").unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let auth = format!(
        "Authorization: Basic {}\r\n",
        base64(format!("ycoding:{password}").as_bytes())
    );
    let content = body.unwrap_or("");
    write!(
        stream,
        "{} {path} HTTP/1.1\r\nHost: {address}\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{content}",
        if body.is_some() { "POST" } else { "GET" },
        content.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    (
        response.split_whitespace().nth(1).unwrap().parse().unwrap(),
        response.split_once("\r\n\r\n").unwrap().1.into(),
    )
}

fn start_service_with_command(
    directory: &Directory,
    command: Command,
    expected_version: Option<&str>,
) -> (Runtime, String, String, String, u32) {
    let runtime = Runtime::spawn(command, &["serve", "--service", "--port", "0"]);
    let line = runtime.ready();
    let registration = read(&directory.registration("local"));
    let url = string(&registration, "url");
    let password = string(&registration, "password");
    let id = string(&registration, "id");
    if let Some(version) = expected_version {
        assert_eq!(string(&registration, "version"), version);
    }
    let pid = runtime.child.id();
    assert_eq!(line, format!("server listening on {url}"));
    assert_eq!(request(&url, "/api/health", &password, None).0, 200);
    (runtime, url, password, id, pid)
}

fn start_real_service(directory: &Directory) -> (Runtime, String, String, String, u32, String) {
    let version = real_binary_version();
    let (runtime, url, password, id, pid) =
        start_service_with_command(directory, directory.real_command("local"), Some(&version));
    (runtime, url, password, id, pid, version)
}

fn start_service(directory: &Directory, version: &str) -> (Runtime, String, String, String, u32) {
    start_service_with_command(
        directory,
        directory.isolated(version, "local"),
        Some(version),
    )
}

fn runtime_log(directory: &Directory) -> String {
    std::fs::read_to_string(directory.0.join("data/ycoding/log/ycoding-local.log"))
        .unwrap_or_default()
}

fn lifecycle_log_path(directory: &Directory) -> PathBuf {
    directory.0.join("data/ycoding/log/runtime-lifecycle.log")
}

fn lifecycle_log(directory: &Directory) -> String {
    std::fs::read_to_string(lifecycle_log_path(directory)).unwrap_or_default()
}

fn run_marker_path(directory: &Directory) -> PathBuf {
    directory
        .0
        .join("state/ycoding/runtime-run-service-local.json")
}

fn run_from_log(log: &str, pid: u32) -> Option<String> {
    log.lines().find_map(|line| {
        if !line.contains(&format!("pid={pid}")) {
            return None;
        }
        line.split_whitespace()
            .find_map(|part| part.strip_prefix("run="))
            .map(str::to_owned)
    })
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn live_and_reaped_processes_have_distinct_metrics() {
    use std::os::unix::process::CommandExt;

    let mut command = Command::new("/bin/cat");
    let descriptors = std::fs::read_dir("/dev/fd")
        .unwrap()
        .map(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_str()
                .unwrap()
                .parse::<i32>()
                .unwrap()
        })
        .filter(|fd| *fd > 2)
        .collect::<Vec<_>>();
    unsafe {
        command.pre_exec(move || {
            for &fd in &descriptors {
                if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) == -1 {
                    let error = std::io::Error::last_os_error();
                    if error.raw_os_error() != Some(libc::EBADF) {
                        return Err(error);
                    }
                }
            }
            Ok(())
        });
    }
    let mut child = command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    let mut echoed = [0; 4];
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(&pid.to_ne_bytes())
        .unwrap();
    child
        .stdout
        .as_mut()
        .unwrap()
        .read_exact(&mut echoed)
        .unwrap();
    let live = process_metrics(pid);
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    let reaped = process_metrics(pid);
    assert_eq!(u32::from_ne_bytes(echoed), pid);
    assert!(reaped.starts_with("unavailable:"), "{reaped}");
    assert!(live.starts_with(&format!("pid={pid} rss_bytes=")), "{live}");
    assert!(live.contains(" threads=1 "), "{live}");
    assert!(live.ends_with(" fds=3"), "{live}");
}

fn process_metrics(pid: u32) -> String {
    measured_process(pid)
        .unwrap_or_else(|| format!("unavailable: incomplete process probe for {pid}"))
}

#[cfg(target_os = "macos")]
fn measured_process(pid: u32) -> Option<String> {
    use std::mem::{MaybeUninit, size_of};
    let target = i32::try_from(pid).ok().filter(|pid| *pid > 0)?;
    let sample = || {
        let mut data = MaybeUninit::<libc::proc_taskallinfo>::zeroed();
        let size = size_of::<libc::proc_taskallinfo>() as i32;
        let read = unsafe {
            libc::proc_pidinfo(
                target,
                libc::PROC_PIDTASKALLINFO,
                0,
                data.as_mut_ptr().cast(),
                size,
            )
        };
        if read != size {
            return None;
        }
        let info = unsafe { data.assume_init() };
        (info.pbsd.pbi_pid == pid
            && info.pbsd.pbi_status != libc::SZOMB
            && info.ptinfo.pti_threadnum > 0
            && info.ptinfo.pti_resident_size > 0)
            .then_some(info)
    };
    let before = sample()?.pbsd;
    let mut descriptors = vec![
        libc::proc_fdinfo {
            proc_fd: -1,
            proc_fdtype: 0
        };
        256
    ];
    let fds = loop {
        let size = std::mem::size_of_val(descriptors.as_slice()) as i32;
        let read = unsafe {
            libc::proc_pidinfo(
                target,
                libc::PROC_PIDLISTFDS,
                0,
                descriptors.as_mut_ptr().cast(),
                size,
            )
        };
        if read <= 0 || read > size || read % libc::PROC_PIDLISTFD_SIZE != 0 {
            return None;
        }
        if read < size {
            let rows = &descriptors[..(read / libc::PROC_PIDLISTFD_SIZE) as usize];
            if rows.iter().any(|entry| entry.proc_fd < 0) {
                return None;
            }
            break rows
                .iter()
                .map(|entry| entry.proc_fd)
                .collect::<std::collections::BTreeSet<_>>()
                .len();
        }
        if descriptors.len() >= 1 << 20 {
            return None;
        }
        descriptors.resize(
            descriptors.len() * 2,
            libc::proc_fdinfo {
                proc_fd: -1,
                proc_fdtype: 0,
            },
        );
    };
    let after = sample()?;
    if before.pbi_start_tvsec != after.pbsd.pbi_start_tvsec
        || before.pbi_start_tvusec != after.pbsd.pbi_start_tvusec
    {
        return None;
    }
    let task = after.ptinfo;
    #[repr(C)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }
    unsafe extern "C" {
        fn mach_timebase_info(info: *mut Timebase) -> i32;
    }
    let mut scale = Timebase { numer: 0, denom: 0 };
    if unsafe { mach_timebase_info(&mut scale) } != 0 || scale.numer == 0 || scale.denom == 0 {
        return None;
    }
    let ticks = task.pti_total_user.checked_add(task.pti_total_system)?;
    let cpu = u128::from(ticks) * u128::from(scale.numer) / u128::from(scale.denom);
    Some(format!(
        "pid={pid} rss_bytes={} cpu_ns={cpu} threads={} fds={fds}",
        task.pti_resident_size, task.pti_threadnum
    ))
}

#[cfg(target_os = "linux")]
fn measured_process(pid: u32) -> Option<String> {
    let root = PathBuf::from("/proc").join(pid.to_string());
    let sample = || {
        let stat = std::fs::read_to_string(root.join("stat")).ok()?;
        let (head, rest) = stat.rsplit_once(") ")?;
        if head.split_whitespace().next()?.parse::<u32>().ok()? != pid {
            return None;
        }
        let fields = rest.split_whitespace().collect::<Vec<_>>();
        let number = |i: usize| fields.get(i)?.parse::<u64>().ok();
        if matches!(*fields.first()?, "Z" | "X") {
            return None;
        }
        Some((
            number(19)?,
            number(21)?,
            number(11)?.checked_add(number(12)?)?,
            number(17)?,
        ))
    };
    let identity = sample()?.0;
    let fds = std::fs::read_dir(root.join("fd"))
        .ok()?
        .map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .collect::<Option<std::collections::BTreeSet<_>>>()?
        .len();
    let (start, pages, ticks, threads) = sample()?;
    let page_size = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
    let hz = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok()?;
    if start != identity || threads == 0 || hz == 0 || page_size == 0 {
        return None;
    }
    let rss = pages.checked_mul(page_size)?;
    let cpu = u128::from(ticks) * 1_000_000_000 / u128::from(hz);
    Some(format!(
        "pid={pid} rss_bytes={rss} cpu_ns={cpu} threads={threads} fds={fds}"
    ))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn measured_process(_: u32) -> Option<String> {
    None
}

fn read_marker(directory: &Directory) -> JsonValue {
    parse_json(&std::fs::read_to_string(run_marker_path(directory)).unwrap()).unwrap()
}

fn field_str<'a>(value: &'a JsonValue, key: &str) -> Option<&'a str> {
    let JsonValue::Object(object) = value else {
        return None;
    };
    match object.get(&key.into())? {
        JsonValue::String(text) => text.as_str(),
        _ => None,
    }
}

fn field_f64(value: &JsonValue, key: &str) -> Option<f64> {
    let JsonValue::Object(object) = value else {
        return None;
    };
    match object.get(&key.into())? {
        JsonValue::Number(number) => Some(*number),
        _ => None,
    }
}

fn marker_raw(directory: &Directory) -> String {
    std::fs::read_to_string(run_marker_path(directory))
        .unwrap_or_default()
        .trim()
        .to_owned()
}

#[test]
fn registration_loss_logs_stop_reason() {
    let directory = Directory::new();
    let (mut runtime, _url, _password, _id, _pid, _version) = start_real_service(&directory);
    std::fs::remove_file(directory.registration("local")).unwrap();
    assert!(runtime.wait().success());
    let log = runtime_log(&directory);
    assert!(
        log.contains("registration_missing"),
        "expected registration_missing stop reason in runtime log:\n{log}"
    );
    let life = lifecycle_log(&directory);
    assert!(
        life.contains("event=stop ") && life.contains("reason=registration_missing "),
        "expected registration_missing in lifecycle log:\n{life}"
    );
}

#[test]
fn registration_replacement_logs_stop_reason_and_preserves_replacement() {
    let directory = Directory::new();
    let (mut runtime, _url, _password, _id, _pid, _version) = start_real_service(&directory);
    let file = directory.registration("local");
    let replacement = r#"{"id":"foreign-owner","version":"foreign-v9","url":"http://127.0.0.1:1","pid":1,"password":"foreign-password"}"#;
    std::fs::write(&file, replacement).unwrap();
    assert!(runtime.wait().success());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), replacement);
    let log = runtime_log(&directory);
    assert!(
        log.contains("registration_replaced"),
        "expected registration_replaced stop reason in runtime log:\n{log}"
    );
    assert!(
        !log.contains("foreign-password"),
        "registration password leaked into runtime log"
    );
    let life = lifecycle_log(&directory);
    assert!(
        life.contains("event=stop ") && life.contains("reason=registration_replaced "),
        "expected registration_replaced in lifecycle log:\n{life}"
    );
    assert!(
        !life.contains("foreign-password"),
        "registration password leaked into lifecycle log"
    );
}

#[test]
fn registration_transient_malformed_write_recovers_and_persistent_stops_with_reason() {
    let directory = Directory::new();
    let (mut runtime, url, password, _id, _pid, _version) = start_real_service(&directory);
    let file = directory.registration("local");
    let original = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, "{").unwrap();
    std::thread::sleep(Duration::from_millis(50));
    std::fs::write(&file, &original).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        runtime.child.try_wait().unwrap().is_none(),
        "transient malformed registration write stopped a healthy runtime"
    );
    assert_eq!(request(&url, "/api/health", &password, None).0, 200);
    std::fs::write(&file, "{").unwrap();
    assert!(runtime.wait().success());
    let log = runtime_log(&directory);
    assert!(
        log.contains("registration_malformed"),
        "expected registration_malformed stop reason in runtime log:\n{log}"
    );
    let life = lifecycle_log(&directory);
    assert!(
        life.contains("event=stop ") && life.contains("reason=registration_malformed "),
        "expected registration_malformed in lifecycle log:\n{life}"
    );
}

#[test]
fn managed_service_logs_exact_signal_reason() {
    let directory = Directory::new();
    let (mut runtime, _url, _password, _id, pid, version) = start_real_service(&directory);
    let marker_before = marker_raw(&directory);
    let metrics_before = process_metrics(pid);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    assert!(!metrics_before.starts_with("unavailable:"));
    runtime.signal("-TERM");
    assert!(runtime.wait().success());
    let marker_after = marker_raw(&directory);
    let log = runtime_log(&directory);
    assert!(
        log.contains("signal_term"),
        "expected signal_term stop reason in runtime log:\n{log}"
    );
    let life = lifecycle_log(&directory);
    assert!(
        life.contains("event=stop ")
            && life.contains("reason=signal_term ")
            && life.contains("exit_code=0 "),
        "expected clean signal_term stop in lifecycle log:\n{life}"
    );
    #[cfg(unix)]
    assert!(
        life.contains(&format!("signal={}", libc::SIGTERM)),
        "expected signal={} in lifecycle log:\n{life}",
        libc::SIGTERM
    );
    let marker = read_marker(&directory);
    assert_eq!(field_str(&marker, "state"), Some("stopped"));
    assert_eq!(field_str(&marker, "stopReason"), Some("signal_term"));
    assert_eq!(field_f64(&marker, "consecutiveAbnormal"), Some(0.0));
    println!(
        "signal_term_evidence version={version} metrics=({metrics_before}) marker_before={marker_before} marker_after={marker_after}"
    );
}

#[test]
fn managed_service_records_clean_stop_unexpected_kill_and_crash_loop() {
    let directory = Directory::new();

    // 1. Clean start & client_stop with genuine binary version
    let t0 = Instant::now();
    let (mut runtime, url, password, id, pid1, version) = start_real_service(&directory);
    let cold_ms = t0.elapsed().as_millis();
    let metrics_1 = process_metrics(pid1);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    assert!(!metrics_1.starts_with("unavailable:"));
    let clean_marker_running = marker_raw(&directory);
    let stop_body = format!(r#"{{"instanceID":"{id}"}}"#);
    assert_eq!(
        request(&url, "/api/service/stop", &password, Some(&stop_body)).0,
        200
    );
    assert!(runtime.wait().success());
    let clean_marker_stopped = marker_raw(&directory);
    let life_path = lifecycle_log_path(&directory);
    assert!(life_path.exists(), "missing runtime-lifecycle.log");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&life_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(run_marker_path(&directory))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    let life = lifecycle_log(&directory);
    assert!(
        life.contains("event=start ") && life.contains(&format!("version={version} ")),
        "{life}"
    );
    assert!(
        life.contains("event=stop ")
            && life.contains("reason=client_stop ")
            && life.contains("exit_code=0"),
        "{life}"
    );
    assert!(
        !life.contains(&password),
        "password leaked into lifecycle log"
    );
    assert!(!life.contains(&url), "url leaked into lifecycle log");
    assert!(
        !life.contains(&directory.0.display().to_string()),
        "directory path leaked into lifecycle log"
    );

    // 2. Controlled abnormal termination (SIGKILL) and genuine restart detection
    let mut prev_pid = 0;
    let mut restart_ms = 0;
    for kill_round in 1..=3u32 {
        let t_start = Instant::now();
        let (mut runtime, _url, _password, _id, pid, round_version) =
            start_real_service(&directory);
        assert_eq!(round_version, version);
        restart_ms = t_start.elapsed().as_millis();
        let life = lifecycle_log(&directory);
        if kill_round > 1 {
            let expected_count = format!("consecutive_abnormal={}", kill_round - 1);
            assert!(
                life.contains(&expected_count),
                "round {kill_round}: expected {expected_count} in lifecycle log:\n{life}"
            );
            assert!(
                life.contains(&format!("previous_pid={prev_pid} ")),
                "round {kill_round}: expected previous_pid={prev_pid} in lifecycle log:\n{life}"
            );
            assert!(
                life.contains("category=unexpected_exit ")
                    && life.contains("stale_registration=true ")
                    && life.contains("version_changed=false "),
                "round {kill_round}: unexpected previous_unclean fields:\n{life}"
            );
        }
        prev_pid = pid;
        runtime.signal("-KILL");
        let status = runtime.wait();
        assert!(!status.success(), "SIGKILL must produce non-success exit");
        let killed_marker = read_marker(&directory);
        assert_eq!(
            field_str(&killed_marker, "state"),
            Some("running"),
            "SIGKILL should leave marker in running state"
        );
    }

    let marker_before_loop = marker_raw(&directory);

    // 4th start observes crash loop (consecutive_abnormal=3, crash_loop=true)
    let (mut runtime, url, password, id, pid_loop, loop_version) = start_real_service(&directory);
    assert_eq!(loop_version, version);
    let metrics_after_loop = process_metrics(pid_loop);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    assert!(!metrics_after_loop.starts_with("unavailable:"));
    let marker_in_loop = marker_raw(&directory);
    let life = lifecycle_log(&directory);
    assert!(
        life.contains("consecutive_abnormal=3 ") && life.contains("crash_loop=true"),
        "expected crash loop marker after 3 consecutive SIGKILLs:\n{life}"
    );
    let rlog = runtime_log(&directory);
    assert!(
        rlog.contains("previous managed runtime did not shut down cleanly"),
        "expected warning in runtime log:\n{rlog}"
    );
    let run_loop = run_from_log(&life, pid_loop).unwrap();
    assert!(!run_loop.is_empty());

    // Clean stop resets abnormal counter
    let stop_body = format!(r#"{{"instanceID":"{id}"}}"#);
    assert_eq!(
        request(&url, "/api/service/stop", &password, Some(&stop_body)).0,
        200
    );
    assert!(runtime.wait().success());
    let marker_after_reset = read_marker(&directory);
    assert_eq!(field_str(&marker_after_reset, "state"), Some("stopped"));
    assert_eq!(
        field_f64(&marker_after_reset, "consecutiveAbnormal"),
        Some(0.0)
    );
    let marker_after_reset_raw = marker_raw(&directory);

    println!(
        "lifecycle_metrics version={version} cold_ms={cold_ms} restart_ms={restart_ms} initial=({metrics_1}) after_loop=({metrics_after_loop})"
    );
    println!("clean_marker_running={clean_marker_running}");
    println!("clean_marker_stopped={clean_marker_stopped}");
    println!("marker_before_loop={marker_before_loop}");
    println!("marker_in_loop={marker_in_loop}");
    println!("marker_after_reset={marker_after_reset_raw}");
    println!("lifecycle_log_begin\n{life}lifecycle_log_end");
}

#[test]
fn synthetic_version_upgrade_and_pid_reuse_markers() {
    let directory = Directory::new();

    // Synthetic version upgrade boundary (test-v1 -> test-v2)
    let (mut runtime, url, password, id, _pid_init) = start_service(&directory, "test-v1");
    let stop_body = format!(r#"{{"instanceID":"{id}"}}"#);
    assert_eq!(
        request(&url, "/api/service/stop", &password, Some(&stop_body)).0,
        200
    );
    assert!(runtime.wait().success());

    let (mut runtime, url, password, id, _pid_up) = start_service(&directory, "test-v2");
    let life = lifecycle_log(&directory);
    assert!(
        life.contains("upgraded_from=test-v1"),
        "expected upgraded_from=test-v1 in lifecycle log:\n{life}"
    );
    let marker = read_marker(&directory);
    assert_eq!(field_f64(&marker, "consecutiveAbnormal"), Some(0.0));
    let stop_body = format!(r#"{{"instanceID":"{id}"}}"#);
    assert_eq!(
        request(&url, "/api/service/stop", &password, Some(&stop_body)).0,
        200
    );
    assert!(runtime.wait().success());

    // Synthetic PID reuse detection (current live test process PID in invented running marker)
    let fake_marker = format!(
        r#"{{"run":"deadbeef","pid":{},"version":"test-v2","channel":"local","startedAtMs":1,"state":"running","consecutiveAbnormal":0}}"#,
        std::process::id()
    );
    std::fs::write(run_marker_path(&directory), fake_marker).unwrap();
    let (mut runtime, url, password, id, _pid_reuse) = start_service(&directory, "test-v2");
    let life = lifecycle_log(&directory);
    assert!(
        life.contains("previous_run=deadbeef ") && life.contains("pid_reused=true"),
        "expected pid_reused=true for live non-owner PID:\n{life}"
    );
    let stop_body = format!(r#"{{"instanceID":"{id}"}}"#);
    assert_eq!(
        request(&url, "/api/service/stop", &password, Some(&stop_body)).0,
        200
    );
    assert!(runtime.wait().success());
}
