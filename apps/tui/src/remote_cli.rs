use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{self, BufRead, Write},
    process::ExitCode,
    time::Duration,
};
use ycoding_client::{Client, Scope};

const DEFAULT_RELAY: &str = "https://ycoding.althenia.app";
const CONNECT_DEADLINE: Duration = Duration::from_secs(60);
const CONNECT_POLL: Duration = Duration::from_millis(500);
const SESSION_PAGES: usize = 20;
const NOT_ENROLLED: &str = "Enroll this device first: ycoding remote enroll <enrollmentID>.";

#[derive(Debug, PartialEq)]
enum Action {
    Enroll {
        enrollment_id: String,
        name: Option<String>,
        relay: String,
        replace: bool,
    },
    Connect {
        relay: Option<String>,
    },
    Disconnect,
    Status,
    Sessions,
}

#[derive(Debug, PartialEq)]
struct Options {
    server: Option<String>,
    standalone: bool,
    action: Action,
}

fn error(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn command() -> clap::Command {
    use clap::{Arg, ArgAction, Command};
    let relay = || {
        Arg::new("relay")
            .long("relay")
            .value_name("origin")
            .help("Relay origin")
    };
    Command::new("ycoding remote")
        .about("Enroll this machine and control its remote connection")
        .disable_version_flag(true)
        .subcommand_required(true)
        .arg(
            Arg::new("server")
                .long("server")
                .value_name("url")
                .global(true)
                .conflicts_with("standalone")
                .help("Connect to this server"),
        )
        .arg(
            Arg::new("standalone")
                .long("standalone")
                .global(true)
                .action(ArgAction::SetTrue)
                .help("Run with a private server"),
        )
        .subcommand(
            Command::new("enroll")
                .about("Enroll this machine; the one-use code is read at a prompt, never from argv")
                .arg(Arg::new("enrollmentID").required(true))
                .arg(
                    Arg::new("name")
                        .long("name")
                        .value_name("name")
                        .help("Device name (default: host name)"),
                )
                .arg(relay().help(format!("Relay origin (default: {DEFAULT_RELAY})")))
                .arg(
                    Arg::new("replace")
                        .long("replace")
                        .action(ArgAction::SetTrue)
                        .help("Replace an existing enrollment"),
                ),
        )
        .subcommand(
            Command::new("connect")
                .about("Turn on the remote connection and return once it is on")
                .arg(relay().help("Require this enrolled relay origin")),
        )
        .subcommand(Command::new("disconnect").about("Turn off the remote connection"))
        .subcommand(
            Command::new("status")
                .about("Show device enrollment, Session access and the connection state"),
        )
        .subcommand(
            Command::new("sessions").about("List Sessions available to the enrolled machine owner"),
        )
}

fn parse(args: Vec<OsString>) -> Result<Options, clap::Error> {
    let matches = command()
        .try_get_matches_from(std::iter::once(OsString::from("ycoding remote")).chain(args))?;
    let text = |args: &clap::ArgMatches, name: &str| args.get_one::<String>(name).cloned();
    let action = match matches.subcommand() {
        Some(("enroll", args)) => Action::Enroll {
            enrollment_id: text(args, "enrollmentID").unwrap_or_default(),
            name: text(args, "name"),
            relay: text(args, "relay").unwrap_or_else(|| DEFAULT_RELAY.into()),
            replace: args.get_flag("replace"),
        },
        Some(("connect", args)) => Action::Connect {
            relay: text(args, "relay"),
        },
        Some(("disconnect", _)) => Action::Disconnect,
        Some(("status", _)) => Action::Status,
        _ => Action::Sessions,
    };
    Ok(Options {
        server: text(&matches, "server"),
        standalone: matches.get_flag("standalone"),
        action,
    })
}

pub(crate) fn run(args: Vec<OsString>) -> ExitCode {
    let options = match parse(args) {
        Ok(options) => options,
        Err(error) => {
            let code = error.exit_code();
            let _ = error.print();
            return ExitCode::from(code as u8);
        }
    };
    match execute(options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!(
                "ycoding: {}",
                crate::terminal_text::safe(&error.to_string())
            );
            ExitCode::FAILURE
        }
    }
}

