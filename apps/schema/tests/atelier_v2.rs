use serde_json::Value as Json;
use std::path::PathBuf;
use ycoding_schema::atelier::{
    BlockState, Compiled, Compiler, Segment, compile,
    eval::{self, Failure, State},
    spec::{Control, Spec, Value, ViewBody},
};

fn corpus() -> Vec<(String, String, Json)> {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ui-v2");
    let mut names: Vec<String> = std::fs::read_dir(&directory)
        .unwrap()
        .filter_map(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            name.strip_suffix(".md").map(str::to_owned)
        })
        .collect();
    names.sort();
    assert!(names.len() >= 9, "golden corpus is incomplete: {names:?}");
    names
        .into_iter()
        .map(|name| {
            let text = std::fs::read_to_string(directory.join(format!("{name}.md"))).unwrap();
            let expect = std::fs::read_to_string(directory.join(format!("{name}.json"))).unwrap();
            (name, text, serde_json::from_str(&expect).unwrap())
        })
        .collect()
}

fn segments(compiled: &Compiled) -> Json {
    Json::Array(
        compiled
            .segments
            .iter()
            .map(|segment| match segment {
                Segment::Text(text) => serde_json::json!(["text", text]),
                Segment::Block(id) => serde_json::json!(["block", id]),
                Segment::Legacy(index) => serde_json::json!(["legacy", index]),
                Segment::Issue(index) => serde_json::json!(["issue", index]),
                Segment::Pending => serde_json::json!(["pending"]),
            })
            .collect(),
    )
}

fn summary(compiled: &Compiled) -> Json {
    serde_json::json!({
        "segments": segments(compiled),
        "issues": compiled.issues.iter().map(|issue| serde_json::json!({"code": issue.code.as_str(), "block": issue.block})).collect::<Vec<_>>(),
        "legacy": compiled.legacy.iter().map(|item| item.id.clone()).collect::<Vec<_>>(),
    })
}

fn value(json: &Json) -> Value {
    match json {
        Json::Bool(flag) => Value::Bool(*flag),
        other => Value::Number(other.as_f64().unwrap()),
    }
}

fn prepared<'a>(compiled: &'a Compiled, case: &Json) -> (&'a Spec, State) {
    let spec = &compiled
        .block(case["block"].as_str().unwrap())
        .unwrap()
        .spec;
    let mut state = eval::defaults(spec);
    for pair in case["set"].as_array().unwrap() {
        state = eval::set(spec, &state, pair[0].as_str().unwrap(), value(&pair[1])).unwrap();
    }
    (spec, state)
}

fn list<'a>(expect: &'a Json, key: &str) -> &'a [Json] {
    expect[key].as_array().map_or(&[], Vec::as_slice)
}

#[test]
fn golden_corpus_compiles_to_the_expected_ordered_segments_blocks_and_issues() {
    for (name, text, expect) in corpus() {
        let compiled = compile(&text);
        assert_eq!(
            segments(&compiled),
            expect["segments"],
            "{name} segments {:?}",
            compiled.issues
        );
        let issues: Vec<Json> = compiled
            .issues
            .iter()
            .map(|issue| serde_json::json!({"code": issue.code.as_str(), "block": issue.block}))
            .collect();
        assert_eq!(Json::Array(issues), expect["issues"], "{name} issues");
        assert_eq!(
            compiled.blocks.len(),
            list(&expect, "blocks").len(),
            "{name} blocks"
        );
        for (block, wanted) in compiled.blocks.iter().zip(list(&expect, "blocks")) {
            assert_eq!(block.id, wanted["id"].as_str().unwrap(), "{name}");
            assert_eq!(
                u64::from(block.revision),
                wanted["revision"].as_u64().unwrap(),
                "{name} {}",
                block.id
            );
            let state = match &block.state {
                BlockState::Open => "open",
                BlockState::Final => "final",
                BlockState::Invalid(reason) => {
                    assert_eq!(reason, wanted["reason"].as_str().unwrap());
                    "invalid"
                }
            };
            assert_eq!(
                state,
                wanted["state"].as_str().unwrap(),
                "{name} {}",
                block.id
            );
            assert_eq!(
                format!("{:?}", block.spec.kind).to_lowercase(),
                wanted["kind"].as_str().unwrap()
            );
            let parts = block
                .spec
                .scene
                .as_ref()
                .map_or(0, |scene| scene.parts.len());
            assert_eq!(
                parts as u64,
                wanted["parts"].as_u64().unwrap(),
                "{name} parts"
            );
            if let Some(title) = wanted["title"].as_str() {
                assert_eq!(block.spec.title, title);
            }
        }
        let legacy: Vec<&str> = compiled
            .legacy
            .iter()
            .map(|item| item.id.as_str())
            .collect();
        let wanted: Vec<&str> = list(&expect, "legacy")
            .iter()
            .map(|id| id.as_str().unwrap())
            .collect();
        assert_eq!(legacy, wanted, "{name} legacy");
    }
}

