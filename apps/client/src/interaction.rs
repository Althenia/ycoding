use crate::{Client, Domain, Error, driver};
use prost::Name;
use ycoding_moq::{PublishDoneCode, PublishDoneStatus, TrackEvent, TrackReceiver};
use ycoding_protocol::{domain_json, v5};

#[derive(Debug, PartialEq)]
pub enum InteractionUpdate {
    Status(Domain),
    Frame(Domain),
    FramesDropped,
}

pub struct InteractionTrack {
    receiver: TrackReceiver,
    finished: bool,
}

impl Client {
    pub async fn subscribe_interaction(
        &self,
        session_id: &str,
        generation: &str,
    ) -> Result<InteractionTrack, Error> {
        if [session_id, generation]
            .iter()
            .any(|part| part.is_empty() || part.contains('/'))
        {
            return Err(Error::Domain("invalid Interaction track"));
        }
        if !self.supports_tracks() {
            return Err(Error::Transport(crate::TRACK_NOT_SUPPORTED));
        }
        let mut receiver = self
            .owner
            .open_track(format!("session/{session_id}/interaction/{generation}"))
            .await?;
        let Some(accepted) = receiver.take_accepted() else {
            return Err(Error::Transport("MoQ track subscribe failed"));
        };
        let accepted = accepted.await.is_ok();
        let mut track = InteractionTrack {
            receiver,
            finished: false,
        };
        if accepted {
            return Ok(track);
        }
        Err(track.next().await.err().unwrap_or(Error::StreamInterrupted))
    }
}

impl InteractionTrack {
    pub async fn next(&mut self) -> Result<Option<InteractionUpdate>, Error> {
        if self.finished {
            return Ok(None);
        }
        loop {
            let Some(event) = self.receiver.recv().await else {
                return self.fail(Error::StreamInterrupted);
            };
            return match event {
                TrackEvent::Frame {
                    subgroup: 0,
                    payload,
                } => data(&v5::SessionInteractionStatusResult::full_name(), &payload)
                    .map(|status| Some(InteractionUpdate::Status(status))),
                TrackEvent::Frame { payload, .. } => {
                    data(&v5::SessionInteractionPreviewResult::full_name(), &payload)
                        .map(|frame| Some(InteractionUpdate::Frame(frame)))
                }
                TrackEvent::SubgroupReset { subgroup, .. } if subgroup != 0 => {
                    Ok(Some(InteractionUpdate::FramesDropped))
                }
                TrackEvent::Oversized { subgroup, .. } if subgroup != 0 => {
                    Ok(Some(InteractionUpdate::FramesDropped))
                }
                TrackEvent::SubgroupEnded { .. } => continue,
                TrackEvent::Done {
                    code: PublishDoneStatus::Known(PublishDoneCode::TrackEnded),
                    ..
                } => {
                    self.finished = true;
                    Ok(None)
                }
                TrackEvent::Done { code, reason } => self.fail(Error::ResyncRequired(
                    driver::publish_done_reason(code, &reason),
                )),
                TrackEvent::Rejected { code, reason } => self.fail(Error::ResyncRequired(
                    driver::track_rejected_reason(code, &reason),
                )),
                TrackEvent::SubgroupReset { .. }
                | TrackEvent::Oversized { .. }
                | TrackEvent::Failed => self.fail(Error::ResyncRequired("track failed")),
            };
        }
    }

    fn fail(&mut self, error: Error) -> Result<Option<InteractionUpdate>, Error> {
        self.finished = true;
        Err(error)
    }
}

fn data(type_name: &str, payload: &[u8]) -> Result<Domain, Error> {
    let Domain::Object(fields) =
        domain_json::decode(type_name, payload).map_err(|error| Error::Domain(error.0))?
    else {
        return Err(Error::Domain("Interaction track object expected"));
    };
    fields
        .into_iter()
        .find(|(key, _)| key.iter().copied().eq("data".encode_utf16()))
        .map(|(_, value)| value)
        .ok_or(Error::Domain("Interaction track data missing"))
}

pub fn pill_claims() -> Option<std::path::PathBuf> {
    Some(
        std::env::home_dir()?
            .join(".ycoding")
            .join("data")
            .join("pill"),
    )
}

pub fn claim_pill(claims: &std::path::Path, session_id: &str, client: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(claims)?;
    std::fs::write(claims.join(claim_name(session_id)), client)
}

pub fn pill_claim(claims: &std::path::Path, session_id: &str) -> Option<String> {
    std::fs::read_to_string(claims.join(claim_name(session_id))).ok()
}

fn claim_name(session_id: &str) -> String {
    session_id
        .chars()
        .filter(|char| char.is_ascii_alphanumeric() || matches!(char, '_' | '-'))
        .collect()
}
