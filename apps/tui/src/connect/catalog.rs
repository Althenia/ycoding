use std::sync::Arc;

use ycoding_client::{Client, Location, Scope};

const SHELL_INSTALL: bool = cfg!(any(target_os = "macos", target_os = "linux"));
const INSTALL: &str = if SHELL_INSTALL {
    "curl -fsSL https://antigravity.google/cli/install.sh | bash"
} else {
    "https://antigravity.google/docs/cli/getting-started"
};
pub(super) const LOGIN: &str = "agy acp --login";

pub(crate) enum State {
    Loading(Arc<Ticket>),
    Settled(Result),
}

#[derive(Debug)]
pub(crate) struct Ticket {
    pub location: Location,
    pub epoch: String,
}

pub(crate) enum Result {
    Ready(crate::model::ProviderCatalog),
    Empty,
    Missing,
    Unavailable(Failure),
    RuntimeUnavailable,
}

pub(crate) enum Failure {
    HomeDirectory,
    Timeout,
    OutputLimit,
    InvalidListing,
    ProcessError,
    CliDiagnostics,
    AuthenticationRequired,
    SubscriptionRequired,
    OAuthRoute,
    Unknown,
}

impl Failure {
    fn message(&self) -> &'static str {
        match self {
            Self::HomeDirectory => "The backend home directory is unavailable.",
            Self::Timeout => "The local CLI timed out while listing models.",
            Self::OutputLimit => "The local CLI returned too much output.",
            Self::InvalidListing => "The local CLI returned an unrecognized model list.",
            Self::ProcessError => "YCoding could not start or read the local CLI.",
            Self::CliDiagnostics => "agy models exited unsuccessfully or reported diagnostics.",
            Self::AuthenticationRequired => "Sign in with agy in a terminal, then retry here.",
            Self::SubscriptionRequired => {
                "Antigravity requires an active subscription. Check your subscription in agy, then retry."
            }
            Self::OAuthRoute => {
                "Antigravity OAuth owns this connection. Manage OAuth profiles, or disconnect the last one to use agy."
            }
            Self::Unknown => "The backend could not verify Antigravity for this Location.",
        }
    }
}

impl State {
    pub fn copy_text(&self) -> Option<&'static str> {
        match self {
            Self::Settled(Result::Missing) => Some(INSTALL),
            Self::Settled(Result::Unavailable(Failure::AuthenticationRequired)) => Some(LOGIN),
            _ => None,
        }
    }

    pub fn panel(&self, manage: bool, size: (usize, usize)) -> crate::dialog::Panel {
        let retry = &[("r", "retry")][..];
        let (message, actions): (&str, &[(&str, &str)]) = match self {
            Self::Loading(_) => ("Loading local models…", &[]),
            Self::Settled(Result::Missing) if SHELL_INSTALL => (
                "agy was not found. Run the install command in your terminal, then retry.",
                &[("c", "copy install command"), ("r", "retry")],
            ),
            Self::Settled(Result::Missing) => (
                "agy was not found. Follow the installation guide, then make sure agy is on PATH.",
                &[("c", "copy installation guide"), ("r", "retry")],
            ),
            Self::Settled(Result::Unavailable(Failure::AuthenticationRequired)) => (
                "Sign in with agy in this terminal. YCoding checks the connection when sign-in finishes.",
                &[("enter", "sign in"), ("c", "copy command"), ("r", "retry")],
            ),
            Self::Settled(Result::Unavailable(Failure::OAuthRoute)) if manage => (
                Failure::OAuthRoute.message(),
                &[("enter", "manage profiles"), ("r", "retry")],
            ),
            Self::Settled(Result::Unavailable(reason)) => (reason.message(), retry),
            Self::Settled(Result::Empty | Result::Ready(_)) => (
                "No models reported by agy. Check the account and retry.",
                retry,
            ),
            Self::Settled(Result::RuntimeUnavailable) => (
                "The backend did not answer. Check the YCoding connection and retry.",
                retry,
            ),
        };
        crate::authorize::account_panel(
            "Antigravity account",
            self.copy_text(),
            None,
            message,
            actions,
            size,
        )
    }
}

pub(crate) async fn read(client: &Client, location: &Location) -> Result {
    use serde_json::json;
    let checked = compio::time::timeout(
        crate::model::CATALOG_TIMEOUT,
        client.call(
            "provider.get",
            Scope::Location(location.clone()),
            crate::wire::encode(json!({"params":{"providerID":"antigravity"}, "query":{}})),
        ),
    )
    .await;
    match checked {
        Ok(Ok(provider)) => {
            let Ok(provider) = crate::wire::decode(provider) else {
                return Result::RuntimeUnavailable;
            };
            match crate::model::refresh_provider_catalog(client, location).await {
                Ok(catalog) => accept(&provider["data"], catalog),
                Err(_) => Result::RuntimeUnavailable,
            }
        }
        Ok(Err(ycoding_client::Error::Server { type_name, payload }))
            if type_name == "ycoding.v5.ServiceUnavailableError" =>
        {
            let service = crate::wire::decode(payload)
                .ok()
                .and_then(|error| error["service"].as_str().map(str::to_owned));
            failure(service.as_deref())
        }
        Ok(Err(ycoding_client::Error::Server { .. })) => Result::Unavailable(Failure::Unknown),
        Ok(Err(_)) => Result::RuntimeUnavailable,
        Err(_) => Result::Unavailable(Failure::Timeout),
    }
}

