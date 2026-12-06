//! Inert declarations for Rust extensions. Reading a declaration never loads its artifact.
use super::{families, v6::CapabilityFamily};
use crate::harness::approvals::Approvals;
use std::collections::BTreeSet;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub mod routing;

pub const API_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfigDefault {
    Boolean(bool),
    Integer(i64),
    Text(&'static str),
}

pub struct ConfigField {
    pub name: &'static str,
    pub default: ConfigDefault,
}

pub struct Hook {
    pub family: CapabilityFamily,
    pub event: &'static str,
    pub order: i32,
    pub export: &'static str,
}

pub struct Tool {
    pub name: &'static str,
    pub export: &'static str,
    pub input: &'static str,
    pub output: &'static str,
}

pub struct Declaration<'identity> {
    pub identity: &'identity str,
    pub api_version: u32,
    pub load_seq: i32,
    pub init: &'static str,
    pub config: &'static [ConfigField],
    pub capabilities: &'static [&'static str],
    pub hooks: &'static [Hook],
    pub tools: &'static [Tool],
}

#[derive(Debug, Eq, PartialEq)]
pub enum Refusal {
    InvalidDeclaration,
    InvalidArtifact,
    InvalidMessage,
    UndeclaredExport,
    UnapprovedArtifact,
    ConfinementUnavailable,
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

impl Declaration<'_> {
    pub fn validate(&self) -> Result<(), Refusal> {
        let mut config = BTreeSet::new();
        let mut capabilities = BTreeSet::new();
        let mut hooks = BTreeSet::new();
        let mut tools = BTreeSet::new();
        if self.api_version != API_VERSION
            || !identifier(self.identity)
            || !identifier(self.init)
            || !self
                .config
                .iter()
                .all(|field| identifier(field.name) && config.insert(field.name))
            || !self
                .capabilities
                .iter()
                .all(|name| identifier(name) && capabilities.insert(*name))
            || !self.hooks.iter().all(|hook| {
                matches!(
                    hook.family,
                    CapabilityFamily::Hooks | CapabilityFamily::Events
                ) && hook.event != "*"
                    && families::valid_scope(hook.family, hook.event)
                    && identifier(hook.export)
                    && hooks.insert((hook.family as i32, hook.event, hook.export))
            })
            || !self.tools.iter().all(|tool| {
                identifier(tool.name)
                    && identifier(tool.export)
                    && tools.insert(tool.name)
                    && [tool.input, tool.output].iter().all(|schema| {
                        ycoding_schema::parse_json(schema)
                            .is_ok_and(|schema| super::schema::check(&schema).is_ok())
                    })
            })
        {
            return Err(Refusal::InvalidDeclaration);
        }
        Ok(())
    }

    /// Authorization alone cannot establish confinement or execute a plugin.
    pub fn admit(&self, approvals: &Approvals, artifact: &[u8]) -> Result<(), Refusal> {
        self.check_approval(approvals, artifact)?;
        Err(Refusal::ConfinementUnavailable)
    }

    /// Explicit native initialization. No callback or tool is exposed to the agent.
    #[cfg(target_os = "linux")]
    pub fn initialize(&self, approvals: &Approvals, artifact: &[u8]) -> Result<(), Refusal> {
        linux::initialize(self, approvals, artifact)
    }

    #[cfg(target_os = "linux")]
    pub fn initialize_file(
        &self,
        approvals: &Approvals,
        path: &std::path::Path,
    ) -> Result<(), Refusal> {
        linux::initialize_file(self, approvals, path)
    }

    fn check_approval(&self, approvals: &Approvals, artifact: &[u8]) -> Result<(), Refusal> {
        self.validate()?;
        let capabilities = self
            .capabilities
            .iter()
            .map(|value| (*value).to_owned())
            .collect();
        if !approvals.permits_plugin(self.identity, self.api_version, artifact, &capabilities) {
            return Err(Refusal::UnapprovedArtifact);
        }
        Ok(())
    }
}

pub fn load_order<'a, 'identity>(
    declarations: &'a [Declaration<'identity>],
) -> Result<Vec<&'a Declaration<'identity>>, Refusal> {
    let mut identities = BTreeSet::new();
    for declaration in declarations {
        declaration.validate()?;
        if !identities.insert(declaration.identity) {
            return Err(Refusal::InvalidDeclaration);
        }
    }
    let mut ordered: Vec<_> = declarations.iter().collect();
    ordered.sort_by_key(|item| (item.load_seq, item.identity));
    Ok(ordered)
}

pub fn event_order<'a, 'identity>(
    declarations: &'a [Declaration<'identity>],
    family: CapabilityFamily,
    event: &str,
) -> Result<Vec<(&'a Declaration<'identity>, &'a Hook)>, Refusal> {
    let mut ordered: Vec<_> = load_order(declarations)?
        .into_iter()
        .flat_map(|declaration| {
            declaration
                .hooks
                .iter()
                .map(move |hook| (declaration, hook))
        })
        .filter(|(_, hook)| hook.family == family && hook.event == event)
        .collect();
    ordered.sort_by_key(|(declaration, hook)| {
        (
            hook.order,
            declaration.load_seq,
            declaration.identity,
            hook.export,
        )
    });
    Ok(ordered)
}
