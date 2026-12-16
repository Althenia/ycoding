use std::io::{self, IsTerminal as _, Write as _};

const LAVENDER: &str = "\x1b[38;2;176;196;255m";
const MUTED: &str = "\x1b[38;2;130;138;160m";
const RESET: &str = "\x1b[0m";

pub(crate) fn render(session: &str, color: bool) -> String {
    let (ink, muted, reset) = if color {
        (LAVENDER, MUTED, RESET)
    } else {
        ("", "", "")
    };
    let mut text = String::from("\n");
    for row in crate::home::WORDMARK {
        text.push_str(&format!("{ink}{row}{reset}\n"));
    }
    text.push_str(&format!(
        "\n{muted}Resume this session:{reset}\n  {ink}ycoding --session {session}{reset}\n\n"
    ));
    text
}

pub(crate) fn print(session: &str) {
    let stdout = io::stdout();
    if !stdout.is_terminal() {
        return;
    }
    let color = std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());
    let _ = stdout
        .lock()
        .write_all(render(&crate::terminal_text::safe(session), color).as_bytes());
}

#[cfg(test)]
mod tests {
    use super::render;

    #[test]
    fn plain_farewell_shows_the_wordmark_and_the_resume_command() {
        let text = render("ses_abc123", false);
        assert!(text.contains("██╗   ██╗ ██████╗ ██████╗ ██████╗ ██╗███╗   ██╗ ██████╗"));
        assert!(text.contains("Resume this session:\n  ycoding --session ses_abc123\n"));
        assert!(!text.contains('\x1b'));
    }

    #[test]
    fn colored_farewell_resets_after_every_colored_row() {
        let text = render("ses_abc123", true);
        assert!(text.contains("\x1b[38;2;176;196;255mycoding --session ses_abc123\x1b[0m"));
        assert_eq!(
            text.matches("\x1b[0m").count(),
            text.matches("\x1b[38;2;").count()
        );
    }
}
