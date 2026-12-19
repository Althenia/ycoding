use crate::quota_interval::Interval;
use crate::ui::Read;

pub(super) fn interval_summary(read: Option<&Read<Interval>>) -> (&'static str, String) {
    match read {
        Some(Read::Ready(interval)) => (interval.status_label(), interval.label()),
        Some(Read::Loading) => ("Loading from runtime", "Loading".into()),
        Some(Read::Failed(_)) => ("Unavailable", "Unavailable".into()),
        Some(Read::Unavailable) | None => ("Not reported by runtime", "Unavailable".into()),
    }
}

pub(super) fn is_preset_selected(preset_seconds: u32, read: Option<&Read<Interval>>) -> bool {
    matches!(
        read,
        Some(Read::Ready(interval)) if interval.refresh_interval_seconds == preset_seconds
    )
}

pub(super) fn provider_count_label(read: &Read<usize>) -> String {
    match read {
        Read::Ready(count) => count.to_string(),
        Read::Loading => "Loading".into(),
        Read::Failed(_) | Read::Unavailable => "Unavailable".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_quota_interval_projection_truthfully() {
        assert_eq!(
            interval_summary(None),
            ("Not reported by runtime", "Unavailable".into())
        );
        assert_eq!(
            interval_summary(Some(&Read::Unavailable)),
            ("Not reported by runtime", "Unavailable".into())
        );
        assert_eq!(
            interval_summary(Some(&Read::Loading)),
            ("Loading from runtime", "Loading".into())
        );
        assert_eq!(
            interval_summary(Some(&Read::Failed("unauthorized".into()))),
            ("Unavailable", "Unavailable".into())
        );

        let default_ready = Read::Ready(Interval {
            refresh_interval_seconds: 300,
            configured: false,
        });
        assert_eq!(
            interval_summary(Some(&default_ready)),
            ("Default interval", "5 minutes".into())
        );
        assert!(is_preset_selected(300, Some(&default_ready)));
        assert!(!is_preset_selected(600, Some(&default_ready)));

        let configured_ready = Read::Ready(Interval {
            refresh_interval_seconds: 600,
            configured: true,
        });
        assert_eq!(
            interval_summary(Some(&configured_ready)),
            ("Configured interval", "10 minutes".into())
        );
        assert!(is_preset_selected(600, Some(&configured_ready)));
        assert!(!is_preset_selected(300, Some(&configured_ready)));
        assert!(!is_preset_selected(300, None));

        assert_eq!(provider_count_label(&Read::Unavailable), "Unavailable");
        assert_eq!(provider_count_label(&Read::Loading), "Loading");
        assert_eq!(
            provider_count_label(&Read::Failed("timeout".into())),
            "Unavailable"
        );
        assert_eq!(provider_count_label(&Read::Ready(2)), "2");
    }
}
