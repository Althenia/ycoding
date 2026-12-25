use super::{
    context_pressure::{Usage, estimated_input_tokens},
    js_pattern::Pattern,
    prompt_cache::sha256,
    summary_toon::{self, Confidence, Decision, DecisionStatus, Fact, Memory, ParseOptions},
};
use std::{
    collections::{BTreeSet, HashSet},
    future::Future,
    pin::Pin,
    sync::{Arc, LazyLock},
    time::Instant,
};
use ycoding_ai::llm;
use ycoding_schema::{JsonValue, session_compaction::FailureCode as Failure, session_message};
use ycoding_store::analytics::operations::{Metric, Outcome, record};

pub const SUMMARY_TEMPLATE: &str = "Output exactly one TOON document, and nothing else, rooted at conversation_memory.\n\nUse this exact field schema and order:\n\nconversation_memory:\n  version: 2\n  through_sequence: 0\n  objective: \"\"\n  in_progress: []\n  pending: []\n  blocked: []\n  decision: []\n  skill: []\n  requirements: []\n  acceptance_criteria: []\n  current_state: \"\"\n  facts: []\n  preferences: []\n  constraints: []\n  completed: []\n  unresolved: []\n  important_identifiers: []\n  continuation: \"\"\n\nReplace through_sequence with the exact supplied sequence. decision rows have { text, status }, where status is accepted, rejected, or superseded. facts rows have { text, confidence }, where confidence is confirmed, likely, or uncertain. Every other collection is a string array; use [] when there is no value. in_progress contains work actively underway, pending contains not-started next work, blocked contains work that cannot proceed and why, and skill contains active skill names plus any practices that must continue.\n\nKeep the memory terse and factual. Recover the objective from user requests and the prior checkpoint. Synthetic observations, tool output and assistant plans are evidence of progress, not new user requests. Preserve still-true goals, constraints, decisions, exact facts, identifiers, paths, commands, errors, validation state, and remaining risks. Merge a supplied conversation_memory document with newer material and remove only details superseded by newer evidence. Emit no Markdown fences, prose, or commentary.\n\nMake no mistakes. :)\nYou own the memory: check every field and fact against the supplied material before you return it.";

pub const AUTHORITATIVE_STATE_PREFIX: &str = "Authoritative current Session state (JSON):";

#[cfg(test)]
mod tests {
    use super::{
        Choice, Plan, Rank, Run, Settings, Source, SourceSet, generate, local, parsed_memory,
        summary_toon,
    };
    use std::{
        future::Future,
        pin::Pin,
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };
    use ycoding_schema::{DomainDecode, parse_json, session_message};

    fn source(sequence: i64, kind: &str, text: &str) -> Source {
        let value = parse_json(
            &serde_json::json!({
                "type": kind,
                "id": format!("msg_{sequence}"),
                "text": text,
                "time": { "created": sequence },
            })
            .to_string(),
        )
        .unwrap();
        let message = session_message::Info::decode(&value).unwrap();
        Source::new(message.id().clone(), sequence, kind, Some(&message), &value)
    }

    struct Entries(Vec<Source>);

    impl SourceSet for Entries {
        fn sources(&self) -> &[Source] {
            &self.0
        }
    }

    async fn prompts(entries: i64, rank: Option<Rank<'_>>) -> Vec<String> {
        let request = "Repair the nightly report.";
        let sources = std::iter::once(source(1, "user", request))
            .chain((2..=entries + 1).map(|sequence| {
                source(
                    sequence,
                    "synthetic",
                    &format!("mark{sequence}x routine detail. ").repeat(80),
                )
            }))
            .chain([source(entries + 2, "user", "Continue with the report.")])
            .collect::<Vec<_>>();
        let first = parsed_memory(
            &local(
                &sources,
                &Settings {
                    max_bytes: 3_000,
                    max_input_tokens: 4_096,
                    accepts: &|_, _| true,
                    required_texts: Vec::new(),
                    required_skills: Vec::new(),
                    previous: None,
                },
                None,
            )
            .unwrap(),
            entries + 2,
        )
        .unwrap();
        let run = Run::new(
            Arc::new(Entries(sources)),
            Arc::new(Plan {
                max_calls: 4,
                max_bytes: 8_000,
                max_input_tokens: 4_096,
                accepts: Arc::new(|_, _| true),
                required_skills: Vec::new(),
                previous: None,
            }),
        )
        .unwrap();
        let sent = Mutex::new(Vec::new());
        let attempt = |text: String,
                       _: Instant|
         -> Pin<Box<dyn Future<Output = Option<String>> + Send + '_>> {
            let marker = "up to and including ";
            let through = text[text.find(marker).unwrap() + marker.len()..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse()
                .unwrap();
            sent.lock().unwrap().push(text);
            let mut memory = first.clone();
            memory.through_sequence = through;
            memory.facts.clear();
            Box::pin(async move { Some(summary_toon::encode(&memory)) })
        };
        generate(
            run,
            &attempt,
            rank,
            Instant::now() + Duration::from_secs(60),
        )
        .await
        .unwrap()
        .unwrap();
        sent.into_inner().unwrap()
    }

    fn whole(prompts: &[String], sequence: i64) -> bool {
        prompts
            .iter()
            .any(|prompt| prompt.matches(&format!("mark{sequence}x")).count() >= 80)
    }

    #[compio::test]
    async fn a_ranking_keeps_the_needed_entries_whole_within_the_passes_and_user_requests_always() {
        let usual = prompts(40, None).await;
        assert!(whole(&usual, 2));
        assert!(!whole(&usual, 41));

        let asked = Mutex::new(Vec::new());
        let rank =
            |choice: Choice| -> Pin<Box<dyn Future<Output = Option<Vec<usize>>> + Send + '_>> {
                let count = choice.groups.len();
                asked.lock().unwrap().push(choice);
                Box::pin(async move { Some((0..count).rev().collect()) })
            };
        let ranked = prompts(40, Some(&rank)).await;
        let asked = asked.into_inner().unwrap();
        assert_eq!(asked.len(), 1);
        assert!((2..=12).contains(&asked[0].groups.len()));
        assert_eq!(asked[0].objective, "Continue with the report.");
        assert!(ranked.len() <= 4);
        assert!((38..=41).all(|sequence| whole(&ranked, sequence)));
        assert!((2..=5).all(|sequence| !whole(&ranked, sequence)));
        assert!((2..=41).all(|sequence| {
            ranked
                .iter()
                .any(|prompt| prompt.contains(&format!("mark{sequence}x")))
        }));
        for request in ["Repair the nightly report.", "Continue with the report."] {
            assert!(ranked.iter().any(|prompt| prompt.contains(request)));
        }
    }

    #[compio::test]
    async fn history_that_fits_asks_for_no_ranking_and_a_failed_ranking_changes_nothing() {
        let calls = Mutex::new(0);
        let refuse = |_: Choice| -> Pin<Box<dyn Future<Output = Option<Vec<usize>>> + Send + '_>> {
            *calls.lock().unwrap() += 1;
            Box::pin(async { None })
        };
        prompts(4, Some(&refuse)).await;
        assert_eq!(*calls.lock().unwrap(), 0);
        assert_eq!(prompts(40, Some(&refuse)).await, prompts(40, None).await);
        assert_eq!(*calls.lock().unwrap(), 1);
    }

    #[test]
    fn checkpoints_keep_user_requests_across_internal_updates_and_recompaction() {
        let request = "Repair the nightly report and keep pending approvals intact.";
        let mut settings = Settings {
            max_bytes: 3000,
            max_input_tokens: 8000,
            accepts: &|_, _| true,
            required_texts: Vec::new(),
            required_skills: Vec::new(),
            previous: None,
        };
        let first = local(
            &[
                source(1, "synthetic", "Objective: internal status refresh."),
                source(2, "user", request),
                source(3, "synthetic", &"Tool shell: completed.\n".repeat(300)),
            ],
            &settings,
            None,
        )
        .unwrap();
        settings.previous = parsed_memory(&first, 3);
        let later = local(
            &[
                source(4, "user", "Continue."),
                source(5, "synthetic", &"Tool grep: completed.\n".repeat(300)),
            ],
            &settings,
            settings.previous.as_ref(),
        )
        .unwrap();
        let checkpoint = parsed_memory(&later, 5).unwrap();
        assert_eq!(checkpoint.objective, request);
        assert!(
            checkpoint
                .facts
                .iter()
                .any(|fact| fact.text.contains(request))
        );
        assert!(
            checkpoint
                .facts
                .iter()
                .any(|fact| fact.text.contains("Continue."))
        );
        assert!(later.len() <= settings.max_bytes);
    }
}

