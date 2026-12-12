use maitake_sync::WaitQueue;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone)]
pub struct HandlerContext {
    pub signal: Signal,
    pub session_id: String,
}

#[derive(Clone, Default)]
pub struct Signal(Arc<State>);

#[derive(Default)]
struct State {
    cancelled: AtomicBool,
    notification: WaitQueue,
}

impl Signal {
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Release);
        self.0.notification.wake_all();
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }
    pub async fn cancelled(&self) {
        loop {
            let notification = self.0.notification.wait();
            futures_util::pin_mut!(notification);
            let _ = notification.as_mut().subscribe();
            if self.is_cancelled() {
                return;
            }
            let _ = notification.await;
        }
    }
    pub fn any(signals: &[Signal]) -> LinkedSignal {
        let combined = Signal::default();
        if signals.iter().any(Signal::is_cancelled) {
            combined.cancel();
        }
        let mut tasks = vec![];
        if !combined.is_cancelled() {
            for input in signals {
                let input = input.clone();
                let output = combined.clone();
                tasks.push(crate::exec::spawn(async move {
                    input.cancelled().await;
                    output.cancel();
                }));
            }
        }
        LinkedSignal {
            signal: combined,
            tasks,
        }
    }
}

pub struct LinkedSignal {
    signal: Signal,
    tasks: Vec<crate::exec::TaskHandle<()>>,
}
impl LinkedSignal {
    pub fn signal(&self) -> Signal {
        self.signal.clone()
    }
}
impl Drop for LinkedSignal {
    fn drop(&mut self) {
        for task in &mut self.tasks {
            task.abort();
        }
    }
}