fn execute(options: Options) -> io::Result<()> {
    let code = match &options.action {
        Action::Enroll { relay, .. } => {
            origin(relay)?;
            Some(read_code()?)
        }
        Action::Connect { relay: Some(relay) } => {
            origin(relay)?;
            None
        }
        _ => None,
    };
    let (notify, triggered) = async_channel::bounded::<()>(1);
    let _handlers = ycoding_crash::signals::install(&[libc::SIGINT, libc::SIGTERM], move || {
        let _ = notify.try_send(());
    })?;
    let runtime = compio::runtime::Runtime::new()?;
    runtime.block_on(async {
        use futures_util::{FutureExt as _, select_biased};
        let stop = async move {
            let _ = triggered.recv().await;
        }
        .fuse();
        let mut stop = std::pin::pin!(stop);
        let standalone = options.standalone;
        let args = crate::launch::Arguments::operator(options.server, standalone);
        let location = args.location()?;
        let Some((mut target, _, _)) =
            crate::launch::Target::prepare(args, location, stop.as_mut()).await?
        else {
            return Err(error("interrupted"));
        };
        let result = async {
            let client = select_biased! {
                _ = stop.as_mut() => return Err(error("interrupted")),
                client = target.connect_operator().fuse() => client?,
            };
            let result = select_biased! {
                _ = stop.as_mut() => Err(error("interrupted")),
                result = perform(&client, options.action, code).fuse() => result,
            };
            if standalone && result.as_ref().is_ok_and(|connected| *connected) {
                println!("Keeping the private server's remote connection on until Ctrl-C.");
                stop.as_mut().await;
            }
            let closed = client.shutdown().await.map_err(io::Error::other);
            result.and(closed).map(|_| ())
        }
        .await;
        let closed = target.close().await;
        result.and(closed)
    })
}

async fn perform(client: &Client, action: Action, code: Option<String>) -> io::Result<bool> {
    match action {
        Action::Enroll {
            enrollment_id,
            name,
            relay,
            replace,
        } => {
            let code = code.ok_or_else(|| error("An enrollment code is required"))?;
            let request = enrollment(&enrollment_id, name.as_deref(), &relay, replace, &code)?;
            let device = machine(client, "remote.enroll", request).await?;
            println!("{}", enrolled(&device["data"]));
            println!("Run ycoding remote connect to turn on the connection.");
        }
        Action::Connect { relay } => {
            let current = machine(client, "remote.get", json!({})).await?;
            admit_connect(&current["data"], relay.as_deref())?;
            let mut state =
                machine(client, "remote.set", json!({"payload":{"enabled":true}})).await?;
            let deadline = std::time::Instant::now() + CONNECT_DEADLINE;
            loop {
                match settled(&state["data"]) {
                    Some(result) => {
                        result.map_err(error)?;
                        println!("Remote connection: on");
                        return Ok(true);
                    }
                    None if std::time::Instant::now() >= deadline => {
                        return Err(error(format!(
                            "Remote connection is still connecting after {} seconds{}. It keeps retrying; check ycoding remote status.",
                            CONNECT_DEADLINE.as_secs(),
                            message(&state["data"])
                                .map(|message| format!(": {message}"))
                                .unwrap_or_default()
                        )));
                    }
                    None => {
                        compio::time::sleep(CONNECT_POLL).await;
                        state = machine(client, "remote.get", json!({})).await?;
                    }
                }
            }
        }
        Action::Disconnect => {
            let state = machine(client, "remote.set", json!({"payload":{"enabled":false}})).await?;
            println!("{}", connection(&state["data"]));
        }
        Action::Status => {
            let state = machine(client, "remote.get", json!({})).await?;
            print!("{}", status(&state["data"]));
        }
        Action::Sessions => {
            let mut items = Vec::new();
            let mut cursor: Option<String> = None;
            for _ in 0..SESSION_PAGES {
                let mut query = json!({"parentID":null,"limit":100,"order":"desc"});
                if let Some(cursor) = &cursor {
                    query["cursor"] = json!(cursor);
                }
                let page = machine(client, "session.list", json!({"query":query})).await?;
                items.extend(
                    page["data"]["data"]
                        .as_array()
                        .ok_or_else(|| error("Invalid Session list"))?
                        .iter()
                        .cloned(),
                );
                cursor = page["data"]["cursor"]["next"].as_str().map(str::to_owned);
                if cursor.is_none() {
                    break;
                }
            }
            print!("{}", sessions(&items));
        }
    }
    io::stdout().flush()?;
    Ok(false)
}

async fn machine(client: &Client, operation: &str, request: Value) -> io::Result<Value> {
    let result = client
        .call(operation, Scope::Machine, crate::wire::encode(request))
        .await
        .map_err(|failure| match failure {
            ycoding_client::Error::Server { type_name, payload } => error(
                crate::wire::decode(payload)
                    .map(|value| server_failure(&type_name, &value))
                    .unwrap_or(type_name),
            ),
            failure => io::Error::other(failure),
        })?;
    crate::wire::decode(result)
}

