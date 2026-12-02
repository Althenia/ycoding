use crate::platform::{process, shell::select};
use crate::regexp::{Budget, RegExp};
use crate::resources::config::Configuration;
use std::{ops::Range, path::Path};
use ycoding_schema::{LosslessString, prompt::Mention};

pub fn arguments(template: &LosslessString, input: &LosslessString) -> LosslessString {
    expand_arguments(template, input).into_text()
}

pub(crate) struct Expansion(Vec<(u16, Option<usize>)>);

impl Expansion {
    pub(crate) fn into_text(self) -> LosslessString {
        LosslessString::from_utf16(self.0.into_iter().map(|(unit, _)| unit).collect())
    }

    pub(crate) fn mention(&self, mention: &Mention) -> Option<Mention> {
        let start = mention.start as usize;
        let end = mention.end as usize;
        if start as f64 != mention.start || end as f64 != mention.end || start >= end {
            return None;
        }
        let label = mention.text.code_units().collect::<Vec<_>>();
        if label.len() != end - start {
            return None;
        }
        let start = self.0.windows(label.len()).position(|window| {
            window
                .iter()
                .copied()
                .eq(label.iter().copied().zip((start..end).map(Some)))
        })?;
        Some(Mention {
            start: start as f64,
            end: (start + label.len()) as f64,
            text: mention.text.clone(),
        })
    }
}

fn expand_arguments(template: &LosslessString, input: &LosslessString) -> Expansion {
    let template = template.code_units().collect::<Vec<_>>();
    let input = input.code_units().collect::<Vec<_>>();
    let pattern = |source: &str, flags| {
        RegExp::new(&source.encode_utf16().collect::<Vec<_>>(), flags).expect("static pattern")
    };
    let args = argument_ranges(&input);
    let source = |range: Range<usize>| range.map(|index| (input[index], Some(index)));
    let placeholders = pattern(r"\$(\d+)", "g")
        .match_all(&template, &mut Budget::unlimited())
        .expect("placeholder matching");
    let position = |matched: &crate::regexp::Match| {
        matched.captures[1]
            .as_ref()
            .and_then(|value| String::from_utf16(value).ok()?.parse::<usize>().ok())
    };
    let last = placeholders.iter().filter_map(position).max().unwrap_or(0);
    let mut expanded = Vec::new();
    let mut start = 0;
    for matched in &placeholders {
        expanded.extend(
            template[start..matched.index]
                .iter()
                .map(|unit| (*unit, None)),
        );
        if let Some(index) = position(matched)
            .and_then(|position| position.checked_sub(1))
            .filter(|index| *index < args.len())
        {
            if index + 1 == last {
                for (offset, arg) in args[index..].iter().enumerate() {
                    if offset > 0 {
                        expanded.push((32, None));
                    }
                    expanded.extend(source(arg.clone()));
                }
            } else {
                expanded.extend(source(args[index].clone()));
            }
        }
        start = matched.index + matched.captures[0].as_ref().expect("whole match").len();
    }
    expanded.extend(template[start..].iter().map(|unit| (*unit, None)));
    let token = "$ARGUMENTS".encode_utf16().collect::<Vec<_>>();
    let contains = template.windows(token.len()).any(|window| window == token);
    let mut output = Vec::new();
    let mut index = 0;
    while index < expanded.len() {
        if expanded[index..].get(..token.len()).is_some_and(|slice| {
            slice
                .iter()
                .map(|(unit, _)| *unit)
                .eq(token.iter().copied())
        }) {
            output.extend(source(0..input.len()));
            index += token.len();
        } else {
            output.push(expanded[index]);
            index += 1;
        }
    }
    if placeholders.is_empty()
        && !contains
        && input
            .iter()
            .any(|unit| !crate::process::guardrails::is_whitespace(*unit))
    {
        output.extend([(10, None), (10, None)]);
        output.extend(source(0..input.len()));
    }
    let start = output
        .iter()
        .take_while(|(unit, _)| crate::process::guardrails::is_whitespace(*unit))
        .count();
    let end = output.len()
        - output[start..]
            .iter()
            .rev()
            .take_while(|(unit, _)| crate::process::guardrails::is_whitespace(*unit))
            .count();
    output.truncate(end);
    output.drain(..start);
    Expansion(output)
}

fn argument_ranges(input: &[u16]) -> Vec<Range<usize>> {
    RegExp::new(
        &r#"(?:\[Image\s+\d+\]|"[^"]*"|'[^']*'|[^\s"']+)"#
            .encode_utf16()
            .collect::<Vec<_>>(),
        "gi",
    )
    .expect("static argument pattern")
    .match_all(input, &mut Budget::unlimited())
    .expect("argument matching")
    .into_iter()
    .filter_map(|matched| {
        let arg = matched.captures[0].as_ref()?;
        let start = usize::from(arg.first().is_some_and(|unit| matches!(unit, 34 | 39)));
        let end = arg.len()
            - usize::from(
                arg[start..]
                    .last()
                    .is_some_and(|unit| matches!(unit, 34 | 39)),
            );
        Some(matched.index + start..matched.index + end)
    })
    .collect()
}

