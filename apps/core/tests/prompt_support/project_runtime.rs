use std::sync::Arc;
use ycoding_core::{
    coordination::{Service, runtime},
    job,
    session::{execution, run_coordinator, store},
};
use ycoding_schema::{coordination as c, session};

pub fn bind(
    coordination: Service,
    sessions: store::Service,
    creator: Option<Arc<dyn runtime::MemberCreator>>,
) -> (runtime::Runtime, &'static execution::Execution) {
    struct NoWake;
    impl execution::Locations for NoWake {
        fn get(
            &self,
            _: &session::Info,
        ) -> Result<Arc<dyn execution::Runner>, run_coordinator::Error> {
            panic!("a member without a prompt must not start a runner")
        }
    }

    struct NoDecisions;
    impl runtime::Decisions for NoDecisions {
        fn settings(&self) -> runtime::Future<'_, c::Settings> {
            unreachable!()
        }
        fn pending(&self, _: runtime::PendingInput) -> runtime::Future<'_, Vec<runtime::Pending>> {
            Box::pin(async { Ok(vec![]) })
        }
        fn evaluate(
            &self,
            _: runtime::EvaluateInput,
        ) -> runtime::Future<'_, runtime::DecisionResult> {
            unreachable!()
        }
        fn escalate(
            &self,
            _: runtime::DecisionEscalateInput,
        ) -> runtime::Future<'_, runtime::DecisionEscalateResult> {
            unreachable!()
        }
    }

    let jobs = job::Jobs::new();
    let execution =
        execution::Execution::install(sessions.clone(), Arc::new(NoWake), jobs.clone(), None)
            .unwrap();
    let runtime = runtime::Runtime::new(runtime::Options {
        coordination,
        sessions,
        execution,
        jobs,
        decisions: Arc::new(NoDecisions),
        validate_model: Arc::new(|_, _| Box::pin(async { Ok(()) })),
        model_services: Arc::new(|_| unreachable!()),
        creator,
    });
    (runtime, execution)
}