fn origin(text: &str) -> io::Result<String> {
    let invalid = || {
        error(format!(
            "Invalid relay origin: {text}. Use an https origin such as {DEFAULT_RELAY}"
        ))
    };
    let url = url::Url::parse(text.trim()).map_err(|_| invalid())?;
    let origin = url.origin();
    if !origin.is_tuple() || !matches!(url.scheme(), "https" | "http") {
        return Err(invalid());
    }
    Ok(origin.ascii_serialization())
}

fn read_code() -> io::Result<String> {
    let line = if unsafe { libc::isatty(libc::STDIN_FILENO) } == 1 {
        hidden_line("Enrollment code: ")?
    } else {
        let mut line = String::new();
        io::stdin().lock().read_line(&mut line)?;
        line
    };
    code(&line)
}

fn hidden_line(prompt: &str) -> io::Result<String> {
    let mut saved = unsafe { std::mem::zeroed::<libc::termios>() };
    if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut saved) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut hidden = saved;
    hidden.c_lflag &= !libc::ECHO;
    hidden.c_lflag |= libc::ECHONL;
    let mut stderr = io::stderr().lock();
    write!(stderr, "{prompt}")?;
    stderr.flush()?;
    if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &hidden) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut line = String::new();
    let read = io::stdin().lock().read_line(&mut line);
    unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &saved) };
    read?;
    Ok(line)
}

fn code(line: &str) -> io::Result<String> {
    let code = line.trim().to_ascii_uppercase();
    if code.is_empty() {
        return Err(error("An enrollment code is required"));
    }
    Ok(code)
}

fn enrollment(
    enrollment_id: &str,
    name: Option<&str>,
    relay: &str,
    replace: bool,
    code: &str,
) -> io::Result<Value> {
    let mut payload = json!({
        "relayOrigin": origin(relay)?,
        "enrollmentID": enrollment_id.trim(),
        "code": code,
    });
    if let Some(name) = name.map(str::trim).filter(|name| !name.is_empty()) {
        payload["name"] = json!(name);
    }
    if replace {
        payload["replace"] = json!(true);
    }
    Ok(json!({ "payload": payload }))
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}

fn message(state: &Value) -> Option<&str> {
    state["message"]
        .as_str()
        .filter(|message| !message.is_empty())
}

fn enrolled(device: &Value) -> String {
    format!(
        "Enrolled {} ({}) with {}.",
        text(device, "name"),
        text(device, "deviceID"),
        text(device, "relayOrigin")
    )
}

fn admit_connect(state: &Value, relay: Option<&str>) -> io::Result<()> {
    let device = &state["device"];
    if !device.is_object() {
        return Err(error(NOT_ENROLLED));
    }
    if let Some(relay) = relay {
        let requested = origin(relay)?;
        let enrolled = text(device, "relayOrigin");
        if origin(enrolled).ok().as_deref() != Some(requested.as_str()) {
            return Err(error(format!(
                "This device is enrolled with {enrolled}, not {requested}. Enroll again with ycoding remote enroll <enrollmentID> --relay {requested} --replace."
            )));
        }
    }
    Ok(())
}

fn settled(state: &Value) -> Option<Result<(), String>> {
    match text(state, "state") {
        "on" => Some(Ok(())),
        "error" => Some(Err(format!(
            "Remote connection failed: {}",
            message(state).unwrap_or("the runtime reported an error")
        ))),
        "off" => Some(Err(
            "Remote connection turned off before it connected".into()
        )),
        _ => None,
    }
}

fn connection(state: &Value) -> String {
    let current = match text(state, "state") {
        "" => "unknown",
        state => state,
    };
    match message(state) {
        Some(message) => format!("Remote connection: {current} ({message})"),
        None => format!("Remote connection: {current}"),
    }
}

fn status(state: &Value) -> String {
    let device = &state["device"];
    let mut lines = Vec::new();
    if device.is_object() {
        lines.push(format!(
            "Device: {} ({})",
            text(device, "name"),
            text(device, "deviceID")
        ));
        lines.push(format!("Relay: {}", text(device, "relayOrigin")));
        lines.push(format!(
            "Credential: {}",
            text(device, "credentialState").replace('_', " ")
        ));
    } else {
        lines.push("Device: not enrolled".into());
        lines.push(NOT_ENROLLED.into());
    }
    lines.push(connection(state));
    if device.is_object() {
        lines.push(
            match text(state, "state") {
                "on" => "Session access: the enrolled owner can reach every existing and future Session on this backend",
                _ => "Session access: the enrolled owner gets every existing and future Session on this backend while the connection is on",
            }
            .into(),
        );
    }
    lines.iter().map(|line| format!("{line}\n")).collect()
}