#[test]
fn fragmented_delivery_at_any_byte_boundary_matches_the_complete_answer() {
    for (name, text, _) in corpus() {
        let whole = compile(&text);
        let bytes = text.as_bytes();
        for chunk in [1, 2, 3, 5, 7, 64, 1000] {
            let mut compiler = Compiler::new();
            for piece in bytes.chunks(chunk) {
                compiler.push_bytes(piece);
            }
            assert_eq!(
                summary(&compiler.finish()),
                summary(&whole),
                "{name} chunk {chunk}"
            );
        }
        let step = (bytes.len() / 400).max(1);
        for split in (0..=bytes.len()).step_by(step) {
            let mut compiler = Compiler::new();
            compiler.push_bytes(&bytes[..split]);
            compiler.push_bytes(&bytes[split..]);
            let result = compiler.finish();
            assert_eq!(result, whole, "{name} split {split}");
        }
    }
}

#[test]
fn a_completed_scene_is_usable_while_the_next_block_is_still_arriving() {
    let text = corpus()
        .into_iter()
        .find(|(name, ..)| name == "streaming")
        .unwrap()
        .1;
    let mut compiler = Compiler::new();
    let mut seen: Vec<String> = Vec::new();
    let mut gearbox_while_ratio_pending = false;
    for (index, byte) in text.as_bytes().iter().enumerate() {
        compiler.push_bytes(std::slice::from_ref(byte));
        let snapshot = compiler.snapshot();
        let blocks: Vec<String> = snapshot
            .segments
            .iter()
            .filter_map(|segment| match segment {
                Segment::Block(id) => Some(id.clone()),
                _ => None,
            })
            .collect();
        assert!(
            blocks.starts_with(&seen),
            "block order changed at byte {index}"
        );
        seen = blocks;
        if seen == ["gearbox"] && snapshot.segments.last() == Some(&Segment::Pending) {
            gearbox_while_ratio_pending = true;
        }
        assert!(
            snapshot.issues.is_empty(),
            "transient issue at byte {index}: {:?}",
            snapshot.issues
        );
    }
    assert!(gearbox_while_ratio_pending);
    assert_eq!(seen, ["gearbox", "ratio"]);
}

