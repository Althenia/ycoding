use super::{Queue, lock};
use std::panic::{AssertUnwindSafe, catch_unwind};

pub(super) fn notify(id: u64, queue: &Queue, mut position: u64) {
    let mut retried = false;
    loop {
        if catch_unwind(AssertUnwindSafe(|| (queue.wake)())).is_ok() {
            return;
        }
        tracing::error!(
            subscriber = id,
            "Event feed subscriber wake callback panicked"
        );
        let retry = {
            let mut backlog = lock(&queue.state);
            if backlog.wake_position != Some(position) {
                return;
            }
            let next = if retried || backlog.overflowed {
                None
            } else {
                backlog
                    .items
                    .back()
                    .map(|item| item.position)
                    .filter(|latest| *latest > position)
            };
            backlog.wake_position = next;
            next
        };
        let Some(next) = retry else {
            return;
        };
        position = next;
        retried = true;
    }
}