fn sessions(items: &[Value]) -> String {
    if items.is_empty() {
        return "No Sessions.\n".into();
    }
    items
        .iter()
        .map(|item| {
            let title = match text(item, "title") {
                "" => "(untitled)",
                title => title,
            };
            format!(
                "{}  {}  {}\n",
                text(item, "id"),
                crate::terminal_text::safe(title),
                text(&item["location"], "directory")
            )
        })
        .collect()
}

fn server_failure(type_name: &str, value: &Value) -> String {
    let code = text(value, "code");
    let described = match (text(value, "_tag"), code) {
        ("RemoteEnrollmentError", "invalid_origin") => {
            Some("The relay origin is not a valid https origin.")
        }
        ("RemoteEnrollmentError", "invalid_code") => Some(
            "The enrollment code is invalid. Enter the one-use code exactly as shown, like ABCD-EFGH-JKLM-NPQR-STUV.",
        ),
        ("RemoteEnrollmentError", "already_enrolled") => Some(
            "This machine is already enrolled. Run ycoding remote status, or pass --replace to enroll it again.",
        ),
        ("RemoteEnrollmentError", "relay_rejected") => Some(
            "The relay rejected the enrollment. The code may be expired or already used; create a new enrollment in Settings, Devices.",
        ),
        ("RemoteEnrollmentError", "relay_unavailable") => {
            Some("The relay could not be reached. Check the relay origin and network, then retry.")
        }
        ("RemoteEnrollmentError", "key_failed") => Some("The device key could not be generated."),
        ("RemoteEnrollmentError", "store_failed") => {
            Some("The device enrollment could not be saved in the YCoding state directory.")
        }
        ("RemoteEnrollmentPartialFailure", _) => Some(
            "The relay enrolled this device but it could not be saved locally. Create a new enrollment and run ycoding remote enroll again with --replace.",
        ),
        _ => None,
    };
    if let Some(described) = described {
        return described.into();
    }
    message(value)
        .map(str::to_owned)
        .unwrap_or_else(|| match text(value, "_tag") {
            "" => type_name.to_owned(),
            tag => tag.to_owned(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(args: &[&str]) -> Options {
        parse(args.iter().map(OsString::from).collect()).unwrap()
    }

    #[test]
    fn remote_cli_parses_enroll_with_global_server_flags_in_either_position() {
        let expected = Options {
            server: Some("http://127.0.0.1:4096".into()),
            standalone: false,
            action: Action::Enroll {
                enrollment_id: "enr_Nkbs3X0dZqZT6Zvj".into(),
                name: None,
                relay: "https://ycoding.althenia.app".into(),
                replace: false,
            },
        };
        assert_eq!(
            options(&[
                "enroll",
                "enr_Nkbs3X0dZqZT6Zvj",
                "--relay",
                "https://ycoding.althenia.app",
                "--server",
                "http://127.0.0.1:4096",
            ]),
            expected
        );
        assert_eq!(
            options(&[
                "--server",
                "http://127.0.0.1:4096",
                "enroll",
                "enr_Nkbs3X0dZqZT6Zvj"
            ]),
            expected
        );
        assert_eq!(
            options(&[
                "connect",
                "--standalone",
                "--relay",
                "https://relay.example"
            ]),
            Options {
                server: None,
                standalone: true,
                action: Action::Connect {
                    relay: Some("https://relay.example".into())
                },
            }
        );
        for (args, action) in [
            ("disconnect", Action::Disconnect),
            ("status", Action::Status),
            ("sessions", Action::Sessions),
        ] {
            assert_eq!(options(&[args]).action, action);
        }
    }

    #[test]
    fn remote_cli_rejects_a_code_argument_and_conflicting_targets() {
        for args in [
            vec!["enroll"],
            vec!["enroll", "enr_x", "ABCD-EFGH-JKLM-NPQR-STUV"],
            vec!["enroll", "enr_x", "--code", "ABCD-EFGH-JKLM-NPQR-STUV"],
            vec!["status", "--server", "http://127.0.0.1:1", "--standalone"],
            vec!["meeting"],
            vec![],
        ] {
            assert!(
                parse(args.iter().map(OsString::from).collect()).is_err(),
                "{args:?}"
            );
        }
        let help = parse(vec!["--help".into()]).unwrap_err();
        assert_eq!(help.kind(), clap::error::ErrorKind::DisplayHelp);
        let usage = command().render_long_help().to_string();
        for name in ["enroll", "connect", "disconnect", "status", "sessions"] {
            assert!(usage.contains(name), "{usage}");
        }
    }

    #[test]
    fn remote_cli_enrollment_payload_normalizes_origin_code_and_optional_fields() {
        assert_eq!(
            enrollment(
                " enr_x ",
                Some(" Laptop "),
                "https://ycoding.althenia.app/",
                true,
                &code(" abcd-efgh-jklm-npqr-stuv\n").unwrap()
            )
            .unwrap(),
            json!({"payload":{
                "relayOrigin":"https://ycoding.althenia.app",
                "enrollmentID":"enr_x",
                "code":"ABCD-EFGH-JKLM-NPQR-STUV",
                "name":"Laptop",
                "replace":true
            }})
        );
        assert_eq!(
            enrollment("enr_x", Some(" "), "https://relay.example", false, "CODE").unwrap(),
            json!({"payload":{"relayOrigin":"https://relay.example","enrollmentID":"enr_x","code":"CODE"}})
        );
        assert!(code("  \n").is_err());
        for relay in ["relay.example", "ftp://relay.example", "not a url"] {
            assert!(origin(relay).is_err(), "{relay}");
        }
    }

    #[test]
    fn remote_cli_connect_requires_enrollment_and_a_matching_relay() {
        let device = json!({"state":"off","device":{"deviceID":"dev_1","name":"Laptop","relayOrigin":"https://ycoding.althenia.app","enrolledAt":1,"credentialState":"valid"}});
        assert_eq!(
            admit_connect(&json!({"state":"off"}), None)
                .unwrap_err()
                .to_string(),
            NOT_ENROLLED
        );
        admit_connect(&device, None).unwrap();
        admit_connect(&device, Some("https://ycoding.althenia.app/")).unwrap();
        let mismatch = admit_connect(&device, Some("https://relay.example"))
            .unwrap_err()
            .to_string();
        assert!(
            mismatch.contains("enrolled with https://ycoding.althenia.app"),
            "{mismatch}"
        );
        assert_eq!(settled(&json!({"state":"on"})), Some(Ok(())));
        assert_eq!(settled(&json!({"state":"connecting"})), None);
        assert_eq!(
            settled(&json!({"state":"error","message":"Relay origin mismatch"})),
            Some(Err("Remote connection failed: Relay origin mismatch".into()))
        );
        assert!(matches!(settled(&json!({"state":"off"})), Some(Err(_))));
    }

    #[test]
    fn remote_cli_renders_status_sessions_and_typed_enrollment_failures() {
        assert_eq!(
            status(
                &json!({"state":"on","device":{"deviceID":"dev_1","name":"Laptop","relayOrigin":"https://ycoding.althenia.app","enrolledAt":1,"credentialState":"not_authenticated"}})
            ),
            "Device: Laptop (dev_1)\nRelay: https://ycoding.althenia.app\nCredential: not authenticated\nRemote connection: on\nSession access: the enrolled owner can reach every existing and future Session on this backend\n"
        );
        assert_eq!(
            status(&json!({"state":"off"})),
            format!("Device: not enrolled\n{NOT_ENROLLED}\nRemote connection: off\n")
        );
        assert_eq!(
            connection(&json!({"state":"connecting","message":"Retrying in 4s"})),
            "Remote connection: connecting (Retrying in 4s)"
        );
        assert_eq!(
            sessions(&[
                json!({"id":"ses_1","title":"Fix enroll","location":{"directory":"/work/a"}}),
                json!({"id":"ses_2","title":"","location":{"directory":"/work/b"}}),
            ]),
            "ses_1  Fix enroll  /work/a\nses_2  (untitled)  /work/b\n"
        );
        assert_eq!(sessions(&[]), "No Sessions.\n");
        assert!(
            server_failure(
                "ycoding.v5.RemoteEnrollmentError",
                &json!({"_tag":"RemoteEnrollmentError","code":"already_enrolled"})
            )
            .contains("--replace")
        );
        assert_eq!(
            server_failure(
                "ycoding.v5.InvalidRequestError",
                &json!({"_tag":"InvalidRequestError","message":"A device name is required"})
            ),
            "A device name is required"
        );
        assert_eq!(
            server_failure("ycoding.v5.UnauthorizedError", &json!({})),
            "ycoding.v5.UnauthorizedError"
        );
    }
}
