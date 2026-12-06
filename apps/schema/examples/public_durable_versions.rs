use std::{collections::BTreeMap, error::Error};
use ycoding_schema::{event::Durability, session_event::public_durable_definitions};

fn main() -> Result<(), Box<dyn Error>> {
    let mut versions = BTreeMap::new();
    for definition in public_durable_definitions() {
        let Durability::Durable { version, .. } = definition.durability else {
            return Err("public durable event is ephemeral".into());
        };
        if versions
            .insert(definition.event_type.to_utf8()?, version.get())
            .is_some()
        {
            return Err("duplicate public durable event type".into());
        }
    }
    println!("{}", serde_json::to_string_pretty(&versions)?);
    Ok(())
}
