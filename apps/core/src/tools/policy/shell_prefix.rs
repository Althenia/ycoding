use ycoding_schema::{DomainEncode, LosslessString, stringify_json};

pub fn shell_targets(command: &str) -> (Vec<LosslessString>, Vec<LosslessString>) {
    shell_targets_for_platform(command, cfg!(windows))
}

pub fn shell_targets_for_platform(
    command: &str,
    windows: bool,
) -> (Vec<LosslessString>, Vec<LosslessString>) {
    if windows {
        return exact_line(command);
    }
    parse_posix(command).unwrap_or_else(|| exact_line(command))
}

fn exact_line(command: &str) -> (Vec<LosslessString>, Vec<LosslessString>) {
    let exact: LosslessString = command.into();
    (vec![exact.clone()], vec![exact])
}

pub(crate) fn command_scope(action: &str, resources: &[LosslessString]) -> Option<LosslessString> {
    if action != "shell" {
        return None;
    }
    let mut grants = resources
        .iter()
        .flat_map(|resource| {
            resource
                .as_str()
                .map_or_else(|| vec![resource.clone()], |line| shell_targets(line).1)
        })
        .collect::<Vec<_>>();
    grants.sort();
    grants.dedup();
    Some(crate::session::prompt_cache::sha256(&stringify_json(&grants.encode())).into())
}

pub(crate) fn canonical_segment(line: &str) -> Option<String> {
    if cfg!(windows) || !line.contains(['\'', '"', '\t', ' ']) {
        return None;
    }
    let tokens = tokenize(line)?;
    let command = tokens.first()?;
    let name = command.executable()?;
    let args = line[command.end..].trim_start_matches([' ', '\t']);
    if command.raw == name
        && (args.is_empty() || line[command.end..].strip_prefix(' ') == Some(args))
    {
        return None;
    }
    Some(if args.is_empty() {
        name.to_owned()
    } else {
        format!("{name} {args}")
    })
}

#[derive(Clone, Debug)]
struct Token<'a> {
    raw: &'a str,
    start: usize,
    end: usize,
    plain: bool,
    has_unquoted_glob: bool,
    has_expansion: bool,
    assignment_prefix: bool,
}

impl<'a> Token<'a> {
    fn literal(&self) -> Option<&'a str> {
        if self.has_expansion || self.has_unquoted_glob {
            return None;
        }
        if self.plain {
            return Some(self.raw);
        }
        let quote = self
            .raw
            .chars()
            .next()
            .filter(|c| matches!(c, '\'' | '"'))?;
        let word = self.raw.strip_prefix(quote)?.strip_suffix(quote)?;
        (!word.contains([quote, '\\'])).then_some(word)
    }

    fn executable(&self) -> Option<&'a str> {
        let name = self.literal()?;
        (!self.assignment_prefix
            && !name.is_empty()
            && !is_reserved_word(name)
            && !name.contains([
                '*', '?', '[', ']', '$', '`', ';', '|', '&', '<', '>', '(', ')',
            ])
            && !name.contains(char::is_whitespace))
        .then_some(name)
    }
}

