use std::{
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
};
#[path = "src/contract_hash.rs"]
mod contract_hash;
mod operation_generation;

fn write_if_changed(path: &Path, bytes: &[u8]) -> Result<(), std::io::Error> {
    if fs::read(path).ok().as_deref() == Some(bytes) {
        return Ok(());
    }
    fs::write(path, bytes)
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_str(out: &mut Vec<u8>, value: &str) {
    push_u32(out, value.len() as u32);
    out.extend_from_slice(value.as_bytes());
}

fn push_constraints(out: &mut Vec<u8>, values: &operation_generation::ConstraintValues) {
    let mut mask = 0u16;
    if values.integer_min.is_some() {
        mask |= 1 << 0;
    }
    if values.integer_max.is_some() {
        mask |= 1 << 1;
    }
    for (index, bound) in values.bounds.iter().enumerate() {
        if bound.is_some() {
            mask |= 1 << (index + 2);
        }
    }
    out.extend_from_slice(&mask.to_le_bytes());
    if let Some(value) = values.integer_min {
        out.extend_from_slice(&value.to_le_bytes());
    }
    if let Some(value) = values.integer_max {
        out.extend_from_slice(&value.to_le_bytes());
    }
    for bound in values.bounds.into_iter().flatten() {
        out.extend_from_slice(&bound.to_le_bytes());
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let relative = Path::new("../../protocol");
    let source =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").ok_or("CARGO_MANIFEST_DIR is unset")?)
            .join(relative)
            .canonicalize()?;
    #[cfg(windows)]
    let source = {
        let raw = source.to_string_lossy();
        if let Some(stripped) = raw.strip_prefix(r"\\?\UNC\") {
            PathBuf::from(format!(r"\\{stripped}"))
        } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
            PathBuf::from(stripped)
        } else {
            source
        }
    };
    println!(
        "cargo:rerun-if-changed={}",
        relative.join("ycoding/v5").display()
    );
    let mut files = fs::read_dir(source.join("ycoding/v5"))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    files.retain(|file| file.extension().is_some_and(|ext| ext == "proto"));
    files.sort();
    let out = PathBuf::from(env::var("OUT_DIR")?);
    let mut canonical = Vec::new();
    for file in &files {
        let name = file.strip_prefix(&source)?;
        println!("cargo:rerun-if-changed={}", relative.join(name).display());
        canonical.extend(name.to_string_lossy().replace('\\', "/").as_bytes());
        canonical.push(0);
        canonical.extend(fs::read(file)?);
    }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=operation_generation.rs");
    println!("cargo:rerun-if-changed=src/contract_hash.rs");
    println!("cargo:rerun-if-changed=src/field_constraints.rs");
    let hash = contract_hash::sha256(&canonical)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    write_if_changed(
        &out.join("digest.rs"),
        format!("pub const CONTRACT_DIGEST: &str = {hash:?};\n").as_bytes(),
    )?;
    let mut config = prost_build::Config::new();
    config.enable_type_names();
    config.skip_debug([".ycoding.v5.VoiceAudio"]);
    let contract_path = out.join("contract.bin");
    config.file_descriptor_set_path(&contract_path);
    println!("cargo:rerun-if-env-changed=PROTOC");
    let set = config.load_fds(&files, &[source])?;
    let contract = fs::read(&contract_path)?;
    operation_generation::validate_codec_names(&contract)?;
    let types = set
        .file
        .iter()
        .flat_map(|file| {
            file.message_type
                .iter()
                .map(|message| format!("{}.{}", file.package(), message.name()))
        })
        .collect();
    let operations = operation_generation::read_operations(&contract, &types)?;
    let constraints = operation_generation::read_constraints(&contract)?;
    let public_events = operation_generation::read_public_events(&contract)?;
    write_if_changed(
        &out.join("public_events.rs"),
        format!(
            "pub const PUBLIC_EVENTS: &[(&str, bool, u32, &str)] = &[{}];\n",
            public_events
                .iter()
                .map(|(name, durable, tag, ty)| format!("({name:?}, {durable}, {tag}, {ty:?})"))
                .collect::<Vec<_>>()
                .join(",")
        )
        .as_bytes(),
    )?;
    let roles = set
        .file
        .iter()
        .flat_map(|file| &file.enum_type)
        .filter(|item| item.name() == "PeerRole")
        .flat_map(|item| item.value.iter().map(|role| role.number() as u64))
        .collect::<Vec<_>>();
    let allowlists = operation_generation::read_role_allowlists(&operations, &roles)?;
    write_if_changed(
        &out.join("role_allowlists.rs"),
        format!(
            "pub const OPERATION_IDS_BY_ROLE: &[(i32, &[u32])] = &[{}];\n",
            allowlists
                .iter()
                .map(|(role, ids)| format!("({role}, &{ids:?})"))
                .collect::<Vec<_>>()
                .join(",")
        )
        .as_bytes(),
    )?;
    let mut obligations = constraints
        .iter()
        .filter(|(_, field)| !field.obligations.is_empty())
        .collect::<Vec<_>>();
    obligations.sort_by_key(|(name, _)| *name);
    write_if_changed(
        &out.join("domain_obligations.rs"),
        format!(
            "pub const DOMAIN_OBLIGATIONS: &[(&str, &[&str])] = &[{}];\n",
            obligations
                .iter()
                .map(|(name, field)| format!("({name:?}, &{:?})", field.obligations))
                .collect::<Vec<_>>()
                .join(",")
        )
        .as_bytes(),
    )?;
    let mut operations_bin = Vec::new();
    push_u32(&mut operations_bin, operations.len() as u32);
    for (_, bytes) in &operations {
        push_u32(&mut operations_bin, bytes.len() as u32);
        operations_bin.extend_from_slice(bytes);
    }
    write_if_changed(&out.join("operations.bin"), &operations_bin)?;
    write_if_changed(
        &out.join("operations.rs"),
        concat!(
            "pub static OPERATIONS: std::sync::LazyLock<Vec<v5::OperationDescriptor>> = std::sync::LazyLock::new(|| {\n",
            "    let bytes = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/operations.bin\"));\n",
            "    let mut offset = 0usize;\n",
            "    let count = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;\n",
            "    offset += 4;\n",
            "    let mut output = Vec::with_capacity(count);\n",
            "    for _ in 0..count {\n",
            "        let len = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;\n",
            "        offset += 4;\n",
            "        output.push(<v5::OperationDescriptor as prost::Message>::decode(&bytes[offset..offset + len]).expect(\"validated operation descriptor\"));\n",
            "        offset += len;\n",
            "    }\n",
            "    output\n",
            "});\n",
        )
        .as_bytes(),
    )?;

    let constraint_enums: HashMap<&str, usize> = set
        .file
        .iter()
        .flat_map(|file| &file.enum_type)
        .filter(|item| {
            ["CollectionLimit", "CodePointLimit", "FieldTextPolicy"].contains(&item.name())
        })
        .flat_map(|item| &item.value)
        .map(|value| (value.name(), value.number() as usize))
        .collect();

    let mut rule_messages = Vec::new();
    for file in &set.file {
        let package = file.package();
        for message in &file.message_type {
            let full_name = format!("{package}.{}", message.name());
            let mut msg_buf = Vec::new();
            push_str(&mut msg_buf, &full_name);
            push_u32(&mut msg_buf, message.oneof_decl.len() as u32);
            push_u32(&mut msg_buf, message.field.len() as u32);
            let mut prefix = String::with_capacity(message.name().len() + 8);
            for (index, letter) in message.name().chars().enumerate() {
                if index > 0 && letter.is_uppercase() {
                    prefix.push('_');
                }
                prefix.push(letter.to_ascii_uppercase());
            }
            prefix.push('_');
            for field in &message.field {
                let mut key = String::with_capacity(prefix.len() + field.name().len() + 16);
                key.push_str(&prefix);
                key.push_str(&field.name().to_ascii_uppercase());
                let base_len = key.len();
                let mut lookup = |suffix: &str| {
                    key.truncate(base_len);
                    key.push('_');
                    key.push_str(suffix);
                    constraint_enums.get(key.as_str()).copied()
                };
                let max_count = lookup("MAX_COUNT");
                let max_codepoints = lookup("MAX_CODEPOINTS");
                let text_policy = lookup("TEXT_POLICY").unwrap_or(0);
                let field_constraints = constraints
                    .get(&format!("{full_name}.{}", field.number()))
                    .map(|meta| meta.values);

                push_u32(&mut msg_buf, field.number() as u32);
                push_u32(&mut msg_buf, field.r#type() as i32 as u32);
                let mut flags = 0u8;
                if field.label() as i32 == 2 {
                    flags |= 1 << 0;
                }
                if field.label() as i32 == 3 {
                    flags |= 1 << 1;
                }
                if field.oneof_index.is_some() {
                    flags |= 1 << 2;
                }
                if max_count.is_some() {
                    flags |= 1 << 3;
                }
                if max_codepoints.is_some() {
                    flags |= 1 << 4;
                }
                if field_constraints.is_some() {
                    flags |= 1 << 5;
                }
                msg_buf.push(flags);
                push_str(&mut msg_buf, field.type_name().trim_start_matches('.'));
                push_u32(&mut msg_buf, text_policy as u32);
                if let Some(group) = field.oneof_index {
                    push_u32(&mut msg_buf, group as u32);
                }
                if let Some(limit) = max_count {
                    push_u32(&mut msg_buf, limit as u32);
                }
                if let Some(limit) = max_codepoints {
                    push_u32(&mut msg_buf, limit as u32);
                }
                if let Some(values) = field_constraints {
                    push_constraints(&mut msg_buf, &values);
                }
            }
            push_u32(&mut msg_buf, message.reserved_range.len() as u32);
            for range in &message.reserved_range {
                push_u32(&mut msg_buf, range.start() as u32);
                push_u32(&mut msg_buf, range.end() as u32);
            }
            rule_messages.push((full_name, msg_buf));
        }
    }
    rule_messages.sort_by(|a, b| a.0.cmp(&b.0));

    let mut rule_enums = Vec::new();
    for file in &set.file {
        let package = file.package();
        for item in &file.enum_type {
            let full_name = format!("{package}.{}", item.name());
            let mut values: Vec<u64> = item
                .value
                .iter()
                .map(|value| value.number() as u64)
                .collect();
            values.sort_unstable();
            values.dedup();
            rule_enums.push((full_name, values));
        }
    }
    rule_enums.sort_by(|a, b| a.0.cmp(&b.0));

    let mut rules_bin = Vec::new();
    push_u32(&mut rules_bin, rule_messages.len() as u32);
    for (_, buf) in &rule_messages {
        rules_bin.extend_from_slice(buf);
    }
    push_u32(&mut rules_bin, rule_enums.len() as u32);
    for (name, values) in &rule_enums {
        push_str(&mut rules_bin, name);
        push_u32(&mut rules_bin, values.len() as u32);
        for value in values {
            rules_bin.extend_from_slice(&value.to_le_bytes());
        }
    }
    write_if_changed(&out.join("rules.bin"), &rules_bin)?;

    let mut rules_rs = String::new();
    for file in &set.file {
        for item in &file.enum_type {
            if item.name() == "WireLimit" {
                rules_rs.push_str("pub mod limits {\n");
                for value in &item.value {
                    rules_rs.push_str(&format!(
                        "pub const {}: u64 = {};\n",
                        value.name(),
                        value.number()
                    ));
                }
                rules_rs.push_str("}\n");
            }
            if item.name() == "SenderMask" {
                rules_rs.push_str("static SENDER_MASKS: &[(&str, u64)] = &[\n");
                for value in &item.value {
                    rules_rs.push_str(&format!("({:?}, {}),\n", value.name(), value.number()));
                }
                rules_rs.push_str("];\n");
            }
        }
    }
    write_if_changed(&out.join("rules.rs"), rules_rs.as_bytes())?;
    write_if_changed(
        &out.join("domain_metadata.bin"),
        &domain_metadata_bin(&contract, &constraints)?,
    )?;
    config.compile_fds(set)?;
    Ok(())
}

fn domain_metadata_bin(
    contract: &[u8],
    constraints: &HashMap<String, operation_generation::FieldMetadata>,
) -> Result<Vec<u8>, String> {
    let mut messages = Vec::new();
    let mut enums = Vec::new();
    for file in wire_fields(contract)?
        .into_iter()
        .filter(|field| field.0 == 1)
    {
        let file = wire_fields(file.2)?;
        let package = wire_text(&file, 2)?.unwrap_or_default();
        for message in file.iter().filter(|field| field.0 == 4) {
            let message = wire_fields(message.2)?;
            let name = format!("{package}.{}", wire_text(&message, 1)?.unwrap_or_default());
            let oneofs = message
                .iter()
                .filter(|field| field.0 == 8)
                .map(|oneof| wire_text(&wire_fields(oneof.2)?, 1).map(Option::unwrap_or_default))
                .collect::<Result<Vec<_>, _>>()?;
            let mut fields = Vec::new();
            for field in message.iter().filter(|field| field.0 == 2) {
                let field = wire_fields(field.2)?;
                let tag = wire_number(&field, 3)?;
                let field_constraints = constraints
                    .get(&format!("{name}.{tag}"))
                    .map(|meta| meta.values)
                    .filter(|values| !values.is_empty());
                let field_name = wire_text(&field, 1)?.unwrap_or_default();
                let kind = wire_number(&field, 5)?;
                let label = wire_number(&field, 4)?;
                let target = wire_text(&field, 6)?
                    .unwrap_or_default()
                    .trim_start_matches('.')
                    .to_owned();
                let oneof = field
                    .iter()
                    .find(|item| item.0 == 9 && item.1 == 0)
                    .map(|item| item.3 as u32);
                let literal = wire_option(&field, 8, 51002)?;
                fields.push((
                    tag,
                    field_name,
                    kind,
                    label == 2,
                    label == 3,
                    target,
                    oneof,
                    literal,
                    field_constraints,
                ));
            }
            fields.sort_by_key(|field| field.0);
            let mut buf = Vec::new();
            push_str(&mut buf, &name);
            push_u32(&mut buf, oneofs.len() as u32);
            for oneof in &oneofs {
                push_str(&mut buf, oneof);
            }
            push_u32(&mut buf, fields.len() as u32);
            for (tag, field_name, kind, required, repeated, target, oneof, literal, rule) in fields
            {
                push_str(&mut buf, &field_name);
                push_u32(&mut buf, tag as u32);
                push_u32(&mut buf, kind as u32);
                let mut flags = 0u8;
                if required {
                    flags |= 1 << 0;
                }
                if repeated {
                    flags |= 1 << 1;
                }
                if oneof.is_some() {
                    flags |= 1 << 2;
                }
                if literal.is_some() {
                    flags |= 1 << 3;
                }
                if rule.is_some() {
                    flags |= 1 << 4;
                }
                buf.push(flags);
                push_str(&mut buf, &target);
                if let Some(index) = oneof {
                    push_u32(&mut buf, index);
                }
                if let Some(text) = literal {
                    push_str(&mut buf, &text);
                }
                if let Some(values) = rule {
                    push_constraints(&mut buf, &values);
                }
            }
            messages.push((name, buf));
        }
        for item in file.iter().filter(|field| field.0 == 5) {
            let item = wire_fields(item.2)?;
            let name = format!("{package}.{}", wire_text(&item, 1)?.unwrap_or_default());
            let mut values = Vec::new();
            for value in item.iter().filter(|field| field.0 == 2) {
                let value = wire_fields(value.2)?;
                values.push((
                    wire_number(&value, 2)?,
                    wire_text(&value, 1)?.unwrap_or_default(),
                    wire_option(&value, 3, 51000)?,
                ));
            }
            let mut buf = Vec::new();
            push_str(&mut buf, &name);
            push_u32(&mut buf, values.len() as u32);
            for (number, value_name, label) in values {
                buf.extend_from_slice(&number.to_le_bytes());
                push_str(&mut buf, &value_name);
                match label {
                    Some(text) => {
                        buf.push(1);
                        push_str(&mut buf, &text);
                    }
                    None => buf.push(0),
                }
            }
            enums.push((name, buf));
        }
    }
    messages.sort_by(|a, b| a.0.cmp(&b.0));
    enums.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = Vec::new();
    push_u32(&mut out, messages.len() as u32);
    for (_, buf) in &messages {
        out.extend_from_slice(buf);
    }
    push_u32(&mut out, enums.len() as u32);
    for (_, buf) in &enums {
        out.extend_from_slice(buf);
    }
    Ok(out)
}

type WireField<'a> = (u64, u64, &'a [u8], u64);

fn wire_fields(mut bytes: &[u8]) -> Result<Vec<WireField<'_>>, String> {
    let mut fields = Vec::new();
    while !bytes.is_empty() {
        let key = wire_varint(&mut bytes)?;
        let (tag, kind) = (key >> 3, key & 7);
        match kind {
            0 => {
                let value = wire_varint(&mut bytes)?;
                fields.push((tag, kind, &[][..], value));
            }
            1 | 5 => {
                let width = if kind == 1 { 8 } else { 4 };
                let (value, rest) = bytes
                    .split_at_checked(width)
                    .ok_or("truncated fixed descriptor field")?;
                fields.push((tag, kind, value, 0));
                bytes = rest;
            }
            2 => {
                let length = wire_varint(&mut bytes)? as usize;
                let (value, rest) = bytes
                    .split_at_checked(length)
                    .ok_or("truncated descriptor field")?;
                fields.push((tag, kind, value, 0));
                bytes = rest;
            }
            _ => return Err(format!("unsupported descriptor wire type {kind}")),
        }
    }
    Ok(fields)
}

fn wire_varint(bytes: &mut &[u8]) -> Result<u64, String> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = bytes.split_first().ok_or("truncated descriptor varint")?;
        *bytes = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err("overlong descriptor varint".into())
}

fn wire_text(fields: &[WireField<'_>], tag: u64) -> Result<Option<String>, String> {
    fields
        .iter()
        .find(|field| field.0 == tag && field.1 == 2)
        .map(|field| {
            String::from_utf8(field.2.to_vec()).map_err(|_| "descriptor text is not UTF-8".into())
        })
        .transpose()
}

fn wire_number(fields: &[WireField<'_>], tag: u64) -> Result<u64, String> {
    fields
        .iter()
        .find(|field| field.0 == tag && field.1 == 0)
        .map(|field| field.3)
        .ok_or_else(|| format!("descriptor number {tag} missing"))
}

fn wire_option(
    fields: &[WireField<'_>],
    tag: u64,
    extension: u64,
) -> Result<Option<String>, String> {
    let Some(options) = fields.iter().find(|field| field.0 == tag && field.1 == 2) else {
        return Ok(None);
    };
    wire_text(&wire_fields(options.2)?, extension)
}
