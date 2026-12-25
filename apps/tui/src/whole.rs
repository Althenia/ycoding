use crate::wire;
use std::io;
use ycoding_client::{Client, Scope, history};

pub(crate) use ycoding_client::history::Step;

pub(crate) async fn read(
    client: &Client,
    session: &str,
    take: impl FnMut(Step) -> io::Result<()>,
) -> io::Result<()> {
    history::read(
        session,
        client.has_matching_contract(),
        async |operation, request| {
            wire::read_domain(
                client,
                operation,
                Scope::Session(session.into()),
                wire::encode(request),
            )
            .await
        },
        take,
    )
    .await
}
