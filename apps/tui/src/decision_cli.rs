mod command;
mod delivery;
mod family;
mod follow;
mod follow_state;
mod native;
mod text;
mod watch;

use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    io::{self, Write},
    process::ExitCode,
};
use ycoding_client::Client;

type Result<T> = io::Result<T>;
fn error(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

pub(crate) fn run(args: Vec<OsString>) -> ExitCode {
    let parsed = command::command()
        .try_get_matches_from(std::iter::once(OsString::from("ycoding decision")).chain(args));
    let args = match parsed {
        Ok(args) => args,
        Err(error) => {
            let code = error.exit_code();
            let _ = error.print();
            return ExitCode::from(code as u8);
        }
    };
    match execute(&args) {
        Ok(exit) => ExitCode::from(exit),
        Err(error) => {
            eprintln!("ycoding: {}", native::message(&error));
            ExitCode::FAILURE
        }
    }
}

fn execute(args: &clap::ArgMatches) -> Result<u8> {
    let server = args.get_one::<String>("server").cloned();
    let standalone = args.get_flag("standalone");
    let command = args
        .subcommand()
        .ok_or_else(|| error("A decision command is required"))?;
    let watch = match command {
        ("watch", args) => Some(command::Options::parse(args, server.clone(), standalone)?),
        _ => None,
    };
    let following = watch.as_ref().is_some_and(|(_, follow)| follow.is_some());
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
        let resolution = |failure| if following { follow_state::failure("observer-failed") } else { failure };
        let explicit = server.clone();
        let args = crate::launch::Arguments::operator(server, standalone);
        let location = args.location().map_err(resolution)?;
        let Some((mut target, location, _)) = crate::launch::Target::prepare(args, location, stop.as_mut()).await.map_err(resolution)? else { return Ok(0); };
        let result = async {
            let mut client = select_biased! {
                _ = stop.as_mut() => return Ok(0),
                client = target.connect_operator().fuse() => client.map_err(resolution)?,
            };
            if client.version() != crate::launch::VERSION {
                if following {
                    eprintln!("Warning: [server-version-mismatch] Native server version differs from this client; continuing without replacement.");
                } else if let Some(server) = &explicit {
                    eprintln!("Warning: Server at {server} has version {}; this client is {}. Continuing anyway.",client.version(),crate::launch::VERSION);
                }
            }
            let result = match watch {
                Some((options, Some(config))) => follow::run(&mut target, &mut client, location, options, config, stop.as_mut()).await,
                Some((options, None)) => select_biased! {
                    _ = stop.as_mut() => Ok(0),
                    result = watch::run(&mut target, &mut client, options).fuse() => result,
                },
                None => select_biased! {
                    _ = stop.as_mut() => Ok(0),
                    result = list(&client, command.1.get_flag("json")).fuse() => result,
                },
            };
            let closed = client.shutdown().await.map_err(io::Error::other).map_err(resolution);
            match result { Ok(code) => { closed?; Ok(code) }, Err(failure) => Err(failure) }
        }.await;
        let closed = target.close().await.map_err(resolution);
        match result { Ok(code) => { closed?; Ok(code) }, Err(failure) => Err(failure) }
    })
}

async fn list(client: &Client, json_output: bool) -> Result<u8> {
    let response = native::machine(client, "decision.list", json!({})).await?;
    let items = native::array(&response, "data")?;
    if json_output {
        write_line(&serde_json::to_string_pretty(items)?)?;
    } else {
        write_line(render(items)?.trim_end_matches('\n'))?;
    }
    Ok(0)
}

fn write_line(value: &str) -> Result<()> {
    let mut output = io::stdout().lock();
    writeln!(output, "{value}")?;
    output.flush()
}

fn bounded(value: &str, limit: usize) -> String {
    let mut remaining = limit;
    value
        .chars()
        .take_while(|c| {
            if c.len_utf16() > remaining {
                return false;
            }
            remaining -= c.len_utf16();
            true
        })
        .collect()
}

fn shell_command(args: &[impl AsRef<str>]) -> String {
    args.iter()
        .map(|arg| shell_arg(arg.as_ref()))
        .collect::<Vec<_>>()
        .join(" ")
}

