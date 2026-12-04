use super::process::Command;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Disabled,
    Optional,
    Required,
}
impl Mode {
    pub fn configured(config: Option<&crate::resources::config::Configuration>) -> Self {
        match config.and_then(|config| config.latest("shell_sandbox")) {
            Some(ycoding_schema::JsonValue::String(value))
                if value.as_str() == Some("required") =>
            {
                Self::Required
            }
            Some(ycoding_schema::JsonValue::String(value))
                if value.as_str() == Some("optional") =>
            {
                Self::Optional
            }
            _ => Self::Disabled,
        }
    }
}
pub struct Selection {
    pub command: Command,
    pub warnings: Vec<String>,
}
impl Selection {
    pub fn prepare(command: Command, mode: Mode) -> std::io::Result<Self> {
        if mode == Mode::Required {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "No enforceable shell sandbox backend is available on this runtime.",
            ));
        }
        let warnings = if mode == Mode::Optional {
            vec!["No enforceable shell sandbox backend was available; command ran with host-user filesystem, process, and network authority.".into()]
        } else {
            Vec::new()
        };
        Ok(Self { command, warnings })
    }
}
