crate::schema::literal_enum_type!(Mode, {
    Listen => "listen", Private => "private", WhenAddressed => "when-addressed", Active => "active",
});

impl Mode {
    pub const DEFAULT: Self = Self::WhenAddressed;
}

crate::schema::literal_enum_type!(Phase, {
    Idle => "idle", Ready => "ready", Joining => "joining", Waiting => "waiting",
    Listening => "listening", Reconnecting => "reconnecting", Leaving => "leaving",
    Left => "left", Denied => "denied", Failed => "failed",
});

pub fn meet_code(input: &str) -> Option<&str> {
    const PREFIX: &str = "https://meet.google.com/";
    let code = input.strip_prefix(PREFIX).unwrap_or(input);
    (code.len() == 12
        && code.bytes().enumerate().all(|(index, b)| match index {
            3 | 8 => b == b'-',
            _ => b.is_ascii_lowercase(),
        }))
    .then_some(code)
}
