use crate::{
    decode_strict,
    v5::{self, VoicePacket, voice_packet::Body},
};
use prost::Message;

pub const PACKET_BYTES: usize = 1536;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    In,
    Out,
}

impl std::fmt::Debug for v5::VoiceAudio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VoiceAudio(<redacted>)")
    }
}

pub fn valid_epoch(epoch: &str) -> bool {
    (1..=64).contains(&epoch.len())
        && epoch
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len()) && !id.chars().any(char::is_control)
}

fn valid_selection(start: &v5::VoiceStart) -> bool {
    let voice = start.voice.as_deref().is_none_or(|voice| {
        (1..=64).contains(&voice.len())
            && voice
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    });
    let locale = start.locale.as_deref().is_none_or(|locale| {
        (2..=35).contains(&locale.len())
            && locale.split('-').all(|part| {
                (1..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric())
            })
    });
    let speed = start
        .speed_percent
        .is_none_or(|speed| (75..=130).contains(&speed) && speed % 5 == 0);
    let persona = start
        .persona
        .is_none_or(|persona| v5::VoicePersona::try_from(persona).is_ok());
    let profile = start.profile.as_deref().is_none_or(valid_id);
    let route = start.route_token.as_deref().is_none_or(|token| {
        start.profile.is_none()
            && token.len() == 64
            && token
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    });
    let live = match (start.live_generation.as_deref(), start.live_intent) {
        (None, None) => true,
        (Some(generation), Some(intent)) => {
            intent >= 1 && start.preview != Some(true) && valid_generation(generation)
        }
        _ => false,
    };
    let check = start.check != Some(true)
        || (start.preview != Some(true) && start.live_generation.is_none());
    voice && locale && speed && persona && profile && route && live && check
}

fn valid_generation(generation: &str) -> bool {
    generation.len() == 36
        && generation
            .bytes()
            .enumerate()
            .all(|(index, b)| match index {
                8 | 13 | 18 | 23 => b == b'-',
                _ => b.is_ascii_hexdigit(),
            })
}

fn valid(packet: &VoicePacket, direction: Direction) -> bool {
    if !valid_epoch(&packet.client_epoch) || packet.sequence == 0 {
        return false;
    }
    let bound = valid_id(&packet.conversation_id);
    let initial = packet.conversation_id.is_empty() && packet.sequence == 1;
    match (&packet.body, direction) {
        (Some(Body::Start(start)), Direction::In) => {
            initial
                && valid_id(&start.session_id)
                && v5::VoiceProvider::try_from(start.provider).is_ok()
                && valid_selection(start)
        }
        (Some(Body::Ready(_)), Direction::Out) => bound && packet.sequence == 1,
        (Some(Body::Error(code)), Direction::Out) => {
            (initial || bound) && v5::VoiceError::try_from(*code).is_ok()
        }
        (Some(Body::Audio(audio)), _) => {
            bound
                && (2..=960).contains(&audio.pcm.len())
                && audio.pcm.len().is_multiple_of(2)
                && match direction {
                    Direction::In => audio.output_id.is_none(),
                    Direction::Out => audio.output_id.as_deref().is_some_and(valid_id),
                }
        }
        (Some(Body::Status(status)), Direction::Out) => {
            bound && v5::VoiceStatus::try_from(*status).is_ok()
        }
        (Some(Body::Interrupt(value)), Direction::In) => bound && valid_id(&value.output_id),
        (Some(Body::Muted(_) | Body::Stop(_)), Direction::In)
        | (Some(Body::End(_)), Direction::Out) => bound,
        _ => false,
    }
}

pub fn decode(bytes: &[u8], direction: Direction) -> Option<VoicePacket> {
    if bytes.len() > PACKET_BYTES {
        return None;
    }
    let packet = decode_strict::<VoicePacket>(bytes).ok()?;
    valid(&packet, direction).then_some(packet)
}

pub fn encode(packet: &VoicePacket, direction: Direction) -> Option<Vec<u8>> {
    (valid(packet, direction) && packet.encoded_len() <= PACKET_BYTES)
        .then(|| packet.encode_to_vec())
}