const SOURCE_TEXT_MAX_CHARS: usize = 8_192;
const SOURCE_CAPSULE_MAX_CHARS: usize = 384;
const SKILL_TEXT_MAX_CHARS: usize = 2_048;
const SUMMARY_SCALAR_MAX_CHARS: usize = 2_048;
const USER_REQUEST_PREFIX: &str = "Recorded user request (historical): ";
const USER_REQUEST_MAX_CHARS: usize = 768;
const USER_REQUESTS: usize = 3;

macro_rules! pattern {
    ($name:ident, $source:expr, $flags:expr) => {
        static $name: LazyLock<Pattern> = LazyLock::new(|| Pattern::new($source, $flags));
    };
}

pattern!(LINE_SPLIT, r"(?<=[.!?])\s+|\r?\n", "");
pattern!(SENTENCE_SPLIT, r"(?<=[.!?])\s+", "");
pattern!(REQUIREMENTS_LABEL, r"^requirements?\s*:", "i");
pattern!(
    REQUIREMENT_WORDS,
    r"\b(?:must|shall|required?|never|do not|should)\b",
    "i"
);
pattern!(CRITERIA_LABEL, r"^accept(?:ance)?[ _-]?criteria\s*:", "i");
pattern!(
    CRITERIA_WORDS,
    r"\b(?:accepted only when|acceptance criteria|expected behavior|passes?|verified?)\b",
    "i"
);
pattern!(
    PROGRESS_LABEL,
    r"^(?:progress|completed|validation|todo\s*\[in[_ -]?progress\])\s*:",
    "i"
);
pattern!(
    PROGRESS_WORDS,
    r"\b(?:in progress|implemented|investigated|confirmed|completed|passed|validated)\b",
    "i"
);
pattern!(
    PENDING_LABEL,
    r"^(?:pending|todo(?:\s*\[pending\])?|next action)\s*:",
    "i"
);
pattern!(
    PENDING_WORDS,
    r"\b(?:next|pending|remaining|awaits?|still needs?)\b",
    "i"
);
pattern!(BLOCKER_LABEL, r"^blockers?\s*:", "i");
pattern!(
    BLOCKER_WORDS,
    r"\b(?:blocked|blocker|broke|failed|error)\b",
    "i"
);
pattern!(SKILL_LABEL, r"^active skill\s*:", "i");
pattern!(
    DECISION_LABEL,
    r"^(accepted|rejected|superseded) decision\s*:",
    "i"
);
pattern!(
    DECISION_WORDS,
    r"\b(?:we |was )?(?:chose|decided|selected)\b",
    "i"
);
pattern!(
    CONSTRAINT_WORDS,
    r"\b(?:constraint|without|do not|never|must not|no external)\b",
    "i"
);
pattern!(
    COMPLETED_WORDS,
    r"\b(?:completed|passed|confirmed|validated)\b",
    "i"
);
pattern!(
    UNRESOLVED_WORDS,
    r"\b(?:unresolved|unknown|unclear|question)\b",
    "i"
);
pattern!(NEXT_WORD, r"\bnext\b", "i");
pattern!(TICKET, r"\b[A-Z][A-Z0-9]+-\d+\b", "g");
pattern!(PATH, r#"(?:^|\s)(\/(?:[^\s"'`,]+\/?)+)"#, "g");
pattern!(WHITESPACE, r"\s+", "g");
pattern!(WORD, r"[a-z0-9_-]+", "g");
pattern!(DATA_PREFIX, r"^data:[^;]+;base64,", "i");
pattern!(BASE64_BODY, r"^[A-Za-z0-9+/=\s]+$", "");
pattern!(
    CONTINUE_SESSION,
    r"^continue (?:the )?(?:current )?session",
    ""
);
pattern!(USE_CHECKPOINT, r"^use the checkpoint", "");

#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub message_id: session_message::Id,
    pub terminal_seq: i64,
    pub digest: String,
    pub prompt: String,
    pub extract: String,
    pub capsule: String,
    user_request: bool,
}

impl Source {
    pub fn new(
        message_id: session_message::Id,
        terminal_seq: i64,
        kind: &str,
        message: Option<&session_message::Info>,
        payload: &JsonValue,
    ) -> Self {
        let extract = source_text(message, payload);
        let prompt = format!(
            "{{\"sequence\":{terminal_seq},\"kind\":{},\"content\":{}}}",
            json_string(kind),
            json_string(&extract)
        );
        let capsule = source_capsule(terminal_seq, kind, &extract);
        Self {
            message_id,
            terminal_seq,
            digest: super::context_manifest::payload_digest(payload),
            prompt,
            extract,
            capsule,
            user_request: matches!(message, Some(session_message::Info::User(_))),
        }
    }

    pub fn bytes(&self) -> usize {
        self.prompt.len() + self.extract.len() + self.capsule.len() + self.digest.len()
    }
}

pub struct Settings<'a> {
    pub max_bytes: usize,
    pub max_input_tokens: i64,
    pub accepts: &'a (dyn Fn(&str, i64) -> bool + Sync),
    pub required_texts: Vec<String>,
    pub required_skills: Vec<String>,
    pub previous: Option<Memory>,
}

/// One provider call for a prompt. It ends at the given instant and accounts for itself before it
/// returns.
pub type Generate<'a> = &'a (
        dyn Fn(String, Instant) -> Pin<Box<dyn Future<Output = Option<String>> + Send + 'a>> + Sync
    );
/// Orders the groups from most to least needed for the latest request.
pub type Rank<'a> =
    &'a (dyn Fn(Choice) -> Pin<Box<dyn Future<Output = Option<Vec<usize>>> + Send + 'a>> + Sync);

pub struct Choice {
    pub objective: String,
    pub groups: Vec<String>,
}

const GROUPS: usize = 12;
/// About four bytes make a token; a quarter of each pass stays free for the summary so far.
const MATERIAL_BYTES_PER_TOKEN: usize = 3;
const GROUP_EXCERPT_CHARS: usize = 600;

pub type Accepts = Arc<dyn Fn(&str, i64) -> bool + Send + Sync>;

