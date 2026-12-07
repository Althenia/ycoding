use crate::{
    convert,
    dispatch::{Failure, Invocation},
    session_list::index_failure,
};
use ycoding_core::session::outstanding;
use ycoding_protocol::v5;

pub async fn read(
    invocation: Invocation,
    request: v5::SessionOutstandingRequest,
) -> Result<v5::SessionOutstandingResult, Failure> {
    let core = invocation.core()?;
    let index = core.sessions.index_snapshot().map_err(index_failure)?;
    let found = outstanding::read_from_snapshot(
        &index,
        core.execution.jobs(),
        &core.execution.active(),
        request.query.failures.unwrap_or(false),
    );
    let items = |ids: &std::collections::BTreeSet<_>| ids.iter().map(convert::wire).collect();
    Ok(v5::SessionOutstandingResult {
        waiting: Some(v5::SessionOutstandingResultWaiting {
            items: items(&found.waiting),
        }),
        data: v5::SessionOutstandingResultData {
            items: items(&found.sessions),
        },
        running: v5::SessionOutstandingResultRunning {
            items: items(&found.running),
        },
        failed: v5::SessionOutstandingResultFailed {
            items: items(&found.failed),
        },
        lost: v5::SessionOutstandingResultLost {
            items: items(&found.lost),
        },
    })
}
