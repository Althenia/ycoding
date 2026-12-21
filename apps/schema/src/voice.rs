pub const SAMPLE_RATE: u32 = 24_000;
pub const FRAME_SAMPLES: usize = 480;
pub const FRAME_BYTES: usize = 2 * FRAME_SAMPLES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceProvider {
    GeminiLive,
    OpenAIRealtime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoicePersona {
    Direct,
    Guide,
    Coach,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VoiceOptions {
    pub voice: Option<String>,
    pub persona: Option<VoicePersona>,
    pub locale: Option<String>,
    pub speed_percent: Option<u16>,
    pub preview: bool,
    pub profile: Option<String>,
    pub route_token: Option<String>,
    pub live_generation: Option<String>,
    pub live_intent: Option<u64>,
    pub check: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceStart {
    pub session_id: String,
    pub provider: VoiceProvider,
    pub client_epoch: String,
    pub options: VoiceOptions,
}

pub struct VoiceChoice {
    pub id: &'static str,
    pub description: &'static str,
}

pub struct VoiceRoute {
    pub model: &'static str,
    pub default_voice: &'static str,
    pub voices: &'static [VoiceChoice],
    pub locales: &'static [&'static str],
    pub speed: bool,
}

const fn choice(id: &'static str, description: &'static str) -> VoiceChoice {
    VoiceChoice { id, description }
}

const LOCALES: &[&str] = &["en-US", "th-TH"];

const GEMINI_LIVE: VoiceRoute = VoiceRoute {
    model: "gemini-4-live",
    default_voice: "Kore",
    voices: &[
        choice("Zephyr", "Bright"),
        choice("Puck", "Upbeat"),
        choice("Charon", "Informative"),
        choice("Kore", "Firm"),
        choice("Fenrir", "Excitable"),
        choice("Leda", "Youthful"),
        choice("Orus", "Firm"),
        choice("Aoede", "Breezy"),
        choice("Callirrhoe", "Easy-going"),
        choice("Autonoe", "Bright"),
        choice("Enceladus", "Breathy"),
        choice("Iapetus", "Clear"),
        choice("Umbriel", "Easy-going"),
        choice("Algieba", "Smooth"),
        choice("Despina", "Smooth"),
        choice("Erinome", "Clear"),
        choice("Algenib", "Gravelly"),
        choice("Rasalgethi", "Informative"),
        choice("Laomedeia", "Upbeat"),
        choice("Achernar", "Soft"),
        choice("Alnilam", "Firm"),
        choice("Schedar", "Even"),
        choice("Gacrux", "Mature"),
        choice("Pulcherrima", "Forward"),
        choice("Achird", "Friendly"),
        choice("Zubenelgenubi", "Casual"),
        choice("Vindemiatrix", "Gentle"),
        choice("Sadachbia", "Lively"),
        choice("Sadaltager", "Knowledgeable"),
        choice("Sulafat", "Warm"),
    ],
    locales: LOCALES,
    speed: false,
};

const OPENAI_REALTIME: VoiceRoute = VoiceRoute {
    model: "gpt-live-1.1",
    default_voice: "vesper",
    voices: &[
        choice("vesper", "Warm, composed, and conversational"),
        choice("meridian", "Balanced and articulate"),
        choice("gleam", "Bright and crisp"),
        choice("stone", "Grounded and steady"),
        choice("ripple", "Light and fluid"),
        choice("halo", "Clear and calm"),
        choice("marin", "Natural and clear"),
        choice("cedar", "Natural and warm"),
        choice("alloy", "Neutral and balanced"),
        choice("ash", "Clear and precise"),
        choice("ballad", "Melodic and smooth"),
        choice("coral", "Warm and friendly"),
        choice("echo", "Resonant and deep"),
        choice("sage", "Calm and thoughtful"),
        choice("shimmer", "Bright and energetic"),
        choice("verse", "Versatile and expressive"),
    ],
    locales: LOCALES,
    speed: true,
};

pub fn route(provider: VoiceProvider) -> &'static VoiceRoute {
    match provider {
        VoiceProvider::GeminiLive => &GEMINI_LIVE,
        VoiceProvider::OpenAIRealtime => &OPENAI_REALTIME,
    }
}

impl VoiceOptions {
    pub fn live(&self) -> bool {
        self.live_generation.is_some() && self.live_intent.is_some()
    }

    pub fn check(&self, provider: VoiceProvider) -> Result<(), VoiceError> {
        let live_consistent = self.live_generation.is_some() == self.live_intent.is_some()
            && self.live_intent.is_none_or(|intent| intent >= 1)
            && !(self.live() && self.preview)
            && !(self.check && (self.live() || self.preview));
        let valid_token = self.route_token.as_deref().is_none_or(|token| {
            self.profile.is_none()
                && token.len() == 64
                && token
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        });
        if !valid_token || !live_consistent || self.profile.as_deref().is_some_and(str::is_empty) {
            return Err(VoiceError::Invalid);
        }
        let route = route(provider);
        let voice = self
            .voice
            .as_deref()
            .is_none_or(|voice| route.voices.iter().any(|choice| choice.id == voice));
        let locale = self
            .locale
            .as_deref()
            .is_none_or(|locale| route.locales.contains(&locale));
        let speed = self.speed_percent.is_none_or(|speed| {
            speed == 100 || (route.speed && (75..=130).contains(&speed) && speed % 5 == 0)
        });
        (voice && locale && speed)
            .then_some(())
            .ok_or(VoiceError::Unsupported)
    }
}

pub fn preview_sample(persona: Option<VoicePersona>, locale: Option<&str>) -> &'static str {
    match (
        locale == Some("th-TH"),
        persona.unwrap_or(VoicePersona::Direct),
    ) {
        (false, VoicePersona::Direct) => "Open Build Settings and set Parallel jobs to eight.",
        (false, VoicePersona::Guide) => {
            "The Parallel jobs stepper in Build Settings sets how many tasks run at once. Raising it lets builds finish sooner."
        }
        (false, VoicePersona::Coach) => {
            "Try raising Parallel jobs by one, run a build, and compare how long it takes."
        }
        (true, VoicePersona::Direct) => "เปิดการตั้งค่าบิลด์ แล้วตั้งจำนวนงานคู่ขนานเป็นแปด",
        (true, VoicePersona::Guide) => {
            "ตัวปรับจำนวนงานคู่ขนานในการตั้งค่าบิลด์ใช้กำหนดว่าจะทำงานพร้อมกันได้กี่งาน ยิ่งตั้งมาก บิลด์ก็ยิ่งเสร็จเร็วขึ้น"
        }
        (true, VoicePersona::Coach) => "ลองเพิ่มจำนวนงานคู่ขนานขึ้นหนึ่ง แล้วบิลด์ใหม่ จากนั้นเทียบเวลาที่ใช้",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceStatus {
    Listening,
    Speaking,
    Thinking,
    Interrupted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceError {
    Unavailable,
    Denied,
    Invalid,
    Overloaded,
    Provider,
    Unsupported,
    ProfileRequired,
    Disabled,
}

#[derive(PartialEq, Eq)]
pub enum VoiceCommand {
    Audio(Vec<u8>),
    Mute(bool),
    Interrupt {
        output_id: String,
        played_samples: u64,
    },
    Stop,
}

#[derive(PartialEq, Eq)]
pub enum VoiceEvent {
    Audio { output_id: String, pcm: Vec<u8> },
    Status(VoiceStatus),
    Error(VoiceError),
    End,
}

#[derive(Default)]
pub struct Playback {
    outputs: std::collections::HashSet<String>,
    active: Option<String>,
    samples: u64,
    signalled: bool,
}

impl Playback {
    pub fn accept(&mut self, event: &VoiceEvent) -> Result<bool, VoiceError> {
        match event {
            VoiceEvent::Audio { output_id, pcm } => {
                if self.active.as_ref() != Some(output_id) {
                    if self.outputs.contains(output_id) {
                        return Ok(false);
                    }
                    if self.outputs.len() == 4096 {
                        return Err(VoiceError::Overloaded);
                    }
                    self.outputs.insert(output_id.clone());
                    self.active = Some(output_id.clone());
                    self.samples = 0;
                    self.signalled = false;
                }
                if self.signalled {
                    return Ok(false);
                }
                self.samples = self.samples.saturating_add((pcm.len() / 2) as u64);
            }
            VoiceEvent::Status(VoiceStatus::Interrupted) => {
                if self.active.is_none() || self.signalled {
                    return Ok(false);
                }
                self.signalled = true;
            }
            _ => {}
        }
        Ok(true)
    }

    pub fn signalled(&self) -> bool {
        self.signalled
    }

    pub fn interrupt(&mut self, output_id: &str, played_samples: u64) -> bool {
        if self.active.as_deref() != Some(output_id) || played_samples > self.samples {
            return false;
        }
        self.active = None;
        self.signalled = false;
        true
    }
}