pub trait SourceSet: Send + Sync {
    fn sources(&self) -> &[Source];
}

pub struct Plan {
    pub max_calls: i64,
    pub max_bytes: usize,
    pub max_input_tokens: i64,
    pub accepts: Accepts,
    pub required_skills: Vec<String>,
    pub previous: Option<Memory>,
}

impl Plan {
    pub fn settings(&self, required_texts: Vec<String>) -> Settings<'_> {
        Settings {
            max_bytes: self.max_bytes,
            max_input_tokens: self.max_input_tokens,
            accepts: &*self.accepts,
            required_texts,
            required_skills: self.required_skills.clone(),
            previous: self.previous.clone(),
        }
    }
}

enum Advance {
    Done(Option<String>),
    Prompt {
        text: String,
        through: i64,
        count: usize,
    },
}

pub struct Run {
    source: Arc<dyn SourceSet>,
    plan: Arc<Plan>,
    cursor: usize,
    memory: Option<Memory>,
    summary: Option<String>,
    last: i64,
    short: BTreeSet<usize>,
}

impl Run {
    pub fn new(source: Arc<dyn SourceSet>, plan: Arc<Plan>) -> Option<Self> {
        let last = source.sources().last()?.terminal_seq;
        let memory = plan.previous.clone().map(without_skills);
        let summary = memory.as_ref().map(summary_toon::encode);
        Some(Self {
            source,
            plan,
            cursor: 0,
            memory,
            summary,
            last,
            short: BTreeSet::new(),
        })
    }

    fn excess(&self) -> usize {
        let source = self.source.sources();
        let fixed = SUMMARY_TEMPLATE.len()
            + self.summary.as_ref().map_or(0, String::len)
            + source
                .iter()
                .map(|entry| entry.prompt.len())
                .max()
                .unwrap_or(0);
        let room = (self.plan.max_input_tokens.max(0) as usize)
            .saturating_mul(MATERIAL_BYTES_PER_TOKEN)
            .saturating_sub(fixed)
            .saturating_mul(self.plan.max_calls.max(0) as usize);
        source
            .iter()
            .map(|entry| entry.prompt.len())
            .sum::<usize>()
            .saturating_sub(room)
    }

    fn groups(&self) -> Vec<Vec<usize>> {
        let source = self.source.sources();
        let latest = source.len().saturating_sub(1);
        let optional = source[..latest]
            .iter()
            .enumerate()
            .filter(|(_, entry)| !entry.user_request && entry.capsule.len() < entry.prompt.len())
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        optional
            .chunks(optional.len().div_ceil(GROUPS).max(1))
            .map(<[usize]>::to_vec)
            .collect()
    }

    fn choice(&self) -> Option<Choice> {
        if self.excess() == 0 {
            return None;
        }
        let source = self.source.sources();
        let groups = self.groups();
        (groups.len() > 1).then(|| Choice {
            objective: source
                .iter()
                .rev()
                .find(|entry| entry.user_request)
                .map(|entry| bounded_text(&entry.extract, GROUP_EXCERPT_CHARS))
                .unwrap_or_default(),
            groups: groups
                .iter()
                .map(|group| {
                    let share = (GROUP_EXCERPT_CHARS / group.len()).max(40);
                    let text = group
                        .iter()
                        .map(|index| bounded_text(&source[*index].capsule, share))
                        .collect::<Vec<_>>()
                        .join("\n");
                    bounded_text(&text, GROUP_EXCERPT_CHARS)
                })
                .collect(),
        })
    }

    fn shorten(&mut self, order: &[usize]) {
        let source = self.source.clone();
        let source = source.sources();
        let groups = self.groups();
        let mut excess = self.excess();
        for index in order
            .iter()
            .rev()
            .filter_map(|group| groups.get(*group))
            .flatten()
        {
            if excess == 0 {
                break;
            }
            let entry = &source[*index];
            self.short.insert(*index);
            excess = excess.saturating_sub(entry.prompt.len() - entry.capsule.len());
        }
    }

    fn advance(&mut self, remote: bool) -> Advance {
        let source = self.source.clone();
        let source = source.sources();
        let plan = self.plan.clone();
        let settings = plan.settings(Vec::new());
        while self.cursor < source.len() {
            let prefix = fit_prefix(
                source,
                self.cursor,
                self.summary.as_deref(),
                settings.max_input_tokens,
                &self.short,
            );
            if prefix.count == 0 {
                let candidate = fallback_checkpoint(
                    &source[self.cursor..],
                    self.last,
                    &settings,
                    self.memory.as_ref(),
                );
                return Advance::Done(finalize(source, &settings, &candidate));
            }
            if remote {
                return Advance::Prompt {
                    text: summary_prompt(self.summary.as_deref(), &prefix.text, prefix.through),
                    through: prefix.through,
                    count: prefix.count,
                };
            }
            let batch = &source[self.cursor..self.cursor + prefix.count];
            let fallback =
                fallback_checkpoint(batch, prefix.through, &settings, self.memory.as_ref());
            self.memory = parsed_memory(&fallback, prefix.through).or(self.memory.take());
            self.summary = Some(self.memory.as_ref().map_or(fallback, summary_toon::encode));
            self.cursor += prefix.count;
        }
        let candidate = self.summary.clone().unwrap_or_else(|| {
            fallback_checkpoint(&[], self.last, &settings, settings.previous.as_ref())
        });
        Advance::Done(finalize(source, &settings, &candidate))
    }

    fn absorb(&mut self, generated: &str, through: i64, count: usize) -> bool {
        let Some(next) = parsed_memory(generated, through) else {
            return false;
        };
        let memory = merge_memory(self.memory.as_ref(), next, through);
        let summary = summary_toon::encode(&memory);
        if !within_budget(summary.len(), self.plan.max_bytes) {
            return false;
        }
        self.memory = Some(memory);
        self.summary = Some(summary);
        self.cursor += count;
        true
    }
}

pub fn generate_local(mut run: Run) -> Option<String> {
    match run.advance(false) {
        Advance::Done(candidate) => candidate,
        Advance::Prompt { .. } => unreachable!(),
    }
}

/// What a call that reached its deadline has left to account for itself.
const SETTLING: std::time::Duration = std::time::Duration::from_secs(5);

pub async fn generate(
    mut run: Run,
    attempt: Generate<'_>,
    rank: Option<Rank<'_>>,
    deadline: Instant,
) -> Result<Option<String>, Failure> {
    let mut passes = 0;
    let mut fallback = None;
    let result = async {
        if let Some(rank) = rank {
            let (next, choice) = offload(move || {
                let choice = run.choice();
                (run, choice)
            })
            .await?;
            run = next;
            if let Some(choice) = choice
                && let Some(order) = rank(choice).await
            {
                run.shorten(&order);
            }
        }
        loop {
            let remote = passes < run.plan.max_calls.max(0) as u64;
            let (next, step) = offload(move || {
                let step = run.advance(remote);
                (run, step)
            })
            .await?;
            run = next;
            let (text, through, count) = match step {
                Advance::Done(candidate) => return Ok(candidate),
                Advance::Prompt {
                    text,
                    through,
                    count,
                } => (text, through, count),
            };
            let generated = if Instant::now() >= deadline {
                None
            } else {
                passes += 1;
                crate::exec::timeout_at(deadline + SETTLING, attempt(text, deadline))
                    .await
                    .ok()
                    .flatten()
            };
            match generated {
                Some(generated) => {
                    let (next, accepted) = offload(move || {
                        let accepted = run.absorb(&generated, through, count);
                        (run, accepted)
                    })
                    .await?;
                    run = next;
                    if accepted {
                        continue;
                    }
                    fallback = Some(Outcome::Failed);
                }
                None if Instant::now() >= deadline => fallback = Some(Outcome::Timeout),
                None => fallback = Some(Outcome::Failed),
            }
            return offload(move || generate_local(run)).await;
        }
    }
    .await;
    record(
        Metric::CompactionHelperPasses,
        passes,
        if result.as_ref().is_ok_and(Option::is_some) {
            Outcome::Ok
        } else {
            Outcome::Failed
        },
    );
    if let Some(outcome) = fallback {
        record(Metric::CompactionLocalFallback, 1, outcome);
    }
    result
}

