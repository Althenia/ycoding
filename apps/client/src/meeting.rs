use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct Recent {
    pub meeting_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    pub title: String,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub elapsed_ms: Option<u64>,
}

impl Recent {
    pub fn stamp(&self) -> String {
        self.elapsed_ms.map_or_else(
            || "--:--".to_owned(),
            |time| format!("{:02}:{:02}", time / 60_000, (time / 1_000) % 60),
        )
    }

    pub fn matches(&self, query: &str) -> bool {
        let needle = query.trim().to_ascii_lowercase();
        needle.is_empty() || self.title.to_ascii_lowercase().contains(&needle)
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct Card {
    pub meeting: Recent,
    pub revision: String,
    pub source: String,
    pub coverage: String,
    pub unresolved: u32,
    pub issue: Option<String>,
}

impl Card {
    pub fn can_stop_passive(&self) -> bool {
        self.source == "YMinutes"
            && self.meeting.meeting_id.starts_with("meet_passive_")
            && matches!(
                self.meeting.status.as_str(),
                "recording" | "stopping" | "interrupted"
            )
            && project_session(self.meeting.session_id.as_deref()).is_ok()
    }

    pub fn detail(&self) -> String {
        let date = self
            .meeting
            .created_at
            .split('T')
            .next()
            .unwrap_or_default();
        format!(
            "{date} · {} · {} · {} to review",
            self.source, self.coverage, self.unresolved
        )
    }

    pub fn analyze(
        &self,
        session: Option<&str>,
        question: &str,
        paths: &str,
    ) -> Result<Value, &'static str> {
        let paths = paths
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        if paths.len() > 12 || paths.iter().any(|s| s.encode_utf16().count() > 1024) {
            return Err("Choose at most 12 project paths, one per line");
        }
        let mut body = json!({"meeting_id":self.meeting.meeting_id,"revision":self.revision,"action":"analyze","paths":paths});
        if !paths.is_empty() {
            body["session_id"] = json!(project_session(session)?);
        }
        if !question.trim().is_empty() {
            body["text"] = json!(bounded(question, 4096)?);
        }
        Ok(body)
    }
}

const SESSION: &str = "Open a private Session in this project first";
fn project_session(id: Option<&str>) -> Result<&str, &'static str> {
    id.filter(|text| {
        !text.is_empty()
            && text.trim() == *text
            && text.encode_utf16().count() <= 128
            && !text.chars().any(char::is_control)
    })
    .ok_or(SESSION)
}

pub fn passive(
    session: Option<&str>,
    provider: &str,
    track: &str,
    device: &str,
) -> Result<Value, &'static str> {
    if track == "screen" {
        return Err("For screen evidence, import an authorized YMinutes package");
    }
    if !matches!(provider, "google" | "openai") || !matches!(track, "remote" | "mic") {
        return Err("Select one audio source and one provider");
    }
    if device.trim() != device || device.chars().any(char::is_control) {
        return Err("Enter the exact YMinutes device ID");
    }
    let device = bounded(device, 256)?;
    Ok(
        json!({"action":"passive-start","session_id":project_session(session)?,"provider":provider,"track":track,"device":device}),
    )
}

fn bounded(text: &str, max: usize) -> Result<&str, &'static str> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Enter a value first");
    }
    if text.encode_utf16().count() > max {
        return Err("Shorten the selected text");
    }
    Ok(text)
}

