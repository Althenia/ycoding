use crate::resources::config::capabilities::ConfigCapabilities;
use std::{future::Future, pin::Pin};
use ycoding_ai::llm::ToolDefinition;
use ycoding_schema::{JsonObject, JsonValue, LosslessString, ObjectEncoder};

type Call<C, E> = for<'a> fn(
    &'a C,
    Arguments<'a>,
) -> Pin<Box<dyn Future<Output = Result<JsonValue, E>> + Send + 'a>>;

pub(crate) struct Registry<C: 'static, E: 'static> {
    entries: &'static [Entry<C, E>],
}

pub(crate) struct Entry<C, E> {
    pub name: &'static str,
    pub description: &'static str,
    pub parameters: &'static [Parameter],
    pub call: Call<C, E>,
}

pub(crate) struct Parameter {
    pub name: &'static str,
    pub required: bool,
    pub kind: Kind,
}

pub(crate) enum Kind {
    Text { max: u32 },
    Choice(&'static [&'static str]),
}

pub(crate) struct Arguments<'a>(&'a JsonObject);

impl Arguments<'_> {
    pub(crate) fn text(&self, name: &str) -> Option<&str> {
        match self.0.get(&name.into()) {
            Some(JsonValue::String(value)) => value.as_str(),
            _ => None,
        }
    }
}

impl Kind {
    fn schema(&self) -> JsonValue {
        let schema = ObjectEncoder::new().field("type", "string");
        match self {
            Self::Text { max } => schema
                .field("minLength", &1.0)
                .field("maxLength", &f64::from(*max)),
            Self::Choice(choices) => schema.field(
                "enum",
                &choices
                    .iter()
                    .map(|choice| LosslessString::from(*choice))
                    .collect::<Vec<_>>(),
            ),
        }
        .finish()
    }

    fn accepts(&self, value: &str) -> bool {
        match self {
            Self::Text { max } => {
                !value.is_empty() && value.chars().take(*max as usize + 1).count() <= *max as usize
            }
            Self::Choice(choices) => choices.contains(&value),
        }
    }
}

impl<C, E> Registry<C, E> {
    pub(crate) const fn new(entries: &'static [Entry<C, E>]) -> Self {
        Self { entries }
    }

    pub(crate) fn definitions(&self, policy: &ConfigCapabilities) -> Vec<ToolDefinition> {
        self.entries
            .iter()
            .filter(|entry| policy.allows_tool(&entry.name.into()))
            .map(|entry| {
                let properties = entry
                    .parameters
                    .iter()
                    .fold(ObjectEncoder::new(), |properties, argument| {
                        properties.field(argument.name, &argument.kind.schema())
                    })
                    .finish();
                let required = entry
                    .parameters
                    .iter()
                    .filter(|argument| argument.required)
                    .map(|argument| LosslessString::from(argument.name))
                    .collect::<Vec<_>>();
                ToolDefinition {
                    name: entry.name.into(),
                    description: entry.description.into(),
                    input_schema: ObjectEncoder::new()
                        .field("type", "object")
                        .field("properties", &properties)
                        .field("required", &required)
                        .field("additionalProperties", &false)
                        .finish(),
                    output_schema: None,
                    cache: None,
                    metadata: None,
                    native: None,
                }
            })
            .collect()
    }

    pub(crate) async fn invoke(
        &self,
        origin: &C,
        name: &str,
        input: &JsonValue,
        policy: &ConfigCapabilities,
        invalid: E,
    ) -> Result<JsonValue, E> {
        let (Some(entry), JsonValue::Object(input)) = (
            self.entries
                .iter()
                .find(|entry| entry.name == name && policy.allows_tool(&entry.name.into())),
            input,
        ) else {
            return Err(invalid);
        };
        let arguments = Arguments(input);
        if input.iter().any(|(name, _)| {
            !entry
                .parameters
                .iter()
                .any(|argument| name.as_str() == Some(argument.name))
        }) || entry.parameters.iter().any(|argument| {
            input
                .get(&argument.name.into())
                .map_or(argument.required, |_| {
                    !arguments
                        .text(argument.name)
                        .is_some_and(|value| argument.kind.accepts(value))
                })
        }) {
            return Err(invalid);
        }
        (entry.call)(origin, arguments).await
    }
}