async fn offload<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Failure> {
    crate::exec::spawn_blocking(work)
        .await
        .map_err(|_| Failure::MigrationFailed)
}

#[cfg(test)]
fn local(source: &[Source], settings: &Settings<'_>, memory: Option<&Memory>) -> Option<String> {
    let last = source.last()?.terminal_seq;
    let candidate = fallback_checkpoint(source, last, settings, memory);
    finalize(source, settings, &candidate)
}

pub fn finalize(source: &[Source], settings: &Settings<'_>, candidate: &str) -> Option<String> {
    let through = source.last()?.terminal_seq;
    if let Ok(parsed) = summary_toon::parse(
        candidate,
        &ParseOptions {
            through_sequence: through,
        },
    ) && let Some(repaired) = validate_checkpoint(source, settings, Some(&parsed), through)
    {
        return Some(repaired);
    }
    validate_checkpoint(source, settings, settings.previous.as_ref(), through)
}

/// Folds the oldest material into a memory of at most `max_bytes`, without a model.
pub fn fold(source: &[Source], max_bytes: usize, previous: Option<&Memory>) -> Option<Memory> {
    let through = source.last()?.terminal_seq;
    let settings = Settings {
        max_bytes,
        max_input_tokens: 0,
        accepts: &|_, _| true,
        required_texts: Vec::new(),
        required_skills: Vec::new(),
        previous: previous.cloned().map(without_skills),
    };
    let candidate = fallback_checkpoint(source, through, &settings, settings.previous.as_ref());
    parsed_memory(&finalize(source, &settings, &candidate)?, through)
}

pub fn checkpoint_memory(seq: i64, message: &session_message::Info) -> Option<Memory> {
    if !super::model_history::is_checkpoint(message) {
        return None;
    }
    let session_message::Info::Synthetic(synthetic) = message else {
        return None;
    };
    let JsonValue::Object(marker) = synthetic
        .metadata
        .as_ref()?
        .get(&"compactionCheckpoint".into())?
    else {
        return None;
    };
    if marker.get(&"through".into()) != Some(&JsonValue::Number(seq as f64))
        || !matches!(marker.get(&"manifestDigest".into()), Some(JsonValue::String(digest)) if digest.as_str().is_some_and(|digest| digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())))
    {
        return None;
    }
    let text = synthetic.text.to_utf8().ok()?;
    let start = text.find("<summary>\n")? + "<summary>\n".len();
    let end = text[start..].rfind("\n</summary>")? + start;
    summary_toon::parse(
        &text[start..end],
        &ParseOptions {
            through_sequence: seq,
        },
    )
    .ok()
}

pub fn skill_text(
    name: &str,
    id: &str,
    activated_by: &str,
    message: &str,
    content: &str,
) -> String {
    bounded_text(
        &[
            format!("Active skill: {name} ({id})."),
            format!("Active because: activated by {activated_by} at message {message}."),
            "Current practices and routing boundaries:".into(),
            content.to_string(),
        ]
        .join("\n"),
        SKILL_TEXT_MAX_CHARS,
    )
}

pub fn supersedes_authority(existing: &str, incoming: &str) -> bool {
    existing.starts_with(AUTHORITATIVE_STATE_PREFIX)
        && incoming.starts_with(AUTHORITATIVE_STATE_PREFIX)
}

fn within_budget(len: usize, max_bytes: usize) -> bool {
    max_bytes == 0 || len <= max_bytes
}

fn without_skills(memory: Memory) -> Memory {
    Memory {
        skill: Vec::new(),
        ..memory
    }
}

fn parsed_memory(text: &str, through: i64) -> Option<Memory> {
    summary_toon::parse(
        text,
        &ParseOptions {
            through_sequence: through,
        },
    )
    .ok()
}

fn validate_checkpoint(
    source: &[Source],
    settings: &Settings<'_>,
    memory: Option<&Memory>,
    through: i64,
) -> Option<String> {
    let mut requests = Vec::new();
    for text in settings
        .previous
        .iter()
        .flat_map(|memory| memory.facts.iter())
        .filter(|fact| fact.text.starts_with(USER_REQUEST_PREFIX))
        .map(|fact| fact.text.clone())
        .chain(
            source
                .iter()
                .filter(|entry| entry.user_request && !entry.extract.is_empty())
                .map(|entry| {
                    format!(
                        "{USER_REQUEST_PREFIX}{}",
                        json_string(&bounded_text(&entry.extract, USER_REQUEST_MAX_CHARS))
                    )
                }),
        )
    {
        if let Some(index) = requests.iter().position(|request| request == &text) {
            if index == 0 {
                continue;
            }
            requests.remove(index);
        } else if requests.len() == USER_REQUESTS {
            requests.remove(1);
        }
        requests.push(text);
    }
    let mut requests = requests
        .into_iter()
        .map(|text| Fact {
            text,
            confidence: Confidence::Confirmed,
        })
        .collect::<Vec<_>>();
    let refreshed = memory.map(|memory| {
        summary_toon::retain_required_texts(
            Memory {
                facts: memory
                    .facts
                    .iter()
                    .filter(|fact| !fact.text.starts_with(USER_REQUEST_PREFIX))
                    .cloned()
                    .collect(),
                ..without_skills(memory.clone())
            },
            &settings.required_texts,
            Some(&supersedes_authority),
        )
    });
    let continuity = retain_local_continuity(source, through, settings, refreshed.as_ref());
    let mut required = summary_toon::retain_required_texts(
        continuity,
        &settings.required_texts,
        Some(&supersedes_authority),
    );
    required.facts.splice(..0, requests.iter().cloned());
    let newest = {
        let mut left = settings.max_bytes;
        source
            .iter()
            .rev()
            .take_while(|entry| {
                settings.max_bytes == 0
                    || match left.checked_sub(entry.capsule.len()) {
                        Some(rest) => {
                            left = rest;
                            true
                        }
                        None => false,
                    }
            })
            .count()
    };
    let coverage = source[source.len() - newest..]
        .iter()
        .map(|entry| Fact {
            text: entry.capsule.clone(),
            confidence: Confidence::Confirmed,
        })
        .collect::<Vec<_>>();
    let mut skills = Vec::<String>::new();
    for skill in &settings.required_skills {
        if !skills.contains(skill) {
            skills.push(skill.clone());
        }
    }
    let covered = source
        .iter()
        .map(|entry| entry.capsule.as_str())
        .collect::<HashSet<_>>();
    let non_duplicate = required
        .facts
        .iter()
        .filter(|fact| !covered.contains(fact.text.as_str()))
        .cloned()
        .collect::<Vec<_>>();
    let fit = |candidate: &Memory| -> Option<String> {
        let encoded = summary_toon::encode(candidate);
        if !within_budget(encoded.len(), settings.max_bytes) {
            return None;
        }
        let parsed = summary_toon::parse(
            &encoded,
            &ParseOptions {
                through_sequence: through,
            },
        )
        .ok()?;
        let canonical = summary_toon::encode(&parsed);
        (within_budget(canonical.len(), settings.max_bytes)
            && (settings.accepts)(&canonical, through))
        .then_some(canonical)
    };
    let base = Memory {
        facts: Vec::new(),
        skill: skills.clone(),
        ..required
    };
    let fact_bytes = |facts: &[Fact]| facts.iter().map(|fact| fact.text.len()).sum::<usize>();
    let everything_fits = settings.max_bytes == 0
        || newest == source.len()
            && fact_bytes(&non_duplicate) + fact_bytes(&coverage) <= settings.max_bytes;
    if everything_fits {
        let mut all_facts = non_duplicate.clone();
        all_facts.extend(coverage.iter().cloned());
        if let Some(canonical) = fit(&Memory {
            facts: all_facts,
            ..base.clone()
        }) {
            return Some(canonical);
        }
    }
    if let Some(canonical) =
        best_fit_with_tail(&base, &non_duplicate, &coverage, settings.max_bytes, &fit)
    {
        return Some(canonical);
    }
    let (pinned, droppable): (Vec<Fact>, Vec<Fact>) = non_duplicate
        .into_iter()
        .partition(|fact| is_required_fact(&fact.text, &settings.required_texts));
    if let Some(canonical) =
        best_fit_with_tail(&base, &pinned, &droppable, settings.max_bytes, &fit)
    {
        return Some(canonical);
    }
    let trimmed = summary_toon::retain_required_texts(
        Memory {
            current_state: String::new(),
            facts: pinned,
            ..base
        },
        &settings.required_texts,
        Some(&supersedes_authority),
    );
    if let Some(canonical) = fit(&trimmed) {
        return Some(canonical);
    }
    let mut baseline = Memory {
        skill: skills,
        ..summary_toon::retain_required_texts(
            empty_checkpoint(through),
            &settings.required_texts,
            Some(&supersedes_authority),
        )
    };
    loop {
        let mut minimal = baseline.clone();
        minimal.facts.splice(..0, requests.iter().cloned());
        if let Some(canonical) = fit(&minimal) {
            return Some(canonical);
        }
        if !baseline.skill.is_empty() {
            baseline.skill.remove(0);
            continue;
        }
        match requests.len() {
            0 => return None,
            1 => requests.clear(),
            _ => {
                requests.remove(1);
            }
        }
    }
}

