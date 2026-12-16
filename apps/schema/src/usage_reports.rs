use crate::{
    provider_request::{ReportGroup, ReportInput, ReportOrder, ReportSort},
    schema::{NonNegativeInt, PositiveInt},
    usage_dashboard,
};

pub const DAY_MS: i64 = 86_400_000;
pub const OVERVIEW_DAYS: i64 = 7;
pub const OVERVIEW_MODELS: i64 = 8;
pub const REPORT_PAGE_SIZE: i64 = 100;
pub const STATS_PAGE_SIZE: i64 = 200;
pub const INCIDENT_PAGE_SIZE: i64 = 50;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum View {
    #[default]
    Overview,
    Usage,
    Models,
    Daily,
    Hourly,
    Monthly,
    Sessions,
    Projects,
    Stats,
    Agents,
    Prompts,
    Tasks,
    Incidents,
}

impl View {
    pub const ALL: [Self; 13] = [
        Self::Overview,
        Self::Usage,
        Self::Models,
        Self::Daily,
        Self::Hourly,
        Self::Monthly,
        Self::Sessions,
        Self::Projects,
        Self::Stats,
        Self::Agents,
        Self::Prompts,
        Self::Tasks,
        Self::Incidents,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Usage => "Usage",
            Self::Models => "Models",
            Self::Daily => "Daily",
            Self::Hourly => "Hourly",
            Self::Monthly => "Monthly",
            Self::Sessions => "Sessions",
            Self::Projects => "Projects",
            Self::Stats => "Stats",
            Self::Agents => "Agents",
            Self::Prompts => "Prompts",
            Self::Tasks => "Tasks",
            Self::Incidents => "Incidents",
        }
    }

    pub const fn group(self) -> Option<&'static str> {
        Some(match self {
            Self::Models => "model",
            Self::Daily | Self::Stats => "day",
            Self::Hourly => "hour",
            Self::Monthly => "month",
            Self::Sessions => "session",
            Self::Projects => "project",
            Self::Agents => "agent",
            Self::Prompts => "prompt",
            Self::Tasks => "task",
            Self::Overview | Self::Usage | Self::Incidents => return None,
        })
    }

    pub const fn sort(self) -> &'static str {
        match self {
            Self::Daily | Self::Hourly | Self::Monthly | Self::Stats => "key",
            Self::Overview => "cost",
            _ => "tokens",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct IncidentQuery {
    pub group: &'static str,
    pub offset: i64,
    pub limit: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Query {
    Dashboard(Box<usage_dashboard::Input>),
    Incidents(IncidentQuery),
}

pub fn default_query(view: View, now_ms: i64) -> Query {
    let today = now_ms.div_euclid(DAY_MS);
    let tomorrow = (today + 1) * DAY_MS;
    let report = |group: &str, limit: i64, sort: &str, range: Option<(i64, i64)>| ReportInput {
        provider_id: None,
        model_id: None,
        profile: None,
        selected_effort: None,
        group: ReportGroup(group.into()),
        time_zone: None,
        from: range.and_then(|(from, _)| NonNegativeInt::new(from.max(0)).ok()),
        to: range.and_then(|(_, to)| NonNegativeInt::new(to.max(0)).ok()),
        offset: NonNegativeInt::new(0).ok(),
        limit: PositiveInt::new(limit).ok(),
        sort: Some(ReportSort(sort.into())),
        order: Some(ReportOrder(
            if sort == "key" { "asc" } else { "desc" }.into(),
        )),
    };
    let dashboard = |daily, monthly, breakdown| {
        Query::Dashboard(Box::new(usage_dashboard::Input {
            daily,
            monthly,
            breakdown,
            refresh: None,
        }))
    };
    match view {
        View::Incidents => Query::Incidents(IncidentQuery {
            group: "model",
            offset: 0,
            limit: INCIDENT_PAGE_SIZE,
        }),
        View::Usage => dashboard(None, None, None),
        View::Overview => {
            let week = Some(((today - (OVERVIEW_DAYS - 1)) * DAY_MS, tomorrow));
            dashboard(
                Some(report("day", OVERVIEW_DAYS, "key", week)),
                None,
                Some(report("model", OVERVIEW_MODELS, view.sort(), week)),
            )
        }
        View::Stats => {
            let year = Some(((today - ((today + 4) % 7 + 51 * 7)) * DAY_MS, tomorrow));
            dashboard(
                Some(report("day", STATS_PAGE_SIZE, "key", year)),
                Some(report("model", 1, "tokens", year)),
                Some(report("session", 1, "key", year)),
            )
        }
        View::Models
        | View::Daily
        | View::Hourly
        | View::Monthly
        | View::Sessions
        | View::Projects
        | View::Agents
        | View::Prompts
        | View::Tasks => dashboard(
            None,
            None,
            view.group()
                .map(|group| report(group, REPORT_PAGE_SIZE, view.sort(), None)),
        ),
    }
}

pub fn prepared_inputs(now_ms: i64) -> Vec<ReportInput> {
    let mut inputs: Vec<ReportInput> = Vec::new();
    for view in View::ALL {
        let Query::Dashboard(input) = default_query(view, now_ms) else {
            continue;
        };
        for report in [input.daily, input.monthly, input.breakdown]
            .into_iter()
            .flatten()
        {
            if !inputs.contains(&report) {
                inputs.push(report);
            }
        }
    }
    inputs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DomainDecode, parse_json};

    const NOW: i64 = 1_800_000_000_000;

    fn dashboard(view: View) -> usage_dashboard::Input {
        match default_query(view, NOW) {
            Query::Dashboard(input) => *input,
            Query::Incidents(_) => panic!("dashboard query expected"),
        }
    }

    fn input(source: &str) -> usage_dashboard::Input {
        usage_dashboard::Input::decode(&parse_json(source).unwrap()).unwrap()
    }

    #[test]
    fn overview_is_the_seven_utc_days_and_eight_costliest_models() {
        let (from, to) = (1_799_452_800_000_i64, 1_800_057_600_000_i64);
        assert_eq!(
            dashboard(View::Overview),
            input(&format!(
                r#"{{"daily":{{"group":"day","from":{from},"to":{to},"offset":0,"limit":7,"sort":"key","order":"asc"}},"breakdown":{{"group":"model","from":{from},"to":{to},"offset":0,"limit":8,"sort":"cost","order":"desc"}}}}"#
            ))
        );
    }

    #[test]
    fn every_view_has_one_default_and_reports_are_deduplicated() {
        assert_eq!(View::ALL.len(), 13);
        assert_eq!(
            default_query(View::Incidents, NOW),
            Query::Incidents(IncidentQuery {
                group: "model",
                offset: 0,
                limit: 50
            })
        );
        assert_eq!(dashboard(View::Usage), input("{}"));
        assert_eq!(
            dashboard(View::Hourly),
            input(
                r#"{"breakdown":{"group":"hour","offset":0,"limit":100,"sort":"key","order":"asc"}}"#
            )
        );
        assert_eq!(prepared_inputs(NOW).len(), 14);
    }
}
