use ycoding_core::{ycoding_schema, ycoding_store::Client};

pub fn prepare(
    client: &Client,
    scope: Option<&ycoding_schema::session::Id>,
    inputs: &[ycoding_schema::provider_request::ReportInput],
) -> Result<(), ycoding_core::ycoding_store::Error> {
    let sessions = ycoding_core::session::store::Service::new(client.clone());
    sessions.request_usage(scope, None, None)?;
    for input in inputs {
        sessions.request_usage(scope, None, Some(input))?;
    }
    client
        .analytics()
        .and_then(|handle| handle.prepare_presentations())
        .map_err(|error| ycoding_core::ycoding_store::Error::Record(Box::new(error)))
}