#[test]
fn golden_corpus_evaluates_bounded_expression_graphs_to_the_expected_values() {
    for (name, text, expect) in corpus() {
        let compiled = compile(&text);
        for case in list(&expect, "evaluations") {
            let (spec, state) = prepared(&compiled, case);
            let evaluation = eval::evaluate(spec, &state);
            for (id, wanted) in case["expect"].as_object().unwrap() {
                assert_eq!(
                    eval::display(spec, &state, &evaluation, id).as_deref(),
                    wanted.as_str(),
                    "{name} {id} after {}",
                    case["set"]
                );
            }
            let names: Vec<&str> = spec.inputs.iter().map(|input| input.id.as_str()).collect();
            let (incremental, _) = eval::update(spec, &state, &eval::Evaluation::new(), &names);
            assert_eq!(incremental, evaluation, "{name} incremental from scratch");
        }
        for case in list(&expect, "failures") {
            let (spec, state) = prepared(&compiled, case);
            let evaluation = eval::evaluate(spec, &state);
            for (id, wanted) in case["expect"].as_object().unwrap() {
                let failure = match evaluation[id] {
                    Err(Failure::Domain) => "domain",
                    Err(Failure::Upstream) => "upstream",
                    Ok(_) => "value",
                };
                assert_eq!(failure, wanted.as_str().unwrap(), "{name} {id}");
            }
        }
        for case in list(&expect, "rejected") {
            let spec = &compiled
                .block(case["block"].as_str().unwrap())
                .unwrap()
                .spec;
            let state = eval::defaults(spec);
            assert!(
                eval::set(
                    spec,
                    &state,
                    case["input"].as_str().unwrap(),
                    value(&case["value"])
                )
                .is_err()
            );
        }
        for case in list(&expect, "affected") {
            let spec = &compiled
                .block(case["block"].as_str().unwrap())
                .unwrap()
                .spec;
            let changed: Vec<&str> = case["changed"]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| id.as_str().unwrap())
                .collect();
            let mut affected = eval::affected(spec, &changed);
            affected.sort();
            assert_eq!(
                serde_json::json!(affected),
                case["expect"],
                "{name} affected"
            );
        }
        for case in list(&expect, "texts") {
            let (spec, state) = prepared(&compiled, case);
            let evaluation = eval::evaluate(spec, &state);
            let view = spec
                .views
                .iter()
                .find(|view| view.id == case["view"].as_str().unwrap())
                .unwrap();
            let ycoding_schema::atelier::spec::ViewBody::Text { template } = &view.body else {
                panic!("{name} text view");
            };
            assert_eq!(
                eval::text(spec, template, &state, &evaluation),
                case["expect"].as_str().unwrap()
            );
        }
        for case in list(&expect, "checks") {
            let (spec, state) = prepared(&compiled, case);
            let evaluation = eval::evaluate(spec, &state);
            for result in eval::checks(spec, &state, &evaluation) {
                assert_eq!(
                    Some(result.passed),
                    case["expect"][&result.id].as_bool(),
                    "{name} {}",
                    result.id
                );
            }
        }
        for case in list(&expect, "charts") {
            let (spec, state) = prepared(&compiled, case);
            let chart = eval::chart(spec, case["view"].as_str().unwrap(), &state).unwrap();
            assert_eq!(chart.x.len() as u64, case["points"].as_u64().unwrap());
            let view = spec
                .views
                .iter()
                .find(|view| view.id == case["view"].as_str().unwrap())
                .unwrap();
            let ycoding_schema::atelier::spec::ViewBody::Chart { x, series, .. } = &view.body
            else {
                panic!("{name} chart view");
            };
            let Control::Slider { step, .. } = spec
                .inputs
                .iter()
                .find(|input| &input.id == x)
                .unwrap()
                .control
            else {
                panic!("{name} chart axis");
            };
            let round = spec
                .nodes
                .iter()
                .find(|node| node.id == series[0].node)
                .unwrap()
                .round;
            for sample in case["samples"].as_array().unwrap() {
                let index = sample[0].as_u64().unwrap() as usize;
                assert_eq!(
                    eval::format(chart.x[index], eval::step_decimals(step)),
                    sample[1].as_str().unwrap()
                );
                assert_eq!(
                    eval::format(chart.series[0][index].unwrap(), round),
                    sample[2].as_str().unwrap(),
                    "{name} sample {index}"
                );
            }
        }
        for case in list(&expect, "blurs") {
            let (spec, state) = prepared(&compiled, case);
            let evaluation = eval::evaluate(spec, &state);
            let blur = eval::blur(spec, &evaluation, case["view"].as_str().unwrap()).unwrap();
            assert_eq!(
                blur.level.map(|level| eval::format(level, 3)).as_deref(),
                case["level"].as_str(),
                "{name} blur level"
            );
            assert_eq!(blur.alt, case["alt"].as_str().unwrap(), "{name} blur alt");
        }
        for case in list(&expect, "differences") {
            let difference = eval::difference(
                case["current"].as_f64().unwrap(),
                case["baseline"].as_f64().unwrap(),
            );
            assert_eq!(
                eval::format(difference.absolute, 2),
                case["absolute"].as_str().unwrap()
            );
            assert_eq!(
                difference
                    .relative
                    .map(|value| eval::format(value, 3))
                    .as_deref(),
                case["relative"].as_str()
            );
        }
    }
}