pub fn recording(
    session: Option<&str>,
    location: &str,
    provider: Option<&str>,
) -> Result<Value, &'static str> {
    let path = bounded(location, 4096)?;
    let mut body = json!({"session_id":project_session(session)?,"action":"import"});
    if path.starts_with("yminutes://") {
        body["package"] = json!(bounded(path, 512)?);
    } else {
        let Some(provider @ ("openai" | "google")) = provider else {
            return Err("Choose the provider that will receive this recording");
        };
        body["path"] = json!(path);
        body["provider"] = json!(provider);
    }
    Ok(body)
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct Segment {
    pub id: String,
    pub text: String,
    pub source: Option<String>,
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
    pub original_text: Option<String>,
    pub translated_text: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct Moment {
    pub segment: Segment,
    pub revision: u64,
    pub finalised: bool,
    pub raw_text: Option<String>,
    pub speaker: Option<String>,
    pub track: Option<String>,
    pub precision: Option<String>,
    pub frame_id: Option<String>,
    pub evidence_id: Option<String>,
    pub source_id: Option<String>,
    pub evidence_revision: Option<u64>,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub flags: Vec<String>,
}

fn stamp(ms: u64) -> String {
    format!("{:02}:{:02}.{:03}", ms / 60000, ms / 1000 % 60, ms % 1000)
}
impl Moment {
    pub fn detail(&self) -> String {
        let mut parts = vec![match (self.segment.start_ms, self.segment.end_ms) {
            (Some(a), Some(b)) => format!("{}–{}", stamp(a), stamp(b)),
            (Some(a), _) => stamp(a),
            _ => "Time unavailable".into(),
        }];
        if let Some(source) = &self.segment.source {
            parts.push(source.clone());
        }
        if let Some(track) = &self.track {
            parts.push(track.clone());
        }
        if self.track.as_deref() == Some("mixed") {
            parts.push("speaker unknown".into());
        } else if let Some(speaker) = &self.speaker {
            parts.push(speaker.clone());
        }
        parts.push(if self.finalised {
            format!("r{}", self.revision)
        } else {
            "Provisional".into()
        });
        parts.extend(
            self.precision
                .iter()
                .chain(&self.languages)
                .chain(&self.flags)
                .cloned(),
        );
        parts.join(" · ")
    }
    pub fn original(&self) -> Option<&str> {
        self.raw_text
            .as_deref()
            .or(self.segment.original_text.as_deref())
            .filter(|s| *s != self.segment.text)
    }
    pub fn correct(&self, meeting: &str, text: &str) -> Result<Value, &'static str> {
        if !self.finalised {
            return Err("Only finalized evidence can be corrected");
        }
        Ok(
            json!({"action":"correct","meeting_id":meeting,"revision":self.revision.to_string(),"segment_id":self.segment.id,"text":bounded(text,4096)?}),
        )
    }
    pub fn can_clip(&self) -> bool {
        self.evidence_id.is_some()
            && self
                .track
                .as_deref()
                .is_some_and(|t| !t.is_empty() && t != "mixed")
            && self
                .segment
                .start_ms
                .zip(self.segment.end_ms)
                .is_some_and(|(start, end)| end > start && end - start <= 300_000)
            && matches!(
                self.segment.source.as_deref(),
                Some("remote" | "microphone")
            )
    }
    pub fn can_frame(&self) -> bool {
        self.evidence_id.is_some()
            && matches!(self.segment.source.as_deref(), Some("visual" | "ocr"))
            && self.frame_id.as_ref().is_some_and(|id| {
                !id.is_empty()
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            })
    }
    pub fn artifact(
        &self,
        meeting: &str,
        session: Option<&str>,
        action: &str,
    ) -> Result<Value, &'static str> {
        if !match action {
            "frame" => self.can_frame(),
            "clip" => self.can_clip(),
            _ => false,
        } {
            return Err("No such artifact for this moment");
        }
        Ok(
            json!({"action":action,"meeting_id":meeting,"segment_id":self.segment.id,"session_id":project_session(session)?,"revision":self.revision.to_string(),"preview":true}),
        )
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Preview {
    pub segment_id: String,
    pub revision: u64,
    pub mime: String,
    pub bytes: std::sync::Arc<[u8]>,
}

impl std::fmt::Debug for Preview {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Preview")
            .field("size", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

impl Preview {
    pub fn from_domain(mut response: crate::Domain, request: &Value) -> Result<Self, &'static str> {
        use crate::Domain;
        const INVALID: &str = "The selected media could not be verified. Refresh this observation.";
        fn take(value: &mut Domain, name: &str) -> Option<Domain> {
            let Domain::Object(entries) = value else {
                return None;
            };
            let index = entries
                .iter()
                .position(|(key, _)| key.iter().copied().eq(name.encode_utf16()))?;
            Some(entries.swap_remove(index).1)
        }
        fn string(value: &mut Domain, name: &str) -> Result<String, &'static str> {
            let Some(Domain::Text(text)) = take(value, name) else {
                return Err(INVALID);
            };
            String::from_utf16(&text).map_err(|_| INVALID)
        }
        if request["preview"] != true
            || string(&mut response, "state")? != "available"
            || request["meeting_id"] != string(&mut response, "meeting_id")?
            || take(&mut response, "issue").is_some()
        {
            return Err(INVALID);
        }
        if let Some(session) = take(&mut response, "session_id") {
            let Domain::Text(session) = session else {
                return Err(INVALID);
            };
            if request["session_id"] != String::from_utf16(&session).map_err(|_| INVALID)? {
                return Err(INVALID);
            }
        }
        let mut payload = take(&mut response, "preview")
            .ok_or("No verified preview available. Update the connected runtime or YMinutes.")?;
        let segment_id = string(&mut payload, "segment_id")?;
        let mime = string(&mut payload, "mime")?;
        let hash = string(&mut payload, "sha256")?;
        let Some(Domain::Number(revision)) = take(&mut payload, "revision") else {
            return Err(INVALID);
        };
        let Some(Domain::Bytes(data)) = take(&mut payload, "data") else {
            return Err(INVALID);
        };
        if request["segment_id"] != segment_id
            || !(1.0..=9_007_199_254_740_991.0).contains(&revision)
            || revision.fract() != 0.0
            || request["revision"].as_str() != Some(revision.to_string().as_str())
            || !(1..=16_777_216).contains(&data.len())
            || take(&mut payload, "size_bytes") != Some(Domain::Number(data.len() as f64))
        {
            return Err(INVALID);
        }
        match (request["action"].as_str(), mime.as_str()) {
            (Some("frame"), "image/png")
                if data.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") && data.len() >= 33 =>
            {
                let dimension =
                    |at| u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
                let (width, height) = (dimension(16), dimension(20));
                if width == 0
                    || height == 0
                    || width > 8192
                    || height > 8192
                    || width * height > 16_777_216
                {
                    return Err(INVALID);
                }
            }
            (Some("clip"), "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/vnd.wave")
                if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WAVE") => {}
            _ => return Err(INVALID),
        }
        let digest = ring::digest::digest(&ring::digest::SHA256, &data);
        if hash
            != digest
                .as_ref()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        {
            return Err(INVALID);
        }
        Ok(Self {
            segment_id,
            revision: revision as u64,
            mime,
            bytes: data.into(),
        })
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct Citation {
    #[serde(default)]
    pub id: String,
    pub path: String,
    pub first_line: u32,
    pub last_line: u32,
    pub revision: String,
    pub excerpt: Option<String>,
    pub issue: Option<String>,
}
impl Citation {
    pub fn label(&self) -> String {
        if self.first_line == 0 {
            return format!("{} · {}", self.path, self.revision);
        }
        format!(
            "{}:{}–{} · {}",
            self.path, self.first_line, self.last_line, self.revision
        )
    }
}
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct Finding {
    pub id: String,
    pub text: String,
    pub status: String,
    #[serde(default)]
    pub segment_ids: Vec<String>,
}
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct Conclusion {
    pub finding: Finding,
    pub revision: String,
    pub kind: String,
    pub stale_reason: Option<String>,
    pub acceptance: Option<String>,
    #[serde(default)]
    pub citations: Vec<Citation>,
    pub work_session: Option<String>,
    pub work_state: Option<String>,
    pub verification: Option<String>,
    pub diff: Option<String>,
}
impl Conclusion {
    pub fn label(&self) -> String {
        format!(
            "{} · {}",
            self.kind,
            if self.stale_reason.is_some() {
                "Needs review"
            } else {
                &self.finding.status
            }
        )
    }
    pub fn previous_work(&self) -> bool {
        self.work_state.as_deref() == Some("previous")
    }
    pub fn permits(&self, action: &str) -> bool {
        let confirmed = self.finding.status == "confirmed";
        let current = self.stale_reason.is_none();
        let linked = project_session(self.work_session.as_deref()).is_ok();
        let ready = confirmed
            && current
            && self
                .acceptance
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
        match action {
            "confirm" => current && !confirmed,
            "reject-finding" => self.finding.status != "rejected",
            "draft" => {
                ready
                    && (self.work_session.is_none() && self.work_state.is_none()
                        || linked && self.previous_work())
            }
            "implement" => ready && linked && self.work_state.as_deref() == Some("draft"),
            _ => false,
        }
    }
    pub fn edit(&self, meeting: &str, action: &str) -> Result<Value, &'static str> {
        if !self.permits(action) {
            return Err("Review the current finding and its acceptance criteria first");
        }
        Ok(
            json!({"action":action,"meeting_id":meeting,"finding_id":self.finding.id,"revision":self.revision}),
        )
    }
}

#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Review {
    pub project: Option<String>,
    pub analysis_session: Option<String>,
    #[serde(default)]
    pub sources: Vec<Citation>,
    #[serde(default)]
    pub cards: Vec<Card>,
    #[serde(default)]
    pub moments: Vec<Moment>,
    #[serde(default)]
    pub conclusions: Vec<Conclusion>,
    pub state: Option<String>,
    pub issue: Option<String>,
    pub summary: Option<String>,
    pub cursor: Option<String>,
}
impl std::fmt::Debug for Review {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Review")
            .field("cards", &self.cards.len())
            .field("moments", &self.moments.len())
            .field("conclusions", &self.conclusions.len())
            .finish_non_exhaustive()
    }
}
impl Review {
    pub fn check(&self, meeting: Option<&str>, finding: Option<&str>) -> Result<(), &'static str> {
        if let Some(id) = self.analysis_session.as_deref() {
            project_session(Some(id))?;
        }
        if let Some(id) = meeting
            && (self.cards.len() != 1 || self.cards[0].meeting.meeting_id != id)
        {
            return Err("Meeting changed. Refresh this review.");
        }
        if let Some(id) = finding {
            let [item] = self.conclusions.as_slice() else {
                return Err("Refresh the selected finding");
            };
            if item.finding.id != id
                || item.finding.segment_ids.is_empty()
                || item.finding.segment_ids.iter().any(|key| {
                    !self
                        .moments
                        .iter()
                        .any(|m| m.finalised && m.segment.id == *key)
                })
            {
                return Err("Cited evidence unavailable. Refresh this review.");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_requires_a_pinned_visual_moment_or_an_unmixed_clip() {
        let mut moment:Moment=serde_json::from_value(json!({"segment":{"id":"s2","text":"ไทย","source":"ocr","start_ms":20,"end_ms":41},"revision":3,"finalised":true,"evidence_id":"obs1","frame_id":"frame_20","track":"screen"})).unwrap();
        let selected = moment.artifact("m1", Some("ses_a"), "frame").unwrap();
        assert_eq!(
            selected,
            json!({"action":"frame","meeting_id":"m1","segment_id":"s2","session_id":"ses_a","revision":"3","preview":true})
        );
        moment.segment.source = Some("remote".into());
        assert!(moment.artifact("m1", Some("ses_a"), "frame").is_err());
        moment.track = Some("mixed".into());
        assert!(moment.artifact("m1", Some("ses_a"), "clip").is_err());
        moment.track = Some("remote".into());
        assert_eq!(
            moment.artifact("m1", Some("ses_a"), "clip").unwrap()["revision"],
            "3"
        );
        moment.segment.end_ms = Some(300021);
        assert!(!moment.can_clip());
    }

    #[test]
    fn typed_preview_verifies_raw_bytes_and_never_formats_their_contents() {
        use crate::Domain;
        let text = |s: &str| Domain::Text(s.encode_utf16().collect());
        let entry = |s: &str, v| (s.encode_utf16().collect(), v);
        let data=b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\x04\0\0\0\0\0\0\0";
        let sha = ring::digest::digest(&ring::digest::SHA256, data)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let request = json!({"action":"clip","preview":true,"revision":"4","segment_id":"s1","meeting_id":"m1"});
        let reply = |bytes: Vec<u8>| {
            Domain::Object(vec![
                entry("meeting_id", text("m1")),
                entry("state", text("available")),
                entry(
                    "preview",
                    Domain::Object(vec![
                        entry("segment_id", text("s1")),
                        entry("revision", Domain::Number(4.0)),
                        entry("size_bytes", Domain::Number(data.len() as f64)),
                        entry("sha256", text(&sha)),
                        entry("mime", text("audio/x-wav")),
                        entry("data", Domain::Bytes(bytes)),
                    ]),
                ),
            ])
        };
        let preview = Preview::from_domain(reply(data.to_vec()), &request).unwrap();
        assert!(preview.bytes.as_ref() == data);
        assert!(!format!("{preview:?}").contains("RIFF"));
        for (key, wrong) in [
            ("action", json!("frame")),
            ("segment_id", json!("s2")),
            ("revision", json!("3")),
            ("meeting_id", json!("m2")),
            ("preview", json!(false)),
        ] {
            let mut other = request.clone();
            other[key] = wrong;
            assert!(Preview::from_domain(reply(data.to_vec()), &other).is_err());
        }
        for (name, value) in [("session_id", "ses_wrong"), ("issue", "revoked")] {
            let mut other = reply(data.to_vec());
            let Domain::Object(fields) = &mut other else {
                unreachable!()
            };
            fields.push(entry(name, text(value)));
            assert!(Preview::from_domain(other, &request).is_err(), "{name}");
        }
        let mut changed = data.to_vec();
        changed[44] ^= 1;
        assert!(Preview::from_domain(reply(changed), &request).is_err());
        assert!(Preview::from_domain(reply(data[..32].to_vec()), &request).is_err());
        assert!(Preview::from_domain(Domain::Null, &request).is_err());
    }

    #[test]
    fn import_requires_an_explicit_session_and_never_sends_a_package_to_a_provider() {
        for session in [None, Some(""), Some(" ")] {
            assert!(recording(session, "sample.wav", Some("google")).is_err());
        }
        for input in ["", " ", "sample.wav"] {
            assert!(recording(Some("ses_1"), input, None).is_err());
        }
        assert_eq!(
            recording(
                Some("ses_1"),
                " yminutes://project/demo/package ",
                Some("google")
            )
            .unwrap(),
            json!({"action":"import","session_id":"ses_1","package":"yminutes://project/demo/package"})
        );
        assert_eq!(
            recording(Some("ses_1"), "recordings/input.mov", Some("openai")).unwrap(),
            json!({"action":"import","session_id":"ses_1","provider":"openai","path":"recordings/input.mov"})
        );
    }

    #[test]
    fn passive_never_replaces_a_source_device_or_provider() {
        for (provider, track, device) in [
            ("openai", "screen", "a"),
            ("google", "screen", "a"),
            ("google", "remote", " a "),
            ("openai", "mic", "a\nb"),
            ("", "mic", "b"),
            ("google", "mixed", "a"),
            ("google", "mic", "  "),
        ] {
            assert!(passive(Some("ses_1"), provider, track, device).is_err());
        }
        assert_eq!(
            passive(Some("ses_1"), "google", "remote", "a").unwrap(),
            json!({"action":"passive-start","session_id":"ses_1","provider":"google","track":"remote","device":"a"})
        );
    }

    #[test]
    fn a_finding_must_reopen_at_the_right_meeting_and_all_its_final_moments() {
        let mut page:Review=serde_json::from_value(json!({"cards":[{"meeting":{"meeting_id":"m1","title":"Review","created_at":"Today","updated_at":"Today","status":"stopped"},"source":"YMinutes","revision":"r1","coverage":"Partial","unresolved":1}],"conclusions":[{"finding":{"id":"f1","text":"Check option","status":"unconfirmed","segment_ids":["s1"]},"revision":"r2","kind":"task","acceptance":"Test omission"}],"moments":[{"segment":{"id":"s1","text":"data_date ไม่บังคับ","start_ms":2378},"track":"mixed","speaker":"Not verified","revision":2,"finalised":false}]})).unwrap();
        assert!(page.check(Some("m1"), Some("f1")).is_err());
        assert!(page.moments[0].correct("m1", "new").is_err());
        page.moments[0].finalised = true;
        assert!(page.check(Some("m2"), Some("f1")).is_err());
        assert!(page.check(Some("m1"), Some("f2")).is_err());
        assert!(page.check(Some("m1"), Some("f1")).is_ok());
        assert!(!page.moments[0].detail().contains("Not verified"));
        assert!(page.moments[0].detail().contains("00:02.378"));
        let item = &mut page.conclusions[0];
        assert!(!item.permits("draft"));
        item.finding.status = "confirmed".into();
        assert!(item.permits("draft"));
        assert!(!item.permits("implement"));
        item.work_state = Some("unavailable".into());
        assert!(!item.permits("draft"));
        item.work_state = Some("previous".into());
        assert!(!item.permits("draft"));
        item.work_session = Some("ses_work".into());
        item.work_state = Some("previous".into());
        assert!(item.permits("draft"));
        assert!(!item.permits("implement"));
        let acceptance = item.acceptance.replace("  ".into());
        assert!(!item.permits("draft"));
        item.acceptance = acceptance;
        item.finding.status = "unconfirmed".into();
        assert!(!item.permits("draft"));
        item.finding.status = "confirmed".into();
        item.work_state = Some("completed".into());
        assert!(!item.permits("draft"));
        assert!(!item.permits("implement"));
        item.work_state = Some("draft".into());
        assert!(item.permits("implement"));
        item.stale_reason = Some("Corrected".into());
        assert!(!item.permits("implement"));
    }
}