fn is_required_fact(text: &str, required_texts: &[String]) -> bool {
    text.starts_with(AUTHORITATIVE_STATE_PREFIX)
        || text.starts_with(USER_REQUEST_PREFIX)
        || required_texts
            .iter()
            .any(|required| !required.trim().is_empty() && text.contains(required.as_str()))
}

fn best_fit_with_tail(
    base: &Memory,
    prefix: &[Fact],
    tail: &[Fact],
    max_bytes: usize,
    fit: &impl Fn(&Memory) -> Option<String>,
) -> Option<String> {
    let build = |keep: usize| {
        let mut facts = prefix.to_vec();
        facts.extend_from_slice(&tail[tail.len() - keep..]);
        Memory {
            facts,
            ..base.clone()
        }
    };
    let mut best = fit(&build(0))?;
    let mut lower = 0usize;
    let mut upper = tail.len();
    if max_bytes > 0 {
        let mut remaining =
            max_bytes.saturating_sub(prefix.iter().map(|fact| fact.text.len()).sum::<usize>());
        upper = tail
            .iter()
            .rev()
            .take_while(|fact| match remaining.checked_sub(fact.text.len()) {
                Some(left) => {
                    remaining = left;
                    true
                }
                None => false,
            })
            .count();
    }
    while lower < upper {
        let middle = (lower + upper).div_ceil(2);
        if let Some(canonical) = fit(&build(middle)) {
            best = canonical;
            lower = middle;
        } else {
            upper = middle - 1;
        }
    }
    Some(best)
}

struct Prefix {
    count: usize,
    text: String,
    through: i64,
}