#[test]
fn legacy_records_keep_their_v1_meaning_beside_v2_blocks() {
    let legacy = r#"{"v":1,"id":"cost","kind":"artifact","title":"Estimate","text":"Unit cost × quantity","operation":"multiply","columns":["Item","Cost"],"rows":[["Unit","12"]]}"#;
    let text = format!("Before\n```ycoding-ui\n{legacy}\n```\nAfter");
    let compiled = compile(&text);
    assert_eq!(
        compiled.legacy,
        ycoding_schema::atelier::composition(&text).components
    );
    assert_eq!(
        compiled.segments,
        [
            Segment::Text("Before\n".into()),
            Segment::Legacy(0),
            Segment::Text("After".into())
        ]
    );
}

#[test]
fn the_model_instruction_examples_are_valid_v2_blocks() {
    let instructions = include_str!("../../core/src/session/runner/composition.md");
    let compiled = compile(instructions);
    assert!(compiled.issues.is_empty(), "{:?}", compiled.issues);
    let ids: Vec<&str> = compiled
        .blocks
        .iter()
        .map(|block| block.id.as_str())
        .collect();
    assert_eq!(ids, ["bike-speed", "gear-pair"]);
    let spec = &compiled.blocks[0].spec;
    let state = eval::defaults(spec);
    let evaluation = eval::evaluate(spec, &state);
    assert_eq!(
        eval::display(spec, &state, &evaluation, "kmh").as_deref(),
        Some("20.16 km/h")
    );
    assert_eq!(
        compiled.blocks[1].spec.scene.as_ref().unwrap().parts.len(),
        2
    );
}

#[test]
fn text_keeps_an_unclosed_placeholder_once() {
    let compiled = compile(
        &std::fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ui-v2/queue.md"),
        )
        .unwrap(),
    );
    let spec = &compiled.block("queue").unwrap().spec;
    let state = eval::defaults(spec);
    let evaluation = eval::evaluate(spec, &state);
    assert_eq!(
        eval::text(spec, "Capacity {capacity}, then {open", &state, &evaluation),
        "Capacity 80 items/s, then {open"
    );
}

#[test]
fn a_closing_fence_at_the_very_end_of_a_reply_is_consumed_but_truncation_still_warns() {
    let record = r#"{"v":2,"op":"create","id":"calc","kind":"tool","title":"Calc","fallback":"Doubles x.","inputs":[{"id":"x","type":"slider","label":"X","min":0,"max":10,"step":1,"default":2}],"nodes":[{"id":"y","label":"Y","expr":{"op":"mul","args":[{"ref":"x"},2]}}]}"#;
    let closed = format!("Result:\n```ycoding-ui\n{record}\n```");
    for text in [closed.clone(), closed.replace('\n', "\r\n")] {
        let whole = compile(&text);
        assert!(whole.issues.is_empty(), "{:?}", whole.issues);
        assert_eq!(whole, compile(&format!("{text}\n")));
        let mut compiler = Compiler::new();
        for byte in text.as_bytes() {
            compiler.push_bytes(std::slice::from_ref(byte));
        }
        assert_eq!(compiler.finish(), whole);
    }
    for truncated in [
        format!("Result:\n```ycoding-ui\n{record}"),
        format!("Result:\n```ycoding-ui\n{record}\n"),
        format!("Result:\n```ycoding-ui\n{record}\n``"),
    ] {
        let issues: Vec<&str> = compile(&truncated)
            .issues
            .iter()
            .map(|issue| issue.code.as_str())
            .collect();
        assert_eq!(issues, ["partial"], "{truncated:?}");
    }
}

