use std::sync::Arc;
use ycoding_runtime::{Boxed, Core, voice_media::*};

pub struct Echo(pub async_channel::Sender<String>);

struct Listening(String, async_channel::Sender<String>);

impl Drop for Listening {
    fn drop(&mut self) {
        if let Err(async_channel::TrySendError::Full(_)) = self.1.try_send(self.0.clone()) {
            panic!("unexpected voice handler count");
        }
    }
}

impl VoiceHandler for Echo {
    fn run(
        &self,
        context: VoiceContext,
        start: VoiceStart,
        stream: VoiceDuplex,
    ) -> Boxed<Result<(), VoiceError>> {
        assert_eq!(
            start.session_id,
            context
                .session
                .as_ref()
                .expect("echo requires a session")
                .id
                .as_lossless()
                .to_utf8()
                .unwrap()
        );
        assert_eq!(
            context.remote,
            start.provider == VoiceProvider::OpenAIRealtime
        );
        assert!(!context.conversation_id.is_empty());
        assert_eq!(stream.commands.capacity(), Some(16));
        assert_eq!(stream.events.capacity(), Some(16));
        let guard = Listening(start.client_epoch, self.0.clone());
        Box::pin(async move {
            let _guard = guard;
            if start.session_id == "ses_voice_blocked" {
                return std::future::pending().await;
            }
            let mut turn = 0;
            while let Ok(command) = stream.commands.recv().await {
                let event = match command {
                    VoiceCommand::Audio(pcm) => {
                        let output_id = ["item", "next", "last"][turn];
                        let audio = VoiceEvent::Audio {
                            output_id: output_id.into(),
                            pcm,
                        };
                        if turn == 0 {
                            stream.events.try_send(audio).unwrap();
                            VoiceEvent::Status(VoiceStatus::Interrupted)
                        } else {
                            audio
                        }
                    }
                    VoiceCommand::Mute(true) => VoiceEvent::Status(VoiceStatus::Thinking),
                    VoiceCommand::Mute(false) => VoiceEvent::Status(VoiceStatus::Listening),
                    VoiceCommand::Interrupt {
                        output_id,
                        played_samples,
                    } => {
                        assert_eq!(
                            (output_id.as_str(), played_samples),
                            [("item", 233), ("next", 713)][turn]
                        );
                        turn += 1;
                        stream
                            .events
                            .try_send(VoiceEvent::Status(VoiceStatus::Interrupted))
                            .unwrap();
                        stream
                            .events
                            .try_send(VoiceEvent::Audio {
                                output_id,
                                pcm: vec![9; 960],
                            })
                            .unwrap();
                        VoiceEvent::Status(VoiceStatus::Listening)
                    }
                    VoiceCommand::Stop => return Ok(()),
                };
                stream
                    .events
                    .try_send(event)
                    .map_err(|_| VoiceError::Overloaded)?;
            }
            Ok(())
        })
    }
}

pub fn register(core: &Core) -> async_channel::Receiver<String> {
    let (ended, receive) = async_channel::bounded(32);
    core.register_voice_handler(Arc::new(Echo(ended))).unwrap();
    receive
}