pub async fn evaluate_mcp(
    service: &crate::resources::mcp::Service,
    name: &LosslessString,
    input: &LosslessString,
) -> Result<Option<LosslessString>, String> {
    let sanitize = |name: &str| {
        name.encode_utf16()
            .map(|unit| {
                if unit <= 127 && ((unit as u8).is_ascii_alphanumeric() || unit == 95 || unit == 45)
                {
                    unit as u8 as char
                } else {
                    '_'
                }
            })
            .collect::<String>()
    };
    let prompts = service.prompts();
    let Some(prompt) = prompts.iter().find(|prompt| {
        prompt["server"]
            .as_str()
            .zip(prompt["name"].as_str())
            .is_some_and(|(server, prompt)| {
                name.as_str() == Some(format!("{}:{}", sanitize(server), sanitize(prompt)).as_str())
            })
    }) else {
        return Ok(None);
    };
    let server = prompt["server"]
        .as_str()
        .ok_or("MCP prompt has no server")?;
    let name = prompt["name"].as_str().ok_or("MCP prompt has no name")?;
    let input = input.code_units().collect::<Vec<_>>();
    let arguments = argument_ranges(&input);
    let arguments = prompt["arguments"]
        .as_array()
        .map(|names| {
            names
                .iter()
                .enumerate()
                .filter_map(|(index, name)| {
                    name["name"].as_str().map(|name| {
                        (
                            name.to_owned(),
                            serde_json::Value::String(
                                arguments
                                    .get(index)
                                    .map(|range| String::from_utf16_lossy(&input[range.clone()]))
                                    .unwrap_or_default(),
                            ),
                        )
                    })
                })
                .collect::<serde_json::Map<_, _>>()
        })
        .unwrap_or_default();
    let response = service
        .prompt(server, name, serde_json::Value::Object(arguments), None)
        .await
        .map_err(|error| match error {
            crate::resources::mcp::client::Error::NotFound(_) => {
                format!("MCP server could not be found while evaluating prompt: {server}")
            }
            error => format!("MCP prompt could not be evaluated: {server}:{name}: {error:?}"),
        })?
        .ok_or_else(|| format!("MCP prompt could not be evaluated: {server}:{name}"))?;
    let text = response["messages"]
        .as_array()
        .map(|messages| {
            messages
                .iter()
                .map(|message| {
                    message["content"]
                        .as_str()
                        .or_else(|| {
                            (message["content"]["type"].as_str() == Some("text"))
                                .then(|| message["content"]["text"].as_str())
                                .flatten()
                        })
                        .unwrap_or("")
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    Ok(Some(text.trim().into()))
}

pub(crate) async fn evaluate(
    template: &LosslessString,
    input: &LosslessString,
    directory: &Path,
    config: &Configuration,
) -> Result<Expansion, String> {
    let expanded = expand_arguments(template, input);
    let units = expanded.0.iter().map(|(unit, _)| *unit).collect::<Vec<_>>();
    let matches = RegExp::new(&"!`([^`]+)`".encode_utf16().collect::<Vec<_>>(), "g")
        .expect("static pattern")
        .match_all(&units, &mut Budget::unlimited())
        .expect("interpolation matching");
    if matches.is_empty() {
        return Ok(expanded);
    }
    let env = std::env::vars().collect();
    let shell = select::preferred(
        config.latest("shell").and_then(|value| {
            if let ycoding_schema::JsonValue::String(value) = value {
                value.as_str()
            } else {
                None
            }
        }),
        &env,
        &select::Options::default(),
    )
    .to_string_lossy()
    .into_owned();
    let mut output = Vec::new();
    let mut start = 0;
    for batch in matches.chunks(2) {
        let mut tasks = tokio::task::JoinSet::new();
        for (offset, matched) in batch.iter().enumerate() {
            let source = String::from_utf16(matched.captures[1].as_ref().expect("capture"))
                .map_err(|_| "Shell interpolation is not valid Unicode")?;
            let mut command = process::Command::new(shell.clone(), select::args(&shell, &source));
            command.cwd = Some(directory.into());
            command.stdin = process::Input::Ignore;
            tasks.spawn(async move {
                process::run(
                    command,
                    process::RunOptions {
                        combine_output: true,
                        ..Default::default()
                    },
                )
                .await
                .map(|result| {
                    (
                        offset,
                        result
                            .output
                            .unwrap_or_else(|| [result.stdout, result.stderr].concat()),
                    )
                })
                .map_err(|error| format!("Shell interpolation failed for {source:?}: {error}"))
            });
        }
        let mut outputs = vec![Vec::new(); batch.len()];
        while let Some(result) = tasks.join_next().await {
            let (index, bytes) = result.map_err(|error| error.to_string())??;
            outputs[index] = String::from_utf8_lossy(&bytes).encode_utf16().collect();
        }
        for (matched, bytes) in batch.iter().zip(outputs) {
            output.extend_from_slice(&expanded.0[start..matched.index]);
            output.extend(bytes.into_iter().map(|unit| (unit, None)));
            start = matched.index + matched.captures[0].as_ref().expect("whole match").len();
        }
    }
    output.extend_from_slice(&expanded.0[start..]);
    Ok(Expansion(output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_mentions_follow_their_input_through_command_expansion() {
        let input = "😀 '[Image 1]' [Image 2]".into();
        let first = Mention {
            start: 4.0,
            end: 13.0,
            text: "[Image 1]".into(),
        };
        let second = Mention {
            start: 15.0,
            end: 24.0,
            text: "[Image 2]".into(),
        };
        let expanded = expand_arguments(&"  [Image 1] $2 / $3 / $2  ".into(), &input);
        assert_eq!(expanded.mention(&first).unwrap().start, 10.0);
        assert_eq!(expanded.mention(&second).unwrap().start, 22.0);
        assert_eq!(
            expanded.into_text(),
            "[Image 1] [Image 1] / [Image 2] / [Image 1]".into()
        );

        let expanded = expand_arguments(&"Review $ARGUMENTS".into(), &input);
        assert_eq!(expanded.mention(&first).unwrap().start, 11.0);
        assert_eq!(expanded.mention(&second).unwrap().start, 22.0);

        let expanded = expand_arguments(&"[Image 1] $3".into(), &input);
        assert!(expanded.mention(&first).is_none());
        assert_eq!(expanded.mention(&second).unwrap().start, 10.0);
    }
}
