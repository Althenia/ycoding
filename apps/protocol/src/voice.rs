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
