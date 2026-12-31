use super::{
    helper_generation::{Dependencies, Request},
    usage_activity, usage_attribution,
};
use crate::{
    harness::{Error, Pending, Reflector, Trigger, engine::Reflection},
    resources::{agent, config::Configuration},
    tools::{code_mode::Cancellation, policy::helper::Role},
};
use std::sync::Arc;
use ycoding_schema::{
    DomainDecode, JsonValue, ObjectEncoder, parse_json, permission, session, stringify_json,
};

const SOURCE: &str = "harness-reflect";
const REPLY_UNITS: usize = 4_000;
const PROMPT: &str = include_str!("harness_prompts/reflect.md");

pub struct Service {
    dependencies: Dependencies,
    configuration: Option<Arc<Configuration>>,
}

impl Service {
    pub fn new(dependencies: Dependencies) -> Self {
        Self {
            dependencies,
            configuration: None,
        }
    }

    pub fn with_configuration(mut self, configuration: Arc<Configuration>) -> Self {
        self.configuration = Some(configuration);
        self
    }

    fn agent(&self, name: &str) -> ycoding_schema::agent::Info {
        let mut agent = self
            .dependencies
            .agents
            .snapshot()
            .get(&name.into())
            .cloned()
            .unwrap_or_else(|| agent::empty(name.into()));
        agent.system = Some(PROMPT.into());
        agent.permissions = vec![
            permission::Rule::decode(
                &parse_json(r#"{"action":"*","resource":"*","effect":"deny"}"#)
                    .expect("static permission rule"),
            )
            .expect("static permission rule decodes"),
        ];
        agent
    }

    async fn ask(
        &self,
        id: &session::Id,
        name: &str,
        user: String,
    ) -> Result<Option<Reflection>, Error> {
        let dependencies = &self.dependencies;
        let unavailable = |reason: &str| Error::Unavailable(reason.into());
        let session = dependencies
            .store
            .get_async(id)
            .await
            .map_err(|error| Error::Unavailable(error.to_string()))?
            .ok_or_else(|| unavailable("session not found"))?;
        if session.location != dependencies.location {
            return Err(unavailable("session belongs to another location"));
        }
        let agent = self.agent(name);
        if !dependencies
            .generate
            .resolves(&session, Role::Decision, &agent)
        {
            return Err(unavailable("no helper model is available"));
        }
        let attribution =
            usage_attribution::entry(&dependencies.store.client, session.id.as_lossless())
                .await
                .map_err(|error| Error::Unavailable(error.to_string()))?;
        let _activity = usage_activity::contribute(
            &dependencies.store.client,
            session.id.clone(),
            attribution.anchor().cloned(),
        );
        let cancellation = Cancellation::default();
        let _cancel = CancelOnDrop(cancellation.clone());
        let text = dependencies
            .generate
            .generate(Request {
                session: &session,
                role: Role::Decision,
                source: SOURCE,
                agent: &agent,
                user,
                character_limit: REPLY_UNITS,
                cancellation: &cancellation,
                attribution,
            })
            .await
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| unavailable("the reflection helper returned no reply"))?;
        parse(&text)
    }
}

struct CancelOnDrop(Cancellation);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn member<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(object) => object.get(&key.into()),
        _ => None,
    }
}

fn text(value: &JsonValue, key: &str) -> Option<String> {
    match member(value, key)? {
        JsonValue::String(value) => value.to_utf8().ok(),
        _ => None,
    }
}

fn parse(reply: &str) -> Result<Option<Reflection>, Error> {
    let invalid = || Error::Invalid("the reflection reply is not a lesson object".into());
    let parsed = parse_json(reply.trim()).map_err(|_| invalid())?;
    match member(&parsed, "lesson").ok_or_else(invalid)? {
        JsonValue::Null => Ok(None),
        lesson => Ok(Some(Reflection {
            cue: text(lesson, "cue").ok_or_else(invalid)?,
            lesson: text(lesson, "lesson").ok_or_else(invalid)?,
        })),
    }
}

impl Reflector for Service {
    fn current<'a>(
        &'a self,
        id: &'a session::Id,
        family: &'a session::Id,
        agent: &'a str,
        repository: &'a str,
    ) -> Pending<'a, bool> {
        Box::pin(async move {
            let dependencies = &self.dependencies;
            let Some(configuration) = &self.configuration else {
                return Ok(false);
            };
            let Ok(Some(owner)) = dependencies.store.get_async(id).await else {
                return Ok(false);
            };
            let agents = dependencies.agents.snapshot();
            if owner.location != dependencies.location
                || agents
                    .resolve(owner.agent.as_ref())
                    .and_then(|selected| selected.id.as_str())
                    != Some(agent)
            {
                return Ok(false);
            }
            let Some(access) = super::recall::lessons::Access::open(
                &dependencies.store,
                &dependencies.memory,
                &dependencies.permissions,
                configuration,
                &owner,
                &agent.into(),
            )
            .await
            else {
                return Ok(false);
            };
            let scope = access.scope();
            Ok(scope.repository == repository && scope.family == family)
        })
    }

    fn request(&self, agent: &str, trigger: &Trigger) -> String {
        let mut object = ObjectEncoder::new()
            .field("agent", agent)
            .field("kind", trigger.kind.as_str());
        for (key, value) in [
            ("tool", trigger.tool.as_deref().unwrap_or_default()),
            ("error", trigger.error_text.as_str()),
            ("failedInput", trigger.failed_input.as_str()),
            ("laterInput", trigger.later_input.as_str()),
            ("note", trigger.note.as_str()),
        ] {
            if !value.is_empty() {
                object = object.field(key, value);
            }
        }
        stringify_json(&object.finish())
    }

    fn reflect<'a>(
        &'a self,
        session: &'a session::Id,
        agent: &'a str,
        request: String,
    ) -> Pending<'a, Option<Reflection>> {
        Box::pin(self.ask(session, agent, request))
    }
}
