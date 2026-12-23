use super::{Ephemeral, Item, Payload, ephemeral};
use ycoding_schema::{
    JsonObject, LosslessString, agent, catalog, command, config, coordination, filesystem, form,
    guardrail, installation_event, integration, interaction, llm, location, lsp_event, mcp_event,
    model, models_dev, permission, plugin, project_directories, project_id, provider,
    provider_request, provider_usage, pty, question, schema, session, session_cache_diagnostics,
    session_message, session_review, session_status_event, session_todo, shell, tool_invocation,
    tui_event, vcs_event, workspace_id,
};

pub(super) fn estimate_item_bytes(item: &Item) -> usize {
    size_of::<Item>()
        + match &item.payload {
            Payload::Durable(event) => {
                event.id.heap_bytes()
                    + event.aggregate_id.heap_bytes()
                    + event.type_.heap_bytes()
                    + event.data.heap_bytes()
            }
            Payload::Ephemeral(event) => event.heap_bytes(),
        }
}

pub(super) trait Heap {
    fn heap_bytes(&self) -> usize;
}

impl<T: Heap> Heap for Box<T> {
    fn heap_bytes(&self) -> usize {
        size_of::<T>() + self.as_ref().heap_bytes()
    }
}

impl<T: Heap> Heap for Vec<T> {
    fn heap_bytes(&self) -> usize {
        self.capacity() * size_of::<T>() + self.iter().map(Heap::heap_bytes).sum::<usize>()
    }
}

impl<T: Heap> Heap for Option<T> {
    fn heap_bytes(&self) -> usize {
        self.as_ref().map_or(0, Heap::heap_bytes)
    }
}

impl Heap for LosslessString {
    fn heap_bytes(&self) -> usize {
        LosslessString::heap_bytes(self)
    }
}

impl Heap for JsonObject {
    fn heap_bytes(&self) -> usize {
        JsonObject::heap_bytes(self)
    }
}

macro_rules! branded {
    ($($ty:ty),+ $(,)?) => {$(
        impl Heap for $ty {
            fn heap_bytes(&self) -> usize { self.as_lossless().heap_bytes() }
        }
    )+};
}

branded!(
    coordination::GroupId,
    integration::Id,
    permission::Id,
    project_id::ProjectId,
    provider_request::Id,
    schema::AbsolutePath,
    session::Id,
    session_message::Id,
    session_review::Id,
    workspace_id::WorkspaceId,
);

macro_rules! records {
    ($($ty:ty { $($field:tt),* $(,)? })+) => {$(
        impl Heap for $ty {
            fn heap_bytes(&self) -> usize { 0 $(+ self.$field.heap_bytes())* }
        }
    )+};
}

