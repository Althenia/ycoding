use crate::quota_interval::Interval;
use crate::ui::Read;

pub(super) fn quota_checks_card_value(read: Option<&Read<Interval>>) -> String {
    match read {
        Some(Read::Ready(interval)) => interval.label(),
        Some(Read::Loading) => "Loading".into(),
        Some(Read::Failed(_)) => "Read failed".into(),
        Some(Read::Unavailable) | None => "Not loaded".into(),
    }
}

pub(super) fn interval_summary(read: Option<&Read<Interval>>) -> (&'static str, String) {
    let status = match read {
        Some(Read::Ready(interval)) => interval.status_label(),
        Some(Read::Loading) => "Loading from runtime",
        Some(Read::Failed(_)) => "Could not read from runtime",
        Some(Read::Unavailable) | None => "Not loaded from runtime",
    };
    (status, quota_checks_card_value(read))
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
        Read::Failed(_) => "Read failed".into(),
        Read::Unavailable => "Not loaded".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_quota_interval_projection_truthfully() {
        assert_eq!(
            interval_summary(None),
            ("Not loaded from runtime", "Not loaded".into())
        );
        assert_eq!(
            interval_summary(Some(&Read::Unavailable)),
            ("Not loaded from runtime", "Not loaded".into())
        );
        assert_eq!(
            interval_summary(Some(&Read::Loading)),
            ("Loading from runtime", "Loading".into())
        );
        assert_eq!(
            interval_summary(Some(&Read::Failed("unauthorized".into()))),
            ("Could not read from runtime", "Read failed".into())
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

        assert_eq!(provider_count_label(&Read::Unavailable), "Not loaded");
        assert_eq!(provider_count_label(&Read::Loading), "Loading");
        assert_eq!(
            provider_count_label(&Read::Failed("timeout".into())),
            "Read failed"
        );
        assert_eq!(provider_count_label(&Read::Ready(2)), "2");
    }

    #[test]
    fn formats_quota_checks_card_value_truthfully_across_read_states() {
        assert_eq!(quota_checks_card_value(None), "Not loaded");
        assert_eq!(
            quota_checks_card_value(Some(&Read::Unavailable)),
            "Not loaded"
        );
        assert_eq!(quota_checks_card_value(Some(&Read::Loading)), "Loading");
        assert_eq!(
            quota_checks_card_value(Some(&Read::Failed("timeout".into()))),
            "Read failed"
        );
        let default_ready = Read::Ready(Interval {
            refresh_interval_seconds: 300,
            configured: false,
        });
        assert_eq!(quota_checks_card_value(Some(&default_ready)), "5 minutes");
        let configured_ready = Read::Ready(Interval {
            refresh_interval_seconds: 600,
            configured: true,
        });
        assert_eq!(
            quota_checks_card_value(Some(&configured_ready)),
            "10 minutes"
        );
    }

    #[test]
    fn formats_quota_refresh_summary_for_custom_non_preset_intervals() {
        let custom_ready = Read::Ready(Interval {
            refresh_interval_seconds: 180,
            configured: true,
        });
        assert_eq!(
            interval_summary(Some(&custom_ready)),
            ("Configured interval", "180 seconds".into())
        );
        assert!(!is_preset_selected(60, Some(&custom_ready)));
        assert!(!is_preset_selected(300, Some(&custom_ready)));
        assert!(is_preset_selected(180, Some(&custom_ready)));
    }
}
