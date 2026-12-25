use super::status::{Changes, fold};
use crate::session::compaction_summary::skill_text;
use ycoding_schema::{
    LosslessString,
    session_message::{self, SkillDeactivation},
    session_skill_status::Info,
};

/// Skill texts a summary passes on. They describe earlier work and activate nothing.
#[derive(Clone, Default)]
pub(in crate::session) struct Guidance {
    texts: Vec<Text>,
    later: Vec<(i64, Change)>,
}

#[derive(Clone)]
struct Text {
    id: String,
    text: String,
    carried: bool,
}

#[derive(Clone)]
enum Change {
    Keep(Text),
    Drop(String),
    Clear,
}

struct Recorded<'a> {
    sequence: i64,
    changes: &'a mut Vec<(i64, Change)>,
}

impl Guidance {
    pub(in crate::session) fn carried(texts: &[String]) -> Self {
        Self {
            texts: texts
                .iter()
                .map(|text| Text {
                    id: identity(text),
                    text: text.clone(),
                    carried: true,
                })
                .collect(),
            later: Vec::new(),
        }
    }

    pub(in crate::session) fn record(&mut self, sequence: i64, message: &session_message::Info) {
        fold(
            &mut Recorded {
                sequence,
                changes: &mut self.later,
            },
            message,
            |_| true,
        );
    }

    /// Applies every change up to `through`; later changes stay recorded.
    pub(in crate::session) fn advance(&mut self, through: i64) {
        let end = self
            .later
            .partition_point(|(sequence, _)| *sequence <= through);
        for (_, change) in self.later.drain(..end) {
            match change {
                Change::Keep(text) => {
                    self.texts.retain(|existing| existing.id != text.id);
                    self.texts.push(text);
                }
                Change::Drop(id) => self.texts.retain(|existing| existing.id != id),
                Change::Clear => self.texts.clear(),
            }
        }
    }

    /// The texts at `through`: every new one, and the newest carried ones within `carried_bytes`.
    pub(in crate::session) fn at(&self, through: i64, carried_bytes: usize) -> Vec<String> {
        let mut current = self.clone();
        current.advance(through);
        let mut left = carried_bytes;
        let mut kept = current
            .texts
            .into_iter()
            .rev()
            .filter(|text| {
                if !text.carried {
                    return true;
                }
                let fits = text.text.len() <= left;
                left = left.saturating_sub(text.text.len());
                fits
            })
            .map(|text| text.text)
            .collect::<Vec<_>>();
        kept.reverse();
        kept
    }
}

impl Changes for Recorded<'_> {
    fn upsert(&mut self, status: Info) {
        let id = readable(&status.id);
        let text = skill_text(
            &readable(&status.name),
            &id,
            &readable(&status.activated_by),
            &readable(status.activation_message_id.as_lossless()),
            &readable(&status.content),
        );
        self.changes.push((
            self.sequence,
            Change::Keep(Text {
                id,
                text,
                carried: false,
            }),
        ));
    }

    fn deactivate(&mut self, changes: Option<&[SkillDeactivation]>) {
        for change in changes.unwrap_or_default() {
            self.changes
                .push((self.sequence, Change::Drop(readable(&change.skill))));
        }
    }

    fn deactivate_all(&mut self, reason: &'static str) {
        if reason != "compacted" {
            self.changes.push((self.sequence, Change::Clear));
        }
    }
}

fn identity(text: &str) -> String {
    let first = text.lines().next().unwrap_or_default();
    first
        .strip_prefix("Active skill: ")
        .and_then(|first| first.strip_suffix(")."))
        .and_then(|first| first.rsplit_once(" ("))
        .map_or(text, |(_, id)| id)
        .to_string()
}

fn readable(value: &LosslessString) -> String {
    value.to_utf8().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::Guidance;
    use ycoding_schema::{DomainDecode, parse_json, session_message::Info};

    fn message(json: &str) -> Info {
        Info::decode(&parse_json(json).unwrap()).unwrap()
    }

    fn activation(id: &str, text: &str) -> Info {
        message(&format!(
            r#"{{"id":"msg_{id}","type":"skill","skill":"{id}","name":"{id}","text":"{text}","time":{{"created":1}}}}"#
        ))
    }

    #[test]
    fn a_carried_skill_stays_once_until_an_agent_switch_and_never_returns() {
        let mut first = Guidance::default();
        first.record(1, &activation("review", "Review rules"));
        let earlier = first.at(1, 0);
        assert_eq!(earlier.len(), 1);

        let quiet = Guidance::carried(&earlier);
        assert_eq!(quiet.at(9, 4_096), earlier);

        let mut renewed = Guidance::carried(&earlier);
        renewed.record(3, &activation("review", "New review rules"));
        let current = renewed.at(9, 4_096);
        assert_eq!(current.len(), 1);
        assert!(current[0].contains("New review rules"));
        assert_eq!(renewed.at(2, 4_096), earlier);

        let mut switched = Guidance::carried(&earlier);
        switched.record(
            4,
            &message(
                r#"{"id":"msg_agent","type":"agent-switched","agent":"plan","time":{"created":1}}"#,
            ),
        );
        assert!(switched.at(9, 4_096).is_empty());
        assert!(
            Guidance::carried(&switched.at(9, 4_096))
                .at(20, 4_096)
                .is_empty()
        );
    }

    #[test]
    fn carried_skills_stay_within_their_share_and_the_newest_win() {
        let texts = (0..40)
            .map(|index| format!("Active skill: s{index} (s{index}).\n{}", "x".repeat(1_000)))
            .collect::<Vec<_>>();
        let kept = Guidance::carried(&texts).at(1, 4_096);
        assert_eq!(kept, texts[37..]);
    }
}