fn fit_prefix(
    source: &[Source],
    cursor: usize,
    previous: Option<&str>,
    max_input_tokens: i64,
    short: &BTreeSet<usize>,
) -> Prefix {
    let remaining = &source[cursor..];
    let join = |count: usize| {
        remaining[..count]
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                if short.contains(&(cursor + index)) {
                    entry.capsule.as_str()
                } else {
                    entry.prompt.as_str()
                }
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    let through = |count: usize| {
        count
            .checked_sub(1)
            .map_or(0, |index| remaining[index].terminal_seq)
    };
    let mut lower = 0usize;
    let mut upper = remaining.len();
    while lower < upper {
        let middle = (lower + upper).div_ceil(2);
        if summary_input_tokens(previous, &join(middle), through(middle)) <= max_input_tokens {
            lower = middle;
        } else {
            upper = middle - 1;
        }
    }
    Prefix {
        count: lower,
        text: join(lower),
        through: through(lower),
    }
}

fn summary_prompt(previous: Option<&str>, material: &str, through: i64) -> String {
    [
        match previous {
            Some(previous) => format!(
                "Update the conversation memory below with the new material.\n<previous-conversation-memory>\n{previous}\n</previous-conversation-memory>"
            ),
            None => "Create a conversation memory from the conversation history.".into(),
        },
        format!("The new material covers message sequences up to and including {through}."),
        "The following is the conversation material:".into(),
        material.to_string(),
    ]
    .join("\n\n")
}

fn summary_input_tokens(previous: Option<&str>, material: &str, through: i64) -> i64 {
    let prompt = summary_prompt(previous, material, through);
    let system = [llm::TextPart::from(SUMMARY_TEMPLATE)];
    let messages = [llm::Message::user(prompt.as_str())];
    estimated_input_tokens(Usage {
        system: &system,
        tools: &[],
        messages: &messages,
    })
}

fn fallback_checkpoint(
    source: &[Source],
    through: i64,
    settings: &Settings<'_>,
    previous: Option<&Memory>,
) -> String {
    let memory = retain_local_continuity(source, through, settings, previous);
    let minimal = summary_toon::encode(&memory);
    if !within_budget(minimal.len(), settings.max_bytes) || !(settings.accepts)(&minimal, through) {
        return minimal;
    }
    let newest = source
        .iter()
        .rev()
        .map(|entry| &entry.extract)
        .find(|value| !value.trim().is_empty())
        .cloned()
        .unwrap_or_default();
    let characters = newest.chars().collect::<Vec<_>>();
    let current_state = |tail: &str| {
        [memory.current_state.as_str(), tail]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let tail = |count: usize| {
        characters[characters.len() - count..]
            .iter()
            .collect::<String>()
    };
    let current_len = memory.current_state.chars().count();
    let separator_len = usize::from(!memory.current_state.is_empty());
    let max_tail = SUMMARY_SCALAR_MAX_CHARS.saturating_sub(current_len + separator_len);
    let mut lower = 0usize;
    let mut upper = characters.len().min(max_tail);
    while lower < upper {
        let middle = (lower + upper).div_ceil(2);
        let encoded = summary_toon::encode(&Memory {
            current_state: current_state(&tail(middle)),
            ..memory.clone()
        });
        if within_budget(encoded.len(), settings.max_bytes) && (settings.accepts)(&encoded, through)
        {
            lower = middle;
        } else {
            upper = middle - 1;
        }
    }
    summary_toon::encode(&Memory {
        current_state: current_state(&tail(lower)),
        ..memory
    })
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

fn last_matching(lines: &[String], keep: impl Fn(&str) -> bool) -> Option<&String> {
    lines.iter().rev().find(|line| keep(line))
}

fn last_n(lines: &[String], count: usize, keep: impl Fn(&str) -> bool) -> Vec<String> {
    let matched = lines
        .iter()
        .filter(|line| keep(line))
        .cloned()
        .collect::<Vec<_>>();
    matched[matched.len().saturating_sub(count)..].to_vec()
}

fn append(values: &mut Vec<String>, value: &str) {
    if !values.iter().any(|existing| existing == value) {
        values.push(value.to_string());
    }
}

enum Include {
    Objective(String),
    CurrentState(String),
    Requirement(String),
    Criterion(String),
    Pending(String),
    Decision(Decision),
    Blocked(String),
    Skill(String),
    InProgress(String),
    Constraint(String),
    Completed(String),
    Unresolved(String),
    Identifier(String),
    Continuation(String),
}

impl Include {
    fn apply(&self, memory: &Memory) -> Memory {
        let mut next = memory.clone();
        match self {
            Self::Objective(text) => {
                next.objective = merge_meaningful_scalar(&memory.objective, text)
            }
            Self::CurrentState(text) => {
                next.current_state = merge_scalar(&memory.current_state, text)
            }
            Self::Requirement(text) => append(&mut next.requirements, text),
            Self::Criterion(text) => append(&mut next.acceptance_criteria, text),
            Self::Pending(text) => append(&mut next.pending, text),
            Self::Decision(decision) => {
                if !memory.decision.contains(decision) {
                    next.decision.push(decision.clone());
                }
            }
            Self::Blocked(text) => append(&mut next.blocked, text),
            Self::Skill(text) => append(&mut next.skill, text),
            Self::InProgress(text) => append(&mut next.in_progress, text),
            Self::Constraint(text) => append(&mut next.constraints, text),
            Self::Completed(text) => append(&mut next.completed, text),
            Self::Unresolved(text) => append(&mut next.unresolved, text),
            Self::Identifier(text) => append(&mut next.important_identifiers, text),
            Self::Continuation(text) => next.continuation = text.clone(),
        }
        next
    }
}

fn retain_local_continuity(
    source: &[Source],
    through: i64,
    settings: &Settings<'_>,
    previous: Option<&Memory>,
) -> Memory {
    let mut lines = Vec::<String>::new();
    let mut seen_lines = HashSet::<String>::new();
    for line in source
        .iter()
        .flat_map(|entry| LINE_SPLIT.split(&entry.extract))
        .map(|line| line.trim().to_string())
    {
        if !line.is_empty() && units(&line) <= 512 && seen_lines.insert(line.clone()) {
            lines.push(line);
        }
    }
    let objective = if previous.is_none_or(|memory| !useful_scalar(&memory.objective)) {
        source
            .iter()
            .find(|entry| entry.user_request && !entry.extract.is_empty())
            .map(|entry| bounded_text(&entry.extract, USER_REQUEST_MAX_CHARS))
    } else {
        None
    };
    let current_state = last_matching(&lines, |line| line != "…").cloned();
    let requirements = last_n(&lines, 8, |line| {
        REQUIREMENTS_LABEL.is_match(line) || REQUIREMENT_WORDS.is_match(line)
    });
    let criteria = last_n(&lines, 8, |line| {
        CRITERIA_LABEL.is_match(line) || CRITERIA_WORDS.is_match(line)
    });
    let progress = last_n(&lines, 8, |line| {
        PROGRESS_LABEL.is_match(line) || PROGRESS_WORDS.is_match(line)
    });
    let pending = last_n(&lines, 8, |line| {
        PENDING_LABEL.is_match(line) || PENDING_WORDS.is_match(line)
    });
    let blockers = last_n(&lines, 8, |line| {
        BLOCKER_LABEL.is_match(line) || BLOCKER_WORDS.is_match(line)
    });
    let skills = last_n(&lines, 4, |line| SKILL_LABEL.is_match(line));
    let decisions = {
        let decisions = lines
            .iter()
            .filter_map(|line| {
                let labelled = DECISION_LABEL
                    .captures(line)
                    .and_then(|captures| captures.get(1).cloned().flatten())
                    .map(|status| status.to_lowercase());
                let inferred = DECISION_WORDS
                    .is_match(line)
                    .then(|| "accepted".to_string());
                let status = DecisionStatus::parse(&labelled.or(inferred)?)?;
                Some(Decision {
                    text: line.clone(),
                    status,
                })
            })
            .collect::<Vec<_>>();
        decisions[decisions.len().saturating_sub(8)..].to_vec()
    };
    let constraints = last_n(&lines, 8, |line| CONSTRAINT_WORDS.is_match(line));
    let completed = last_n(&lines, 8, |line| COMPLETED_WORDS.is_match(line));
    let unresolved = last_n(&lines, 8, |line| UNRESOLVED_WORDS.is_match(line));
    let identifiers = {
        let mut found = Vec::<String>::new();
        let mut seen = HashSet::<String>::new();
        for text in source.iter().map(|entry| &entry.extract) {
            let values = TICKET.find_all(text).into_iter().chain(
                PATH.find_all(text)
                    .into_iter()
                    .map(|value| value.trim().to_string()),
            );
            for value in values {
                if seen.insert(value.clone()) {
                    found.push(value);
                }
            }
        }
        found[found.len().saturating_sub(16)..].to_vec()
    };
    let continuation = last_matching(&pending, |text| NEXT_WORD.is_match(text))
        .or_else(|| pending.last())
        .cloned();
    let mut candidates = Vec::<Include>::new();
    candidates.extend(objective.map(Include::Objective));
    candidates.extend(current_state.map(Include::CurrentState));
    candidates.extend(requirements.into_iter().map(Include::Requirement));
    candidates.extend(criteria.into_iter().map(Include::Criterion));
    candidates.extend(pending.iter().cloned().map(Include::Pending));
    candidates.extend(decisions.into_iter().map(Include::Decision));
    candidates.extend(blockers.into_iter().map(Include::Blocked));
    candidates.extend(skills.into_iter().map(Include::Skill));
    candidates.extend(progress.into_iter().map(Include::InProgress));
    candidates.extend(constraints.into_iter().map(Include::Constraint));
    candidates.extend(completed.into_iter().map(Include::Completed));
    candidates.extend(unresolved.into_iter().map(Include::Unresolved));
    candidates.extend(identifiers.into_iter().map(Include::Identifier));
    candidates.extend(continuation.map(Include::Continuation));
    let initial = previous
        .map(|memory| Memory {
            through_sequence: through,
            ..memory.clone()
        })
        .filter(|memory| within_budget(summary_toon::encode(memory).len(), settings.max_bytes))
        .unwrap_or_else(|| empty_checkpoint(through));
    candidates.iter().fold(initial, |memory, include| {
        let candidate = include.apply(&memory);
        let encoded = summary_toon::encode(&candidate);
        if within_budget(encoded.len(), settings.max_bytes) && (settings.accepts)(&encoded, through)
        {
            candidate
        } else {
            memory
        }
    })
}

fn empty_checkpoint(through: i64) -> Memory {
    Memory {
        through_sequence: through,
        objective: "Continue the current session from the retained state.".into(),
        in_progress: Vec::new(),
        pending: Vec::new(),
        blocked: Vec::new(),
        decision: Vec::new(),
        skill: Vec::new(),
        requirements: Vec::new(),
        acceptance_criteria: Vec::new(),
        current_state: String::new(),
        facts: Vec::new(),
        preferences: Vec::new(),
        constraints: Vec::new(),
        completed: Vec::new(),
        unresolved: Vec::new(),
        important_identifiers: Vec::new(),
        continuation:
            "Use the checkpoint and later messages; ask the user if omitted detail is required."
                .into(),
    }
}

fn merge_memory(previous: Option<&Memory>, current: Memory, through: i64) -> Memory {
    let Some(previous) = previous else {
        return Memory {
            through_sequence: through,
            skill: Vec::new(),
            ..current
        };
    };
    let strings = |left: &[String], right: &[String]| {
        let mut merged = Vec::<String>::new();
        for value in left.iter().chain(right) {
            if !merged.contains(value) {
                merged.push(value.clone());
            }
        }
        merged
    };
    let mut facts = Vec::<Fact>::new();
    for fact in previous.facts.iter().chain(&current.facts) {
        if !facts.iter().any(|existing| existing.text == fact.text) {
            facts.push(fact.clone());
        }
    }
    let all_decisions = previous
        .decision
        .iter()
        .chain(&current.decision)
        .collect::<Vec<_>>();
    let decisions = all_decisions
        .iter()
        .enumerate()
        .filter(|(index, decision)| {
            all_decisions
                .iter()
                .rposition(|candidate| candidate.text == decision.text)
                == Some(*index)
        })
        .map(|(_, decision)| (*decision).clone())
        .collect();
    Memory {
        through_sequence: through,
        objective: merge_meaningful_scalar(&previous.objective, &current.objective),
        requirements: strings(&previous.requirements, &current.requirements),
        acceptance_criteria: strings(&previous.acceptance_criteria, &current.acceptance_criteria),
        in_progress: strings(&previous.in_progress, &current.in_progress),
        current_state: merge_scalar(&previous.current_state, &current.current_state),
        facts,
        decision: decisions,
        preferences: strings(&previous.preferences, &current.preferences),
        constraints: strings(&previous.constraints, &current.constraints),
        completed: strings(&previous.completed, &current.completed),
        pending: strings(&previous.pending, &current.pending),
        blocked: strings(&previous.blocked, &current.blocked),
        skill: Vec::new(),
        unresolved: strings(&previous.unresolved, &current.unresolved),
        important_identifiers: strings(
            &previous.important_identifiers,
            &current.important_identifiers,
        ),
        continuation: if useful_scalar(&current.continuation) {
            current.continuation
        } else {
            previous.continuation.clone()
        },
    }
}

fn merge_scalar(previous: &str, current: &str) -> String {
    if previous.trim().is_empty() {
        return current.to_string();
    }
    if current.trim().is_empty() || previous == current {
        return previous.to_string();
    }
    format!("{previous}\n{current}")
}

fn merge_meaningful_scalar(previous: &str, current: &str) -> String {
    if !useful_scalar(previous) {
        return current.to_string();
    }
    if !useful_scalar(current) {
        return previous.to_string();
    }
    bounded_text(&merge_scalar(previous, current), SUMMARY_SCALAR_MAX_CHARS)
}

fn useful_scalar(value: &str) -> bool {
    let normalized = value.trim().to_lowercase();
    !normalized.is_empty()
        && normalized != "…"
        && !CONTINUE_SESSION.is_match(&normalized)
        && !USE_CHECKPOINT.is_match(&normalized)
}

fn source_text(message: Option<&session_message::Info>, payload: &JsonValue) -> String {
    let Some(message) = message else {
        return bounded_text(
            &semantic_values(payload, None, 0).join("\n"),
            SOURCE_TEXT_MAX_CHARS,
        );
    };
    match message {
        session_message::Info::Skill(skill) => format!(
            "Skill activation: {} ({}).",
            lossless(&skill.name),
            lossless(&skill.skill)
        ),
        session_message::Info::User(user) => {
            bounded_text(&lossless(&user.text), SOURCE_TEXT_MAX_CHARS)
        }
        session_message::Info::Synthetic(synthetic) => {
            bounded_text(&lossless(&synthetic.text), SOURCE_TEXT_MAX_CHARS)
        }
        session_message::Info::System(system) => {
            bounded_text(&lossless(&system.text), SOURCE_TEXT_MAX_CHARS)
        }
        session_message::Info::Assistant(assistant) => bounded_text(
            &assistant
                .content
                .iter()
                .flat_map(assistant_values)
                .collect::<Vec<_>>()
                .join("\n"),
            SOURCE_TEXT_MAX_CHARS,
        ),
        session_message::Info::Shell(shell) => {
            let mut lines = vec![
                format!("Command: {}", lossless(&shell.command)),
                format!("Status: {}", shell.status.as_str()),
            ];
            if let Some(exit) = shell.exit {
                lines.push(format!("Exit: {}", number(exit)));
            }
            bounded_text(&lines.join("\n"), SOURCE_TEXT_MAX_CHARS)
        }
        _ => bounded_text(
            &semantic_values(payload, None, 0).join("\n"),
            SOURCE_TEXT_MAX_CHARS,
        ),
    }
}

fn assistant_values(part: &session_message::AssistantContent) -> Vec<String> {
    let tool = match part {
        session_message::AssistantContent::Text(text) => return vec![lossless(&text.text)],
        session_message::AssistantContent::Reasoning(reasoning) => {
            return vec![lossless(&reasoning.text)];
        }
        session_message::AssistantContent::Tool(tool) => tool,
    };
    if super::runner::project_context::receipt(tool).is_some() {
        return vec!["Tool project: continuity read completed.".into()];
    }
    let (status, input, rest) = match &tool.state {
        session_message::ToolState::Streaming(state) => (
            "streaming",
            semantic_values(&JsonValue::String(state.input.clone()), None, 0),
            Vec::new(),
        ),
        session_message::ToolState::Running(state) => (
            "running",
            semantic_values(&JsonValue::Object(state.input.clone()), None, 0),
            tool_content(&state.content, &state.structured, None, None),
        ),
        session_message::ToolState::Completed(state) => (
            "completed",
            semantic_values(&JsonValue::Object(state.input.clone()), None, 0),
            tool_content(
                &state.content,
                &state.structured,
                state.result.as_ref(),
                None,
            ),
        ),
        session_message::ToolState::Error(state) => (
            "error",
            semantic_values(&JsonValue::Object(state.input.clone()), None, 0),
            tool_content(
                &state.content,
                &state.structured,
                state.result.as_ref(),
                Some(&state.error),
            ),
        ),
    };
    let mut values = vec![format!("Tool {}: {status}.", lossless(&tool.name))];
    values.extend(input);
    values.extend(rest);
    values
}

fn tool_content(
    content: &[ycoding_schema::llm::ToolContent],
    structured: &ycoding_schema::JsonObject,
    result: Option<&JsonValue>,
    error: Option<&ycoding_schema::session_error::Error>,
) -> Vec<String> {
    let mut values = content
        .iter()
        .map(|content| match content {
            ycoding_schema::llm::ToolContent::Text(text) => lossless(&text.text),
            ycoding_schema::llm::ToolContent::File(file) => format!(
                "Artifact {}",
                file.name
                    .as_ref()
                    .map_or_else(|| lossless(&file.uri), lossless)
            ),
        })
        .collect::<Vec<_>>();
    values.extend(semantic_values(
        &JsonValue::Object(structured.clone()),
        None,
        0,
    ));
    if let Some(result) = result {
        values.extend(semantic_values(result, None, 0));
    }
    if let Some(error) = error {
        values.push(lossless(&error.message));
    }
    values
}

fn semantic_values(value: &JsonValue, key: Option<&str>, depth: usize) -> Vec<String> {
    if depth > 3 {
        return Vec::new();
    }
    match value {
        JsonValue::Null => Vec::new(),
        JsonValue::String(text) => {
            let text = lossless(text);
            if looks_binary(&text)
                || matches!(key, Some("state" | "providerState" | "providerResultState"))
            {
                return Vec::new();
            }
            let bounded = bounded_text(&text, 2_048);
            if bounded.trim().is_empty() {
                return Vec::new();
            }
            vec![key.map_or_else(|| bounded.clone(), |key| format!("{key}: {bounded}"))]
        }
        JsonValue::Number(value) => {
            key.map_or_else(Vec::new, |key| vec![format!("{key}: {}", number(*value))])
        }
        JsonValue::Bool(value) => key.map_or_else(Vec::new, |key| vec![format!("{key}: {value}")]),
        JsonValue::Array(items) => items
            .iter()
            .flat_map(|item| semantic_values(item, key, depth + 1))
            .take(24)
            .collect(),
        JsonValue::Object(object) => object
            .iter()
            .filter(|(name, _)| {
                !matches!(
                    name.as_str(),
                    Some(
                        "metadata"
                            | "tokens"
                            | "diagnostics"
                            | "time"
                            | "providerState"
                            | "providerResultState"
                    )
                )
            })
            .flat_map(|(name, item)| semantic_values(item, Some(&lossless(name)), depth + 1))
            .take(32)
            .collect(),
    }
}

fn looks_binary(value: &str) -> bool {
    DATA_PREFIX.is_match(value) || (units(value) > 1_024 && BASE64_BODY.is_match(value))
}

const BINARY_OMITTED: &str = "[binary omitted]";

fn js_space(value: char) -> bool {
    matches!(
        value,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

fn data_url_length(rest: &str) -> Result<usize, usize> {
    let run = rest[5..]
        .find(|value: char| value == ';' || js_space(value))
        .map_or(rest.len(), |offset| offset + 5);
    let marker = rest
        .as_bytes()
        .get(run..run + 8)
        .is_some_and(|bytes| bytes.eq_ignore_ascii_case(b";base64,"));
    if run == 5 || !marker {
        return Err(run);
    }
    let body = rest[run + 8..]
        .find(|value: char| {
            !(value.is_ascii_alphanumeric() || "+/=".contains(value) || js_space(value))
        })
        .unwrap_or(rest.len() - run - 8);
    if body == 0 {
        return Err(run);
    }
    Ok(run + 8 + body)
}

struct Sanitized<'a> {
    rest: &'a str,
    omitted: usize,
    dead_zone: Option<usize>,
}

impl<'a> Sanitized<'a> {
    fn new(value: &'a str) -> Self {
        Self {
            rest: value,
            omitted: BINARY_OMITTED.len(),
            dead_zone: None,
        }
    }
}

impl Iterator for Sanitized<'_> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        if self.omitted < BINARY_OMITTED.len() {
            self.omitted += 1;
            return Some(char::from(BINARY_OMITTED.as_bytes()[self.omitted - 1]));
        }
        loop {
            let value = self.rest.chars().next()?;
            let starts_data = (value == 'd' || value == 'D')
                && self
                    .rest
                    .as_bytes()
                    .get(..5)
                    .is_some_and(|bytes| bytes.eq_ignore_ascii_case(b"data:"))
                && self.dead_zone.is_none_or(|stop| self.rest.len() <= stop);
            if starts_data {
                match data_url_length(self.rest) {
                    Ok(length) => {
                        self.rest = &self.rest[length..];
                        self.omitted = 0;
                        return self.next();
                    }
                    Err(stop) => self.dead_zone = Some(self.rest.len() - stop),
                }
            }
            self.rest = &self.rest[value.len_utf8()..];
            if value != '\0' {
                return Some(value);
            }
        }
    }
}

pub fn bounded_text(value: &str, max_characters: usize) -> String {
    let mut first = None;
    let mut last = 0;
    for (index, character) in Sanitized::new(value).enumerate() {
        if !character.is_whitespace() {
            first.get_or_insert(index);
            last = index;
        }
    }
    let Some(first) = first else {
        return String::new();
    };
    let window = |from: usize, count: usize| {
        Sanitized::new(value)
            .skip(from)
            .take(count)
            .collect::<String>()
    };
    let length = last - first + 1;
    if length <= max_characters {
        return window(first, length);
    }
    if max_characters <= 3 {
        return window(first, max_characters);
    }
    let content = max_characters - 3;
    let head = (content as f64 * 0.75).floor() as usize;
    let tail = content - head;
    format!(
        "{}\n…\n{}",
        window(first, head),
        window(last + 1 - tail, tail)
    )
}

fn source_capsule(terminal_seq: i64, kind: &str, extract: &str) -> String {
    let normalized = WHITESPACE.replace_all(extract, " ");
    let prefix = format!("[source sequence={terminal_seq} kind={kind}]");
    let budget = SOURCE_CAPSULE_MAX_CHARS - prefix.chars().count() - 1;
    let digest = format!("sha256={}", sha256(&normalized));
    let content = if normalized.chars().count() > budget {
        format!(
            "{} {digest}",
            bounded_text(
                &salient_source_text(&normalized),
                budget - digest.chars().count() - 1
            )
        )
    } else if normalized.is_empty() {
        "No textual payload.".to_string()
    } else {
        normalized
    };
    format!("{prefix} {content}")
}

fn salient_source_text(value: &str) -> String {
    let mut sentences = Vec::<String>::new();
    for sentence in SENTENCE_SPLIT.split(value).iter().map(|part| part.trim()) {
        if !sentence.is_empty() && !sentences.iter().any(|existing| existing == sentence) {
            sentences.push(sentence.to_string());
        }
    }
    let kept = sentences
        .into_iter()
        .filter(|sentence| {
            let words = WORD.find_all(&sentence.to_lowercase());
            let mut distinct = words.clone();
            distinct.sort();
            distinct.dedup();
            words.len() < 8 || distinct.len() as f64 / words.len() as f64 >= 0.25
        })
        .collect::<Vec<_>>()
        .join(" ");
    if kept.is_empty() {
        "Repetitive source payload omitted.".into()
    } else {
        kept
    }
}

fn lossless(value: &ycoding_schema::LosslessString) -> String {
    value.to_utf8().unwrap_or_default()
}

fn number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e21 {
        format!("{}", value as i64)
    } else {
        value.to_string()
    }
}

fn json_string(value: &str) -> String {
    ycoding_schema::stringify_json(&JsonValue::String(value.into()))
}