fn changes_execution(token: &Token<'_>) -> bool {
    if !token.assignment_prefix {
        return false;
    }
    let name = token.raw.split('=').next().unwrap_or_default();
    matches!(
        name,
        "PATH"
            | "HOME"
            | "ENV"
            | "BASH_ENV"
            | "SHELLOPTS"
            | "ZDOTDIR"
            | "IFS"
            | "CDPATH"
            | "GIT_SSH"
            | "GIT_SSH_COMMAND"
            | "GIT_EXTERNAL_DIFF"
            | "GIT_EXEC_PATH"
            | "GIT_PAGER"
            | "NODE_OPTIONS"
            | "NODE_PATH"
            | "PYTHONPATH"
            | "PYTHONHOME"
            | "RUBYOPT"
            | "PERL5OPT"
            | "PAGER"
            | "LESSOPEN"
            | "LESSCLOSE"
    ) || ["LD_", "DYLD_", "GIT_CONFIG", "BASH_FUNC_"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

fn runs_program(name: &str, args: &[Token<'_>]) -> bool {
    let name = name.rsplit('/').next().unwrap_or(name);
    if matches!(
        name,
        "eval"
            | "exec"
            | "command"
            | "source"
            | "."
            | "sudo"
            | "doas"
            | "xargs"
            | "env"
            | "timeout"
            | "nice"
            | "nohup"
            | "export"
    ) {
        return true;
    }
    for arg in args {
        let Some(word) = arg.literal() else {
            if arg.raw.starts_with('-') {
                return true;
            }
            continue;
        };
        if word == "--" && name != "find" {
            break;
        }
        let option = word.split('=').next().unwrap_or_default();
        let short = option
            .strip_prefix('-')
            .filter(|v| !v.starts_with('-'))
            .unwrap_or_default();
        if match name {
            "bash" | "sh" | "zsh" | "dash" | "ksh" | "fish" => {
                short.contains('c') || option == "--command"
            }
            "node" | "nodejs" | "bun" | "ruby" | "perl" => {
                short.starts_with(['e', 'E', 'p'])
                    || matches!(option, "--eval" | "--print" | "--require" | "--import")
            }
            "rg" => option == "--pre",
            "find" => matches!(option, "-exec" | "-execdir" | "-ok" | "-okdir"),
            "git" => {
                matches!(
                    option,
                    "--exec-path" | "--upload-pack" | "--receive-pack" | "--ext-diff"
                ) || word.starts_with("alias.")
                    || word.starts_with("core.sshCommand=")
            }
            _ if name.starts_with("python") || name.starts_with("pypy") => short.contains('c'),
            _ => false,
        } {
            return true;
        }
    }
    false
}

fn parse_posix(command: &str) -> Option<(Vec<LosslessString>, Vec<LosslessString>)> {
    if command.trim().is_empty() || command.contains('\n') || command.contains('\r') {
        return None;
    }
    let segments = split_segments(command)?;
    if segments.is_empty() {
        return None;
    }
    let mut resources = Vec::with_capacity(segments.len());
    let mut always = Vec::new();
    for segment in segments {
        let (inner, prefix) = parse_segment(segment)?;
        resources.push(inner.into());
        let grant: LosslessString = format!("{prefix} *").into();
        if !always.contains(&grant) {
            always.push(grant);
        }
    }
    Some((resources, always))
}

fn split_segments(command: &str) -> Option<Vec<&str>> {
    let bytes = command.as_bytes();
    let len = bytes.len();
    let mut segments = Vec::new();
    let mut seg_start = 0;
    let mut i = 0;
    let mut quote: Option<u8> = None;
    let mut at_word_start = true;
    let mut brace_depths: Vec<bool> = Vec::new();

    while i < len {
        let b = bytes[i];
        match quote {
            Some(b'\'') => {
                if b == b'\'' {
                    quote = None;
                }
                i += 1;
            }
            Some(b'"') => {
                if b == b'\\' {
                    if i + 1 >= len {
                        return None;
                    }
                    i += 2;
                    continue;
                }
                if b == b'`' || (b == b'$' && bytes.get(i + 1) == Some(&b'(')) {
                    return None;
                }
                if b == b'"' {
                    quote = None;
                }
                i += 1;
            }
            Some(_) => unreachable!(),
            None => {
                if b == b'\\' {
                    if i + 1 >= len {
                        return None;
                    }
                    at_word_start = false;
                    i += 2;
                    continue;
                }
                if b == b'\'' || b == b'"' {
                    quote = Some(b);
                    at_word_start = false;
                    i += 1;
                    continue;
                }
                if b == b'`'
                    || b == b'<'
                    || b == b'>'
                    || b == b'('
                    || b == b')'
                    || (b == b'$' && bytes.get(i + 1) == Some(&b'('))
                {
                    return None;
                }
                if b == b'#' && at_word_start {
                    return None;
                }
                if b == b'{' {
                    brace_depths.push(false);
                    at_word_start = false;
                    i += 1;
                    continue;
                }
                if b == b'}' {
                    let expanded = brace_depths.pop()?;
                    if expanded {
                        return None;
                    }
                    at_word_start = false;
                    i += 1;
                    continue;
                }
                if (b == b',' || (b == b'.' && bytes.get(i + 1) == Some(&b'.')))
                    && let Some(top) = brace_depths.last_mut()
                {
                    *top = true;
                }
                if b == b';' {
                    if matches!(bytes.get(i + 1), Some(b';' | b'&')) {
                        return None;
                    }
                    let seg = command[seg_start..i].trim();
                    if seg.is_empty() {
                        return None;
                    }
                    segments.push(seg);
                    i += 1;
                    seg_start = i;
                    at_word_start = true;
                    continue;
                }
                if b == b'|' {
                    if bytes.get(i + 1) == Some(&b'&') {
                        return None;
                    }
                    let seg = command[seg_start..i].trim();
                    if seg.is_empty() {
                        return None;
                    }
                    segments.push(seg);
                    i += if bytes.get(i + 1) == Some(&b'|') {
                        2
                    } else {
                        1
                    };
                    seg_start = i;
                    at_word_start = true;
                    continue;
                }
                if b == b'&' {
                    if bytes.get(i + 1) != Some(&b'&') {
                        return None;
                    }
                    let seg = command[seg_start..i].trim();
                    if seg.is_empty() {
                        return None;
                    }
                    segments.push(seg);
                    i += 2;
                    seg_start = i;
                    at_word_start = true;
                    continue;
                }
                at_word_start = b == b' ' || b == b'\t';
                i += 1;
            }
        }
    }

    if quote.is_some() || !brace_depths.is_empty() {
        return None;
    }

    let tail = command[seg_start..].trim();
    if tail.is_empty() {
        return None;
    }
    segments.push(tail);
    Some(segments)
}

fn tokenize(segment: &str) -> Option<Vec<Token<'_>>> {
    let bytes = segment.as_bytes();
    let len = bytes.len();
    let mut tokens = Vec::new();
    let mut i = 0;

    while i < len {
        while i < len && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }
        if i >= len {
            break;
        }
        let start = i;
        let mut quote: Option<u8> = None;
        let mut plain = true;
        let mut has_unquoted_glob = false;
        let mut has_expansion = false;
        let mut eq_pos: Option<usize> = None;
        let mut saw_quote_or_escape_before_eq = false;

        while i < len {
            let b = bytes[i];
            match quote {
                Some(b'\'') => {
                    if b == b'\'' {
                        quote = None;
                    }
                    i += 1;
                }
                Some(b'"') => {
                    if b == b'\\' {
                        if i + 1 >= len {
                            return None;
                        }
                        i += 2;
                        continue;
                    }
                    if b == b'$' {
                        has_expansion = true;
                    }
                    if b == b'"' {
                        quote = None;
                    }
                    i += 1;
                }
                Some(_) => unreachable!(),
                None => {
                    if b == b' ' || b == b'\t' {
                        break;
                    }
                    if b == b'\\' {
                        if i + 1 >= len {
                            return None;
                        }
                        plain = false;
                        if eq_pos.is_none() {
                            saw_quote_or_escape_before_eq = true;
                        }
                        i += 2;
                        continue;
                    }
                    if b == b'\'' || b == b'"' {
                        plain = false;
                        if eq_pos.is_none() {
                            saw_quote_or_escape_before_eq = true;
                        }
                        quote = Some(b);
                        i += 1;
                        continue;
                    }
                    if b == b'$' {
                        has_expansion = true;
                    }
                    if matches!(b, b'*' | b'?' | b'[') {
                        has_unquoted_glob = true;
                    }
                    if b == b'=' && eq_pos.is_none() {
                        eq_pos = Some(i - start);
                    }
                    i += 1;
                }
            }
        }
        if quote.is_some() {
            return None;
        }
        let end = i;
        let raw = &segment[start..end];
        let assignment_prefix = eq_pos
            .is_some_and(|pos| !saw_quote_or_escape_before_eq && is_valid_var_name(&raw[..pos]));
        tokens.push(Token {
            raw,
            start,
            end,
            plain,
            has_unquoted_glob,
            has_expansion,
            assignment_prefix,
        });
    }

    Some(tokens)
}

fn is_valid_var_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_reserved_word(word: &str) -> bool {
    matches!(
        word,
        "if" | "then"
            | "else"
            | "elif"
            | "fi"
            | "for"
            | "in"
            | "do"
            | "done"
            | "while"
            | "until"
            | "case"
            | "esac"
            | "select"
            | "function"
            | "time"
            | "coproc"
            | "{"
            | "}"
            | "[["
            | "]]"
            | "!"
    )
}

fn is_duration(word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let body = word.strip_suffix(['s', 'm', 'h', 'd']).unwrap_or(word);
    if body.is_empty() {
        return false;
    }
    let mut digits = 0usize;
    let mut dots = 0usize;
    for b in body.bytes() {
        if b.is_ascii_digit() {
            digits += 1;
        } else if b == b'.' {
            dots += 1;
        } else {
            return false;
        }
    }
    digits > 0 && dots <= 1
}

fn is_signed_int(word: &str) -> bool {
    let digits = word.strip_prefix(['-', '+']).unwrap_or(word);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn unwrap_command(tokens: &[Token<'_>]) -> Option<usize> {
    let mut idx = 0;
    loop {
        while idx < tokens.len() && tokens[idx].assignment_prefix {
            idx += 1;
        }
        let token = tokens.get(idx)?;
        if !token.plain {
            return Some(idx);
        }
        match token.raw {
            "nohup" => {
                idx += 1;
                if let Some(next) = tokens.get(idx) {
                    if next.plain && next.raw == "--" {
                        idx += 1;
                    } else if next.plain && next.raw.starts_with('-') {
                        return None;
                    }
                }
            }
            "nice" => {
                idx += 1;
                while let Some(next) = tokens.get(idx) {
                    if !next.plain {
                        break;
                    }
                    if next.raw == "--" {
                        idx += 1;
                        break;
                    }
                    if next.raw == "-n" || next.raw == "--adjustment" {
                        idx += 1;
                        let value = tokens.get(idx)?;
                        if !value.plain || !is_signed_int(value.raw) {
                            return None;
                        }
                        idx += 1;
                    } else if let Some(rest) = next
                        .raw
                        .strip_prefix("-n")
                        .or_else(|| next.raw.strip_prefix("--adjustment="))
                    {
                        if !is_signed_int(rest) {
                            return None;
                        }
                        idx += 1;
                    } else if (next.raw.starts_with('-') || next.raw.starts_with('+'))
                        && next.raw.len() > 1
                        && next.raw[1..].bytes().all(|b| b.is_ascii_digit())
                    {
                        idx += 1;
                    } else if next.raw.starts_with('-') {
                        return None;
                    } else {
                        break;
                    }
                }
            }
            "timeout" => {
                idx += 1;
                while let Some(next) = tokens.get(idx) {
                    if !next.plain {
                        break;
                    }
                    if next.raw == "--" {
                        idx += 1;
                        break;
                    }
                    if matches!(
                        next.raw,
                        "-v" | "--verbose" | "--preserve-status" | "--foreground"
                    ) {
                        idx += 1;
                    } else if matches!(next.raw, "-k" | "--kill-after" | "-s" | "--signal") {
                        idx += 1;
                        tokens.get(idx)?;
                        idx += 1;
                    } else if (next.raw.starts_with("-k") && next.raw.len() > 2)
                        || (next.raw.starts_with("-s") && next.raw.len() > 2)
                        || next
                            .raw
                            .strip_prefix("--kill-after=")
                            .is_some_and(|rest| !rest.is_empty())
                        || next
                            .raw
                            .strip_prefix("--signal=")
                            .is_some_and(|rest| !rest.is_empty())
                    {
                        idx += 1;
                    } else if next.raw.starts_with('-') {
                        return None;
                    } else {
                        break;
                    }
                }
                let duration = tokens.get(idx)?;
                if !duration.plain || !is_duration(duration.raw) {
                    return None;
                }
                idx += 1;
            }
            "env" => {
                idx += 1;
                while let Some(next) = tokens.get(idx) {
                    if next.plain {
                        if next.raw == "--" {
                            idx += 1;
                            return Some(idx);
                        }
                        if matches!(
                            next.raw,
                            "-" | "-i"
                                | "--ignore-environment"
                                | "-0"
                                | "--null"
                                | "-v"
                                | "--debug"
                        ) {
                            idx += 1;
                            continue;
                        }
                        if matches!(next.raw, "-u" | "--unset" | "-C" | "--chdir" | "-P") {
                            idx += 1;
                            tokens.get(idx)?;
                            idx += 1;
                            continue;
                        }
                        if (next.raw.starts_with("-u") && next.raw.len() > 2)
                            || (next.raw.starts_with("-C") && next.raw.len() > 2)
                            || (next.raw.starts_with("-P") && next.raw.len() > 2)
                            || next
                                .raw
                                .strip_prefix("--unset=")
                                .is_some_and(|rest| !rest.is_empty())
                            || next
                                .raw
                                .strip_prefix("--chdir=")
                                .is_some_and(|rest| !rest.is_empty())
                        {
                            idx += 1;
                            continue;
                        }
                        if next.raw.starts_with('-') {
                            return None;
                        }
                    }
                    if next.assignment_prefix {
                        idx += 1;
                        continue;
                    }
                    break;
                }
            }
            _ => return Some(idx),
        }
    }
}

fn parse_segment(segment: &str) -> Option<(&str, &str)> {
    let tokens = tokenize(segment)?;
    let first_raw = tokens.first()?;
    if first_raw.plain && is_reserved_word(first_raw.raw) {
        return None;
    }
    let cmd_idx = unwrap_command(&tokens)?;
    let cmd = tokens.get(cmd_idx)?;
    let name = cmd.executable()?;
    if tokens[..cmd_idx].iter().any(changes_execution) || runs_program(name, &tokens[cmd_idx + 1..])
    {
        return None;
    }
    let inner = segment[cmd.start..].trim();
    if inner.is_empty() {
        return None;
    }
    Some((inner, name))
}
