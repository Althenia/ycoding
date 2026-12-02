use std::io::{self, Read};
use ycoding_schema::{
    DomainDecode, JsonValue, durable_event_manifest, event_manifest, parse_json, session_event,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    if !input.is_empty() {
        let JsonValue::Array(events) = parse_json(&input)? else {
            return Err("expected an event array".into());
        };
        for event in events {
            if std::env::args().any(|arg| arg == "--permission") {
                ycoding_schema::event::EphemeralPayload::<ycoding_schema::permission::Cancelled>::decode(&event)?;
            } else {
                session_event::PublicDurableEvent::decode(&event)?;
            }
        }
    }
    println!(
        "{}",
        serde_json::json!({
            "server": event_manifest::SERVER,
            "durable": durable_event_manifest::DURABLE,
        })
    );
    Ok(())
}
