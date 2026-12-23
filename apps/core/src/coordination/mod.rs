pub mod authority;
pub mod decision_context;
pub mod decisions;
mod error;
pub mod instructions;
pub mod recipients;
pub mod runtime;
mod service;

pub use error::Error;
pub use service::{Access, Group, MemberExecution, OwnerInput, Role, Scope, Service, can_act};

pub(crate) fn work_key(id: &ycoding_schema::LosslessString) -> Vec<u8> {
    authority::key(&ycoding_store::coordination::work_name(id))
}

#[derive(Clone, Debug)]
pub struct Admission {
    pub group_id: ycoding_schema::coordination::GroupId,
    pub master_session_id: ycoding_schema::session::Id,
    pub sender_session_id: ycoding_schema::session::Id,
    pub message_id: ycoding_schema::session_message::Id,
    pub model: Option<ycoding_schema::model::Ref>,
}
