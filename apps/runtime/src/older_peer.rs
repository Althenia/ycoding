use std::sync::Arc;
use ycoding_core::{
    event_feed::{Data, Item, Payload},
    ycoding_schema::guardrail::DecidedBy,
};

pub(crate) fn readable(item: Arc<Item>) -> Arc<Item> {
    let Payload::Ephemeral(event) = &item.payload else {
        return item;
    };
    let Data::GuardrailReplied(reply) = &event.data else {
        return item;
    };
    if matches!(reply.decided_by, None | Some(DecidedBy::DecisionModel)) {
        return item;
    }
    let mut event = event.clone();
    if let Data::GuardrailReplied(reply) = &mut event.data {
        reply.decided_by = None;
    }
    Arc::new(Item {
        position: item.position,
        payload: Payload::Ephemeral(event),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_core::{
        event_feed::Ephemeral,
        ycoding_schema::{DomainDecode, guardrail::RepliedData, parse_json},
    };

    fn reply(decided_by: &str) -> Arc<Item> {
        let data = RepliedData::decode(
            &parse_json(&format!(
                r#"{{"rootSessionID":"ses_root","sessionID":"ses_root","requestID":"grq_one","reply":"once","decidedBy":"{decided_by}"}}"#
            ))
            .unwrap(),
        )
        .unwrap();
        Arc::new(Item {
            position: 1,
            payload: Payload::Ephemeral(Ephemeral {
                id: "evt_reply".into(),
                created: 1,
                session: None,
                location: None,
                metadata: None,
                data: Data::GuardrailReplied(Box::new(data)),
            }),
        })
    }

    fn decided_by(item: &Item) -> Option<DecidedBy> {
        match &item.payload {
            Payload::Ephemeral(event) => match &event.data {
                Data::GuardrailReplied(reply) => reply.decided_by,
                _ => panic!("expected a guardrail reply"),
            },
            Payload::Durable(_) => panic!("expected a live event"),
        }
    }

    #[test]
    fn an_older_relay_gets_a_guardrail_reply_without_the_deciders_it_cannot_read() {
        for kind in ["manual", "coordinator"] {
            assert_eq!(decided_by(&readable(reply(kind))), None);
        }
        assert_eq!(
            decided_by(&readable(reply("decision-model"))),
            Some(DecidedBy::DecisionModel)
        );
    }
}