#[test]
fn an_update_from_nothing_computes_constant_nodes_and_everything_downstream_of_them() {
    let record = r#"{"v":2,"op":"create","id":"calc","kind":"tool","title":"Calc","fallback":"Scales x.","inputs":[{"id":"x","type":"slider","label":"X","min":0,"max":10,"step":1,"default":2}],"nodes":[{"id":"k","label":"K","round":0,"expr":5},{"id":"z","label":"Z","round":0,"expr":{"op":"add","args":[{"ref":"k"},1]}},{"id":"y","label":"Y","round":0,"expr":{"op":"mul","args":[{"ref":"k"},{"ref":"x"}]}}]}"#;
    let compiled = compile(&format!("```ycoding-ui\n{record}\n```\n"));
    let spec = &compiled.block("calc").unwrap().spec;
    let state = eval::defaults(spec);
    let whole = eval::evaluate(spec, &state);
    for changed in [&[][..], &["x"][..]] {
        let (fresh, _) = eval::update(spec, &state, &eval::Evaluation::new(), changed);
        assert_eq!(fresh, whole, "from nothing after {changed:?}");
    }
    let (kept, recomputed) = eval::update(spec, &state, &whole, &["x"]);
    assert_eq!(kept, whole);
    assert_eq!(recomputed, ["y"]);
}

fn blur_block(node: &str, body: &str) -> Compiled {
    let record = format!(
        r#"{{"v":2,"op":"create","id":"calc","kind":"tool","title":"Calc","fallback":"Blur.","inputs":[{{"id":"x","type":"slider","label":"X","min":0,"max":10,"step":1,"default":2}}],"nodes":[{{"id":"v","label":"V","round":2,"expr":{{"op":"div","args":[{{"op":"sub","args":[{{"ref":"x"}},5]}},4]}}}},{{"id":"flag","label":"Flag","expr":{{"op":"gt","args":[{{"ref":"x"}},5]}}}},{{"id":"bad","label":"Bad","round":2,"expr":{{"op":"div","args":[1,{{"op":"sub","args":[{{"ref":"x"}},{{"ref":"x"}}]}}]}}}}],"views":[{{"id":"b","type":"blur","node":"{node}"{body}}}]}}"#
    );
    compile(&format!("```ycoding-ui\n{record}\n```\n"))
}