struct Selection {
    decisions: Vec<Value>,
    oversized: Vec<Value>,
    omitted: usize,
}
impl Selection {
    fn actionable(&self) -> bool {
        !self.decisions.is_empty() || !self.oversized.is_empty()
    }
    fn write(self, value: &mut Value) {
        value["decisions"] = json!(self.decisions);
        if !self.oversized.is_empty() {
            value["oversized"] = json!(self.oversized);
        }
        if self.omitted != 0 {
            value["omitted"] = json!(self.omitted);
        }
    }
}
fn select_decisions<'a>(
    items: impl Iterator<Item = &'a Value>,
    json_output: bool,
) -> Result<Selection> {
    let mut seen = BTreeSet::new();
    let mut selection = Selection {
        decisions: Vec::new(),
        oversized: Vec::new(),
        omitted: 0,
    };
    let mut used = 0;
    for item in items {
        let kind = native::string(item, "kind")?;
        let id = native::string(item, "id")?;
        let session = native::string(item, "sessionID")?;
        if !seen.insert((kind, session, id)) {
            continue;
        }
        if seen.len() > 20 {
            selection.omitted += 1;
            continue;
        }
        let item_size = if json_output {
            item.to_string().len()
        } else {
            text::decision(item)?.len()
        };
        if used + item_size > 256 * 1024 {
            selection
                .oversized
                .push(json!({"kind":kind,"id":id,"sessionID":session}));
            continue;
        }
        used += item_size;
        selection.decisions.push(item.clone());
    }
    Ok(selection)
}

fn choices(item: &Value, sanitize: bool) -> Result<String> {
    let mut output = String::new();
    let sanitize = |value: &str| {
        if sanitize {
            text::line(value)
        } else {
            value.into()
        }
    };
    for choice in native::array(item, "decide")? {
        let args = native::array(choice, "argv")?
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .ok_or_else(|| error("invalid decision command"))
            })
            .collect::<Result<Vec<_>>>()?;
        output.push_str(&format!(
            "  {}{}: {}\n",
            sanitize(native::string(choice, "label")?),
            if choice["template"] == true {
                " [template]"
            } else {
                ""
            },
            shell_command(&args)
        ));
        if let Some(hint) = choice["hint"].as_str().filter(|hint| !hint.is_empty()) {
            output.push_str(&format!("    {}\n", sanitize(hint)));
        }
    }
    Ok(output)
}

fn render(items: &[Value]) -> io::Result<String> {
    let field = |value: &Value, key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| io::Error::other("invalid decision projection"))
    };
    let mut rows = Vec::new();
    for item in items {
        rows.push(vec![
            field(item, "kind")?,
            format!(
                "{} ({})",
                field(item, "sessionTitle")?,
                field(item, "sessionID")?
            ),
            field(item, "directory")?,
            field(item, "id")?,
            field(item, "summary")?,
        ]);
    }
    let headings = ["KIND", "SESSION", "DIRECTORY", "ID", "SUMMARY"];
    let widths: Vec<usize> = headings
        .iter()
        .enumerate()
        .map(|(i, heading)| {
            rows.iter()
                .map(|row| row[i].encode_utf16().count())
                .max()
                .unwrap_or(0)
                .max(heading.len())
        })
        .collect();
    let line = |row: &[String]| {
        row.iter()
            .enumerate()
            .map(|(i, value)| {
                let clean = value.replace(['\r', '\n', '\t', '\u{1b}'], " ");
                let padding = widths[i].saturating_sub(clean.encode_utf16().count());
                format!("{clean}{}", " ".repeat(padding))
            })
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_owned()
    };
    let mut output = format!(
        "{}\n",
        line(&headings.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    );
    for (row, item) in rows.iter().zip(items) {
        output.push_str(&format!("{}\n", line(row)));
        output.push_str(&choices(item, false)?);
    }
    if items.is_empty() {
        output.push_str("No pending decisions.\n");
    }
    Ok(output)
}

fn shell_arg(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_./=:-".contains(&c))
    {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_text_preserves_server_commands() {
        let items = vec![
            json!({"kind":"question","sessionTitle":"Title", "sessionID":"ses_test", "directory":"/tmp/a", "id":"q1", "summary":"choose", "decide":[{"label":"Reply", "argv":["ycoding", "api", "a'b", ""], "template":true, "hint":"Replace values"}]}),
        ];
        assert_eq!(
            render(&items).unwrap(),
            "KIND      SESSION           DIRECTORY  ID  SUMMARY\nquestion  Title (ses_test)  /tmp/a     q1  choose\n  Reply [template]: ycoding api 'a'\\''b' ''\n    Replace values\n"
        );
        assert_eq!(
            render(&[]).unwrap(),
            "KIND  SESSION  DIRECTORY  ID  SUMMARY\nNo pending decisions.\n"
        );
    }
}
