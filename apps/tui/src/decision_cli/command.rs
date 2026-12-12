use super::{Result, error, family};
use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use std::{path::PathBuf, time::Duration};

pub(super) const DEFAULT_TIMEOUT: u64 = 300;
pub(super) const MAX_SEQ: u64 = 9_007_199_254_740_991;
pub(super) const MAX_PAGES: usize = 32_768;

fn flag(name: &'static str) -> Arg {
    Arg::new(name).long(name).action(ArgAction::SetTrue)
}

pub(super) fn command() -> Command {
    let count = |name: &'static str| {
        Arg::new(name)
            .long(name)
            .allow_negative_numbers(true)
            .value_parser(value_parser!(i64))
    };
    Command::new("ycoding decision")
        .about("Inspect pending decisions across all Sessions and Locations")
        .arg(Arg::new("server").long("server").global(true).conflicts_with("standalone"))
        .arg(flag("standalone").global(true))
        .subcommand_required(true)
        .subcommand(Command::new("list").about("List pending decisions and their exact API commands").arg(flag("json")))
        .subcommand(Command::new("watch").about("Wait until a Session needs a decision or its execution settles")
            .arg(Arg::new("session").required(true).help("Session ID to watch"))
            .arg(Arg::new("input").long("input").help("Admitted input ID whose execution completes the watch"))
            .arg(count("after").help("Read Session events after this sequence"))
            .arg(flag("family").help("Watch root work and descendant execution and decisions"))
            .arg(flag("follow").help("Continuously observe a family until cancelled; emit IDs-only JSON lines"))
            .arg(Arg::new("state").long("state").value_parser(value_parser!(PathBuf)).help("Private follow state file; requires --family --follow"))
            .arg(count("max-readers").help("Maximum live Session readers for follow (1-64, default 16); other members use global invalidations and retained replay"))
            .arg(count("max-pages").help("Maximum pages per follow discovery or task reconciliation (1-32768, default 32768)"))
            .arg(Arg::new("deliver").long("deliver").action(ArgAction::Append).help("Dot thread ID, or dot for the current root conversation (repeatable, up to 8); requires --family --follow"))
            .arg(Arg::new("checkpoint").long("checkpoint").help("Resume a family watch from its checkpoint"))
            .arg(count("timeout").help("Seconds before one-shot progress, or between follow heartbeats (1-3600)"))
            .arg(flag("json")))
}

pub(super) struct Options {
    pub id: String,
    pub input: Option<String>,
    pub after: Option<u64>,
    pub checkpoint: Option<String>,
    pub family: bool,
    pub timeout: Duration,
    pub server: Option<String>,
    pub standalone: bool,
    pub json: bool,
}

pub(super) struct Follow {
    pub state: Option<PathBuf>,
    pub targets: Vec<String>,
    pub readers: usize,
    pub pages: usize,
}

impl Options {
    pub fn parse(
        args: &ArgMatches,
        server: Option<String>,
        standalone: bool,
    ) -> Result<(Self, Option<Follow>)> {
        let text = |key| args.get_one::<String>(key).cloned();
        let number = |key| args.get_one::<i64>(key).copied();
        let enabled = args.get_flag("follow");
        let family = args.get_flag("family");
        let state = args.get_one::<PathBuf>("state").cloned();
        let mut targets: Vec<_> = args
            .get_many::<String>("deliver")
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        let input = text("input");
        let after = number("after");
        let checkpoint = text("checkpoint");
        let id = text("session").ok_or_else(|| error("A Session ID is required"))?;
        let timeout = number("timeout").unwrap_or(DEFAULT_TIMEOUT as i64);
        if enabled && !family {
            return Err(error("--follow requires --family"));
        }
        if !enabled && state.is_some() {
            return Err(error("--state requires --follow"));
        }
        if !enabled && (number("max-readers").is_some() || number("max-pages").is_some()) {
            return Err(error("--max-readers and --max-pages require --follow"));
        }
        let readers = number("max-readers").unwrap_or(16);
        let pages = number("max-pages").unwrap_or(MAX_PAGES as i64);
        if !(1..=64).contains(&readers) {
            return Err(error("--max-readers must be between 1 and 64"));
        }
        if !(1..=MAX_PAGES as i64).contains(&pages) {
            return Err(error("--max-pages must be between 1 and 32768"));
        }
        if !enabled && !targets.is_empty() {
            return Err(error("--deliver requires --follow"));
        }
        if targets.len() > 8 {
            return Err(error("--deliver accepts at most 8 targets"));
        }
        if !targets.iter().all(|id| thread_id(id)) {
            return Err(error("--deliver requires a Dot thread ID"));
        }
        if enabled && (input.is_some() || after.is_some() || checkpoint.is_some()) {
            return Err(error(
                "--follow cannot use --input, --after or --checkpoint",
            ));
        }
        if id.trim().is_empty() {
            return Err(error("A Session ID is required"));
        }
        if input.as_ref().is_some_and(|value| value.trim().is_empty()) {
            return Err(error("--input requires an input ID"));
        }
        if after.is_some_and(|value| !(0..=MAX_SEQ as i64).contains(&value)) {
            return Err(error("--after must be a nonnegative sequence"));
        }
        if !(1..=3600).contains(&timeout) {
            return Err(error("--timeout must be between 1 and 3600 seconds"));
        }
        let after = after.map(|seq| seq as u64);
        if let Some(raw) = &checkpoint {
            if !family {
                return Err(error("--checkpoint requires --family"));
            }
            family::Checkpoint::decode(raw, &id, after)?;
        }
        if enabled && !session_id(&id) {
            return Err(error("Invalid follow root ID"));
        }
        targets.sort();
        targets.dedup();
        Ok((
            Self {
                id,
                input,
                after,
                checkpoint,
                family,
                timeout: Duration::from_secs(timeout as u64),
                server,
                standalone,
                json: args.get_flag("json"),
            },
            enabled.then_some(Follow {
                state,
                targets,
                readers: readers as usize,
                pages: pages as usize,
            }),
        ))
    }

    pub fn resume(
        &self,
        after: Option<u64>,
        checkpoint: Option<&str>,
        with_input: bool,
    ) -> Vec<String> {
        let mut args = ["ycoding", "decision", "watch", &self.id]
            .map(str::to_owned)
            .to_vec();
        if self.family {
            args.push("--family".into());
        }
        if let Some(input) = self.input.as_deref().filter(|_| with_input) {
            args.extend(["--input".into(), input.into()]);
        }
        if let Some(after) = after {
            args.extend(["--after".into(), after.to_string()]);
        }
        if let Some(checkpoint) = checkpoint {
            args.extend(["--checkpoint".into(), checkpoint.into()]);
        }
        if let Some(server) = &self.server {
            args.extend(["--server".into(), server.clone()]);
        }
        if self.standalone {
            args.push("--standalone".into());
        }
        if self.timeout.as_secs() != DEFAULT_TIMEOUT {
            args.extend(["--timeout".into(), self.timeout.as_secs().to_string()]);
        }
        if self.json {
            args.push("--json".into());
        }
        args
    }
}

pub(super) fn identifier(value: &str) -> bool {
    let mut bytes = value.bytes();
    value.len() <= 256
        && bytes
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(super) fn session_id(value: &str) -> bool {
    value.starts_with("ses") && identifier(value)
}

pub(super) fn thread_id(value: &str) -> bool {
    value.encode_utf16().count() <= 256
        && !value.trim().is_empty()
        && !value.chars().any(|c| matches!(c, '\0'..='\x1f' | '\x7f'))
}