#[test]
fn a_blur_view_clamps_its_node_to_the_unit_range_and_describes_itself() {
    let compiled = blur_block("v", "");
    assert!(compiled.issues.is_empty(), "{:?}", compiled.issues);
    let spec = &compiled.block("calc").unwrap().spec;
    let at = |x: f64| {
        let state = eval::set(spec, &eval::defaults(spec), "x", Value::Number(x)).unwrap();
        eval::blur(spec, &eval::evaluate(spec, &state), "b").unwrap()
    };
    assert_eq!(at(2.0).level, Some(0.0));
    assert_eq!(at(5.0).level, Some(0.0));
    assert_eq!(at(7.0).level, Some(0.5));
    assert_eq!(at(10.0).level, Some(1.0));
    assert_eq!(
        at(10.0).alt,
        "Background blur · illustration: 100% of maximum blur strength. Illustration, not a photograph."
    );
    let labelled = blur_block("v", r#","label":"Bokeh sample""#);
    let spec = &labelled.block("calc").unwrap().spec;
    let blur = eval::blur(spec, &eval::evaluate(spec, &eval::defaults(spec)), "b").unwrap();
    assert_eq!(
        blur.alt,
        "Bokeh sample: 0% of maximum blur strength. Illustration, not a photograph."
    );
}

#[test]
fn a_blur_view_reports_an_unavailable_node_without_a_level() {
    let compiled = blur_block("bad", "");
    assert!(compiled.issues.is_empty(), "{:?}", compiled.issues);
    let spec = &compiled.block("calc").unwrap().spec;
    let blur = eval::blur(spec, &eval::evaluate(spec, &eval::defaults(spec)), "b").unwrap();
    assert_eq!(blur.level, None);
    assert_eq!(blur.alt, "Background blur · illustration: unavailable.");
}

#[test]
fn a_blur_view_must_name_a_numeric_node() {
    for (node, code) in [
        ("missing", "reference"),
        ("x", "reference"),
        ("flag", "type"),
    ] {
        let compiled = blur_block(node, "");
        let codes: Vec<&str> = compiled
            .issues
            .iter()
            .map(|issue| issue.code.as_str())
            .collect();
        assert_eq!(codes, [code], "{node}");
    }
}

fn selected_block(selected: &str) -> Compiled {
    let record = format!(
        r#"{{"v":2,"op":"create","id":"pick","kind":"assembly","title":"Pick","fallback":"Two parts.","scene":{{"units":"mm","parts":[{{"id":"a","label":"A","shape":{{"type":"box","size":[1,1,1]}}}},{{"id":"b","label":"B","shape":{{"type":"box","size":[1,1,1]}}}}]}},"views":[{{"id":"model","type":"scene"{selected}}}]}}"#
    );
    compile(&format!("```ycoding-ui\n{record}\n```\n"))
}

#[test]
fn a_view_selection_names_a_scene_part_and_absence_leaves_the_view_unchanged() {
    let named = selected_block(r#","selected":"b""#);
    assert!(named.issues.is_empty(), "{:?}", named.issues);
    assert!(matches!(
        &named.block("pick").unwrap().spec.views[0].body,
        ViewBody::Scene { selected: Some(id), .. } if id == "b"
    ));
    let absent = selected_block("");
    assert!(absent.issues.is_empty(), "{:?}", absent.issues);
    assert!(matches!(
        &absent.block("pick").unwrap().spec.views[0].body,
        ViewBody::Scene { selected: None, .. }
    ));
}

#[test]
fn a_selection_on_a_view_that_is_not_a_scene_is_rejected() {
    let record = r#"{"v":2,"op":"create","id":"pick","kind":"assembly","title":"Pick","fallback":"One part.","scene":{"units":"mm","parts":[{"id":"a","label":"A","shape":{"type":"box","size":[1,1,1]}}]},"views":[{"id":"note","type":"text","template":"Hi","selected":"a"}]}"#;
    let compiled = compile(&format!("```ycoding-ui\n{record}\n```\n"));
    let codes: Vec<&str> = compiled.issues.iter().map(|i| i.code.as_str()).collect();
    assert_eq!(codes, ["malformed"]);
}

#[test]
fn a_view_selection_that_names_no_scene_part_or_a_bad_id_fails_closed() {
    for (selected, code) in [
        (r#","selected":"missing""#, "reference"),
        (r#","selected":"Bad Id""#, "malformed"),
        (r#","selected":7"#, "malformed"),
    ] {
        let compiled = selected_block(selected);
        let codes: Vec<&str> = compiled
            .issues
            .iter()
            .map(|issue| issue.code.as_str())
            .collect();
        assert_eq!(codes, [code], "{selected}");
        assert!(compiled.block("pick").is_none(), "{selected}");
    }
}

const LENS_PROSE: &str = "A 50 mm ƒ/1.8 lens has an iris, a focus ring and a rear group. Open the exploded view and change the aperture stop to watch the depth of field.";
const TIDE_RECORD: &str = r#"{"v":2,"op":"create","id":"tide","kind":"tool","title":"Tide","fallback":"A tide of 2 m.","inputs":[{"id":"h","type":"slider","label":"Height","min":0,"max":4,"step":1,"default":2}],"nodes":[{"id":"m","label":"Metres","unit":"m","round":0,"expr":{"ref":"h"}}],"views":[{"id":"r","type":"values","items":["m"]}]}"#;

#[test]
fn lens_keywords_in_plain_prose_compose_no_block_and_nothing_interactive() {
    let compiled = compile(LENS_PROSE);
    assert!(compiled.blocks.is_empty());
    assert!(compiled.issues.is_empty(), "{:?}", compiled.issues);
    assert_eq!(compiled.segments, [Segment::Text(LENS_PROSE.to_owned())]);
}

#[test]
fn unrelated_typed_data_under_lens_prose_composes_only_the_supplied_block() {
    let compiled = compile(&format!(
        "{LENS_PROSE}\n```ycoding-ui\n{TIDE_RECORD}\n```\n"
    ));
    assert!(compiled.issues.is_empty(), "{:?}", compiled.issues);
    let ids: Vec<&str> = compiled
        .blocks
        .iter()
        .map(|block| block.id.as_str())
        .collect();
    assert_eq!(ids, ["tide"]);
    let spec = &compiled.block("tide").unwrap().spec;
    assert!(spec.scene.is_none());
    assert_eq!(spec.views.len(), 1);
    assert!(matches!(spec.views[0].body, ViewBody::Values { .. }));
    assert_eq!(spec.inputs.len(), 1);
}