pub(crate) fn accept(
    provider: &serde_json::Value,
    catalog: crate::model::ProviderCatalog,
) -> Result {
    let mut listed = catalog
        .providers
        .iter()
        .filter(|listed| listed["id"] == "antigravity");
    let acp_only = crate::connect::is_antigravity_cli_provider(provider)
        && listed
            .next()
            .is_some_and(crate::connect::is_antigravity_cli_provider)
        && listed.next().is_none()
        && catalog
            .models
            .iter()
            .filter(|model| crate::model::is_antigravity(model))
            .all(crate::model::is_antigravity_cli);
    if !acp_only {
        return Result::Unavailable(Failure::OAuthRoute);
    }
    if catalog.models.iter().any(crate::model::is_antigravity) {
        Result::Ready(catalog)
    } else {
        Result::Empty
    }
}

pub(crate) fn failure(service: Option<&str>) -> Result {
    Result::Unavailable(match service {
        Some("antigravity.missing") => return Result::Missing,
        Some("antigravity.empty") => return Result::Empty,
        Some("antigravity.home_directory") => Failure::HomeDirectory,
        Some("antigravity.timeout") => Failure::Timeout,
        Some("antigravity.output_limit") => Failure::OutputLimit,
        Some("antigravity.invalid_listing") => Failure::InvalidListing,
        Some("antigravity.process_error") => Failure::ProcessError,
        Some("antigravity.cli_failure") => Failure::CliDiagnostics,
        Some("antigravity.authentication_required") => Failure::AuthenticationRequired,
        Some("antigravity.subscription_required") => Failure::SubscriptionRequired,
        _ => Failure::Unknown,
    })
}

pub(super) fn bundled() -> Option<std::process::Command> {
    let frontend = std::env::current_exe().ok()?.canonicalize().ok()?;
    let runtime = frontend.with_file_name(if cfg!(windows) {
        "ycoding-runtime.exe"
    } else {
        "ycoding-runtime"
    });
    if !std::fs::symlink_metadata(&runtime)
        .ok()?
        .file_type()
        .is_file()
    {
        return None;
    }
    let mut command = std::process::Command::new(runtime);
    command
        .env_remove("YCODING_PASSWORD")
        .env_remove("YCODING_SERVER_PASSWORD");
    Some(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscription_required_is_actionable_and_not_linked() {
        let panel = State::Settled(failure(Some("antigravity.subscription_required")))
            .panel(false, (120, 30));
        assert!(
            panel
                .lines
                .iter()
                .any(|line| line.text.contains("requires an active subscription"))
        );
        assert!(!panel.lines.iter().any(|line| line.text.contains(LOGIN)));
    }

    fn listing(
        provider: serde_json::Value,
        models: Vec<serde_json::Value>,
    ) -> (serde_json::Value, crate::model::ProviderCatalog) {
        (
            provider.clone(),
            crate::model::ProviderCatalog {
                models,
                providers: vec![provider],
            },
        )
    }

    fn acp() -> serde_json::Value {
        serde_json::json!({"id":"antigravity","package":"antigravity-acp"})
    }

    fn oauth() -> serde_json::Value {
        serde_json::json!({"id":"antigravity","package":"@ai-sdk/google"})
    }

    fn model(package: Option<&str>) -> serde_json::Value {
        serde_json::json!({"providerID":"antigravity","id":"fixture","enabled":true,"package":package})
    }

    #[test]
    fn only_acp_packages_make_the_subscription_ready() {
        let outcome = |provider: serde_json::Value,
                       listed: serde_json::Value,
                       models: Vec<serde_json::Value>| {
            let (_, mut catalog) = listing(listed, models);
            catalog
                .models
                .push(serde_json::json!({"providerID":"openai","id":"gpt","enabled":true}));
            accept(&provider, catalog)
        };
        assert!(matches!(
            outcome(acp(), acp(), vec![model(Some("antigravity-acp"))]),
            Result::Ready(_)
        ));
        for (provider, listed, models) in [
            (oauth(), oauth(), vec![model(None)]),
            (oauth(), acp(), vec![model(Some("antigravity-acp"))]),
            (acp(), oauth(), vec![model(Some("antigravity-acp"))]),
            (acp(), acp(), vec![model(None)]),
            (acp(), acp(), vec![model(Some("@ai-sdk/google"))]),
        ] {
            assert!(matches!(
                outcome(provider, listed, models),
                Result::Unavailable(Failure::OAuthRoute)
            ));
        }
        let (_, mut mixed) = listing(
            acp(),
            vec![
                model(Some("antigravity-acp")),
                model(Some("@ai-sdk/google")),
            ],
        );
        mixed.models.push(model(None));
        assert!(matches!(
            accept(&acp(), mixed),
            Result::Unavailable(Failure::OAuthRoute)
        ));
        let (_, mut unlisted) = listing(acp(), vec![model(Some("antigravity-acp"))]);
        unlisted.providers.clear();
        assert!(matches!(
            accept(&acp(), unlisted),
            Result::Unavailable(Failure::OAuthRoute)
        ));
        let headless = serde_json::json!({"providerID":"antigravity","id":"headless","package":"antigravity-acp"});
        assert!(matches!(
            outcome(acp(), acp(), vec![headless]),
            Result::Empty
        ));
        assert!(matches!(outcome(acp(), acp(), Vec::new()), Result::Empty));
    }

    #[test]
    fn oauth_route_panel_offers_profile_management_only_when_linked() {
        let state = State::Settled(Result::Unavailable(Failure::OAuthRoute));
        let text = |manage: bool| {
            state
                .panel(manage, (120, 30))
                .lines
                .iter()
                .map(|line| line.text.clone())
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(text(true).contains("manage profiles") && text(true).contains("OAuth owns"));
        assert!(!text(false).contains("manage profiles") && text(false).contains("retry"));
    }
}
