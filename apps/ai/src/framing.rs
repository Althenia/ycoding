use crate::Error;

#[derive(Default)]
pub struct Sse {
    line: Vec<u8>,
    data: Vec<String>,
    after_cr: bool,
    first_line: bool,
    stop_at_done: bool,
    done: bool,
    invalid_utf8: bool,
}
impl Sse {
    pub(crate) fn new(stop_at_done: bool) -> Self {
        Self {
            stop_at_done,
            ..Self::default()
        }
    }
    pub(crate) fn done(&self) -> bool {
        self.done
    }
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Result<String, Error>> {
        let mut frames = Vec::new();
        for byte in bytes {
            if self.done || self.invalid_utf8 {
                break;
            }
            if self.after_cr {
                self.after_cr = false;
                if *byte == b'\n' {
                    continue;
                }
            }
            if matches!(byte, b'\r' | b'\n') {
                self.complete_line(&mut frames);
                self.after_cr = *byte == b'\r';
            } else {
                self.line.push(*byte);
            }
        }
        frames
    }
    fn complete_line(&mut self, frames: &mut Vec<Result<String, Error>>) {
        let Ok(line) = std::str::from_utf8(&self.line) else {
            self.invalid_utf8 = true;
            self.line.clear();
            frames.push(Err(invalid_utf8()));
            return;
        };
        let line = if !self.first_line {
            self.first_line = true;
            line.trim_start_matches('\u{feff}')
        } else {
            line
        };
        if line.is_empty() {
            let data = self.data.join("\n");
            self.data.clear();
            if data == "[DONE]" {
                self.done = self.stop_at_done;
            } else if !data.is_empty() {
                frames.push(Ok(data));
            }
        } else if let Some(data) = line.strip_prefix("data:") {
            self.data
                .push(data.strip_prefix(' ').unwrap_or(data).into());
        } else if line == "data" {
            self.data.push(String::new());
        }
        self.line.clear();
    }
    pub fn finish(&self) -> Result<(), Error> {
        if self.invalid_utf8 {
            Err(invalid_utf8())
        } else if self.line.is_empty() && self.data.is_empty() {
            Ok(())
        } else {
            Err(Error::transport(
                "Provider ended within an SSE frame",
                "read",
            ))
        }
    }
}
fn invalid_utf8() -> Error {
    Error::output("SSE stream contains invalid UTF-8")
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framing {
    Sse,
}

#[cfg(test)]
mod tests {
    use super::Sse;

    #[test]
    fn sse_done_requires_a_complete_delimiter() {
        let mut parser = Sse::new(true);
        assert!(parser.push(b"data: [DONE]\r\n").is_empty());
        assert!(!parser.done());
        assert!(!parser.finish().unwrap_err().is_missing_terminal());

        assert!(parser.push(b"\r\ndata: {\"ignored\":").is_empty());
        assert!(parser.done());
        assert_eq!(parser.finish(), Ok(()));
    }
}