records! {
    Ephemeral { id, session, location, metadata, data }
    location::Ref { directory, workspace_id }
    agent::Empty {}
    catalog::Empty {}
    command::Empty {}
    config::Empty {}
    integration::Empty {}
    lsp_event::UpdatedData {}
    models_dev::Empty {}
    integration::ConnectionUpdatedData { integration_id }
    filesystem::ChangedData { file }
    plugin::AddedData { id }
    project_directories::UpdatedData { project_id }
    installation_event::VersionData { version }
    vcs_event::BranchUpdatedData { branch }
    mcp_event::ServerData { server }

    ephemeral::Usage { session_id }
    ephemeral::Prediction { session_id, source_message_id, text }
    ephemeral::Diagnostics { session_id, diagnostics }
    ephemeral::Fragment { session_id, assistant_message_id, delta }
    ephemeral::ToolFragment { session_id, assistant_message_id, call_id, delta }
    ephemeral::ToolProgress { session_id, assistant_message_id, call_id, structured, content }
    ephemeral::CompactionFragment { session_id, text }
    ephemeral::InteractionChanged { session_id, generation, pill_action }
    interaction::Generation { 0 }
    llm::ToolTextContent { text }
    llm::ToolFileContent { uri, mime, name }
    session_cache_diagnostics::Info { model, cache, requests, generation_speed }
    session_cache_diagnostics::Cache { mechanism }
    session_cache_diagnostics::Mechanism { 0 }
    session_cache_diagnostics::GenerationSpeedHistory { live, model, unreported_reason, latest, recent }
    session_cache_diagnostics::GenerationLive { request_id, sample, final_sample }
    session_cache_diagnostics::GenerationSpeed { model }
    provider_request::Summary { scope, models, latest_invalidation, latest_namespace }
    provider_request::Scope { 0 }
    provider_request::Invalidation { 0 }
    provider_request::CostProvenance { 0 }
    provider_request::ModelSpend { model, cost_provenance }
    model::Ref { id, provider_id, variant, profile }
    model::ProfileName { 0 }
    provider::Id { 0 }
    provider_usage::QuotaPaceAlert { provider_id, window_id, milestone, title, body }
    provider_usage::PaceMilestone { 0 }

    permission::Request {
        id, session_id, action, resources, save, metadata, source, escalation, coordination_escalation,
        root_session_id,
    }
    permission::RepliedData { session_id, request_id, reply, root_session_id }
    permission::Reply { 0 }
    permission::CancelledData { session_id, request_id, root_session_id }
    permission::DeferredData { session_id, request_id, item_id, root_session_id }
    guardrail::Request {
        id, root_session_id, session_id, action, resources, rule_ids, reason, risk,
        escalation, coordination_escalation, metadata, source,
    }
    guardrail::Risk { label }
    guardrail::Escalation { grades }
    guardrail::Grade { evidence }
    guardrail::RepliedData { root_session_id, session_id, request_id, grades }
    guardrail::CancelledData { root_session_id, session_id, request_id }
    guardrail::DecidedData { root_session_id, session_id, action, rule_ids }
    guardrail::DeferredData { root_session_id, session_id, request_id, item_id }
    tool_invocation::AssistantSource { message_id, call_id }
    tool_invocation::ExternalSource { invocation_id }
    coordination::UpdatedData { group_id, session_id }
    coordination::RequestEscalatedData { session_id, root_session_id, request_id, coordination_escalation }
    coordination::Escalation { reasons }
    coordination::EscalationReason { session_id, reason }

    pty::InfoData { info }
    pty::Info { id, title, command, args, cwd, session_id }
    pty::ExitedData { id }
    pty::DeletedData { id }
    shell::CreatedData { info }
    shell::Info { id, command, cwd, shell, file, metadata, tool_call_id }
    shell::ExitedData { id }
    shell::DeletedData { id }
    question::Request { id, session_id, questions, tool }
    question::Info { question, header, options }
    question::Option { label, description }
    question::Tool { message_id, call_id }
    question::RepliedData { session_id, request_id, answers }
    question::RejectedData { session_id, request_id }
    question::TimedOutData { session_id, request_id }
    question::DeferredData { session_id, request_id, item_id }
    form::CreatedData { form }
    form::Info { id, session_id, title, metadata, fields, coordination_escalation, assessment }
    form::Fields { 0 }
    form::Base { key, title, description, when }
    form::When { key, value }
    form::Option { value, label, description }
    form::StringField { base, pattern, placeholder, default, options }
    form::NumberField { base }
    form::IntegerField { base }
    form::BooleanField { base }
    form::MultiselectField { base, options, default }
    form::ExternalField { key, title, description, url }
    form::Assessment { source_session_id, fields }
    form::FieldAssessment { key, reason, grades, recommendation }
    form::OptionGrade { choice, evidence }
    form::RepliedData { source, id, session_id, answer }
    form::ReplySource { 0 }
    form::Answer { 0 }
    form::CancelledData { id, session_id }
    form::TimedOutData { id, session_id }
    form::DeferredData { id, session_id, item_id }
    form::AssessedData { id, session_id, assessment }
    session_todo::UpdatedData { session_id, todos }
    session_todo::Info { content }
    session_status_event::StatusData { session_id, status }
    session_status_event::RetryInfo { message, action }
    session_status_event::RetryAction { reason, provider, title, message, label, link }
    session_status_event::IdleData { session_id }
    tui_event::PromptAppendData { text }
    tui_event::CommandExecuteData { command }
    tui_event::ToastShowData { title, message }
    tui_event::SessionSelectData { session_id }
}

impl Heap for llm::ToolContent {
    fn heap_bytes(&self) -> usize {
        match self {
            Self::Text(text) => text.heap_bytes(),
            Self::File(file) => file.heap_bytes(),
        }
    }
}

impl Heap for tool_invocation::Source {
    fn heap_bytes(&self) -> usize {
        match self {
            Self::Assistant(source) => source.heap_bytes(),
            Self::External(source) => source.heap_bytes(),
        }
    }
}

impl Heap for form::Field {
    fn heap_bytes(&self) -> usize {
        match self {
            Self::String(field) => field.heap_bytes(),
            Self::Number(field) => field.heap_bytes(),
            Self::Integer(field) => field.heap_bytes(),
            Self::Boolean(field) => field.heap_bytes(),
            Self::Multiselect(field) => field.heap_bytes(),
            Self::External(field) => field.heap_bytes(),
        }
    }
}

impl Heap for form::WhenValue {
    fn heap_bytes(&self) -> usize {
        match self {
            Self::String(text) => text.heap_bytes(),
            Self::Number(_) | Self::Boolean(_) => 0,
        }
    }
}

impl Heap for session_status_event::Info {
    fn heap_bytes(&self) -> usize {
        match self {
            Self::Retry(retry) => retry.heap_bytes(),
            Self::Busy | Self::Idle => 0,
        }
    }
}
