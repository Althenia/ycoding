#[path = "../src/keyboard.rs"]
mod keyboard;
#[path = "../src/slash.rs"]
#[allow(dead_code)]
mod slash;

use keyboard::{
    Binding, Change, Focus, KeyInput, Modifier, Overrides, SHORTCUTS, apply_binding,
    binding_from_event, bindings, desktop_shortcut, is_standard_edit_shortcut, keyboard_actions,
    parse_overrides, plain_shortcut, shortcut_label,
};
use slash::BUILT_IN_SLASH_COMMANDS;

fn key(value: &str) -> KeyInput {
    KeyInput {
        key: value.into(),
        ..KeyInput::default()
    }
}
fn meta(value: &str) -> KeyInput {
    KeyInput {
        meta: true,
        ..key(value)
    }
}
fn ctrl(value: &str) -> KeyInput {
    KeyInput {
        ctrl: true,
        ..key(value)
    }
}
fn bind(key: &str, modifier: Modifier) -> Binding {
    Binding {
        key: key.into(),
        modifier,
    }
}
const PAGE: Focus = Focus {
    editable: false,
    modal: false,
    palette: false,
};
const EDITABLE: Focus = Focus {
    editable: true,
    ..PAGE
};
const PALETTE: Focus = Focus {
    palette: true,
    ..PAGE
};
const MODAL: Focus = Focus {
    modal: true,
    ..PAGE
};
fn applied(value: &Overrides, action: &str, change: Change) -> Overrides {
    apply_binding(value, action, change).unwrap()
}
fn rejection(value: &Overrides, action: &str, change: Change) -> String {
    apply_binding(value, action, change).unwrap_err()
}
fn overrides(entries: &[(&'static str, Option<Binding>)]) -> Overrides {
    entries.iter().cloned().collect()
}

#[test]
fn the_catalog_is_the_palette_plus_every_advertised_slash_command_without_aliases() {
    let ids: Vec<_> = keyboard_actions().iter().map(|action| action.id).collect();
    let mut expected = vec!["palette"];
    expected.extend(BUILT_IN_SLASH_COMMANDS.iter().map(|command| command.name));
    assert_eq!(ids, expected);
    assert_eq!(ids.len(), 71);
    assert_eq!(
        parse_overrides(Some(
            r#"{"companion":{"key":"J","modifier":"primary-shift"}}"#
        )),
        overrides(&[("companion", Some(bind("J", Modifier::PrimaryShift)))])
    );
    for alias in BUILT_IN_SLASH_COMMANDS
        .iter()
        .flat_map(|command| command.aliases)
    {
        assert!(!ids.contains(alias));
    }
    for shortcut in SHORTCUTS {
        assert!(ids.contains(&shortcut.action));
    }
    let actions = keyboard_actions();
    assert_eq!(actions[0].label, "Commands");
    let find = actions.iter().find(|action| action.id == "find").unwrap();
    assert_eq!(find.label, "Find in conversation");
    let help = actions.iter().find(|action| action.id == "help").unwrap();
    assert_eq!(help.label, "Show commands and shortcuts");
}

#[test]
fn default_bindings_match_the_desktop_reference() {
    let labels: Vec<_> = bindings(&Overrides::new())
        .iter()
        .map(|entry| (entry.action, shortcut_label(&entry.binding, false)))
        .collect();
    assert_eq!(
        labels,
        [
            ("palette", "Ctrl+K"),
            ("palette", "Ctrl+P"),
            ("new", "Ctrl+N"),
            ("variants", "Ctrl+T"),
            ("parent", "Ctrl+ArrowUp"),
            ("next-child", "Ctrl+ArrowRight"),
            ("previous-child", "Ctrl+ArrowLeft"),
            ("sidebar", "Ctrl+Shift+B"),
            ("companion", "Ctrl+Shift+J"),
            ("live-control", "Ctrl+Shift+O"),
            ("canvas", "Ctrl+1"),
            ("focus-sheet", "Ctrl+2"),
            ("timeline", "Ctrl+3"),
            ("previous-view", "Ctrl+["),
            ("next-view", "Ctrl+]"),
            ("find", "Ctrl+F"),
            ("settings", "Ctrl+,"),
        ]
        .map(|(action, label)| (action, label.to_owned()))
    );
    let none = Overrides::new();
    for (key, action) in [
        ("1", "canvas"),
        ("2", "focus-sheet"),
        ("3", "timeline"),
        ("[", "previous-view"),
        ("]", "next-view"),
    ] {
        assert_eq!(desktop_shortcut(&meta(key), EDITABLE, &none), Some(action));
    }
    assert_eq!(desktop_shortcut(&meta("k"), PAGE, &none), Some("palette"));
    assert_eq!(
        desktop_shortcut(&meta("K"), EDITABLE, &none),
        Some("palette")
    );
    for focus in [PAGE, EDITABLE, PALETTE] {
        assert_eq!(desktop_shortcut(&meta("p"), focus, &none), Some("palette"));
    }
    assert_eq!(desktop_shortcut(&meta("p"), MODAL, &none), None);
    assert_eq!(desktop_shortcut(&ctrl("p"), PAGE, &none), Some("palette"));
    assert_eq!(desktop_shortcut(&ctrl("p"), EDITABLE, &none), None);
    assert_eq!(desktop_shortcut(&meta("n"), EDITABLE, &none), Some("new"));
    assert_eq!(
        desktop_shortcut(&meta(","), EDITABLE, &none),
        Some("settings")
    );
    assert_eq!(desktop_shortcut(&meta("f"), EDITABLE, &none), Some("find"));
    assert_eq!(desktop_shortcut(&ctrl("t"), PAGE, &none), Some("variants"));
    assert_eq!(desktop_shortcut(&meta("t"), PAGE, &none), None);
    assert_eq!(desktop_shortcut(&ctrl("t"), EDITABLE, &none), None);
    assert_eq!(
        desktop_shortcut(&ctrl("ArrowUp"), PAGE, &none),
        Some("parent")
    );
    assert_eq!(
        desktop_shortcut(&ctrl("ArrowRight"), PAGE, &none),
        Some("next-child")
    );
    assert_eq!(
        desktop_shortcut(&ctrl("ArrowLeft"), PAGE, &none),
        Some("previous-child")
    );
    let sidebar = KeyInput {
        shift: true,
        ..meta("B")
    };
    assert_eq!(desktop_shortcut(&sidebar, PAGE, &none), Some("sidebar"));
    assert_eq!(desktop_shortcut(&sidebar, EDITABLE, &none), None);
    let companion = KeyInput {
        shift: true,
        ..meta("j")
    };
    assert_eq!(desktop_shortcut(&companion, PAGE, &none), Some("companion"));
    assert_eq!(desktop_shortcut(&companion, EDITABLE, &none), None);
    let live_control = KeyInput {
        shift: true,
        ..meta("o")
    };
    assert_eq!(
        desktop_shortcut(&live_control, EDITABLE, &none),
        Some("live-control"),
        "live control opens from the composer"
    );
    assert_eq!(desktop_shortcut(&meta("b"), PAGE, &none), None);
    assert_eq!(desktop_shortcut(&meta("n"), MODAL, &none), None);
    assert_eq!(desktop_shortcut(&meta("k"), MODAL, &none), None);
    let palette_over_modal = Focus {
        modal: true,
        palette: true,
        ..PAGE
    };
    assert_eq!(
        desktop_shortcut(&meta("k"), palette_over_modal, &none),
        Some("palette")
    );
    assert_eq!(desktop_shortcut(&meta("n"), PALETTE, &none), None);
    for blocked in [
        KeyInput {
            repeat: true,
            ..meta("k")
        },
        KeyInput {
            composing: true,
            ..meta("k")
        },
        KeyInput {
            default_prevented: true,
            ..meta("k")
        },
        KeyInput {
            alt: true,
            ..meta("k")
        },
        KeyInput {
            ctrl: true,
            ..meta("k")
        },
        key("k"),
    ] {
        assert_eq!(desktop_shortcut(&blocked, PAGE, &none), None);
    }
}

#[test]
fn a_plain_1_2_3_or_slash_outside_text_runs_the_view_or_composer_command_the_html_preview_binds() {
    for (pressed, action) in [
        ("1", "canvas"),
        ("2", "focus-sheet"),
        ("3", "timeline"),
        ("/", "focus-composer"),
    ] {
        assert_eq!(plain_shortcut(&key(pressed), PAGE, true), Some(action));
    }
    for other in ["0", "4", "k", "?", "Enter", "ArrowLeft"] {
        assert_eq!(plain_shortcut(&key(other), PAGE, true), None);
    }
}

#[test]
fn a_plain_key_never_fires_while_typing_in_a_modal_over_the_palette_or_outside_a_session_page() {
    for pressed in ["1", "2", "3", "/"] {
        assert_eq!(plain_shortcut(&key(pressed), EDITABLE, true), None);
        assert_eq!(plain_shortcut(&key(pressed), MODAL, true), None);
        assert_eq!(plain_shortcut(&key(pressed), PALETTE, true), None);
        assert_eq!(plain_shortcut(&key(pressed), PAGE, false), None);
    }
    let palette_over_modal = Focus {
        modal: true,
        palette: true,
        ..PAGE
    };
    assert_eq!(plain_shortcut(&key("1"), palette_over_modal, true), None);
}

#[test]
fn a_modified_repeated_composing_or_handled_plain_key_is_left_to_its_owner() {
    for event in [
        KeyInput {
            shift: true,
            ..key("1")
        },
        KeyInput {
            alt: true,
            ..key("2")
        },
        KeyInput {
            ctrl: true,
            ..key("3")
        },
        KeyInput {
            meta: true,
            ..key("/")
        },
        KeyInput {
            repeat: true,
            ..key("1")
        },
        KeyInput {
            composing: true,
            ..key("/")
        },
        KeyInput {
            default_prevented: true,
            ..key("2")
        },
    ] {
        assert_eq!(plain_shortcut(&event, PAGE, true), None, "{event:?}");
    }
}

#[test]
fn a_plain_key_leaves_every_existing_chord_and_binding_unchanged() {
    let none = Overrides::new();
    for pressed in ["1", "2", "3", "/"] {
        assert_eq!(desktop_shortcut(&key(pressed), PAGE, &none), None);
    }
    assert_eq!(desktop_shortcut(&meta("1"), PAGE, &none), Some("canvas"));
    assert_eq!(plain_shortcut(&meta("1"), PAGE, true), None);
    assert!(
        bindings(&none)
            .iter()
            .all(|entry| entry.action != "focus-composer")
    );
    assert_eq!(keyboard_actions().len(), 71);
}

#[test]
fn remapping_a_default_action_moves_it_and_keeps_its_context() {
    let value = applied(
        &Overrides::new(),
        "variants",
        Change::Bind(bind("G", Modifier::Control)),
    );
    assert_eq!(desktop_shortcut(&ctrl("g"), PAGE, &value), Some("variants"));
    assert_eq!(desktop_shortcut(&ctrl("t"), PAGE, &value), None);
    assert_eq!(desktop_shortcut(&ctrl("g"), EDITABLE, &value), None);
    assert_eq!(desktop_shortcut(&meta("g"), PAGE, &value), None);
    let find = applied(
        &Overrides::new(),
        "find",
        Change::Bind(bind("G", Modifier::Primary)),
    );
    assert_eq!(desktop_shortcut(&meta("g"), EDITABLE, &find), Some("find"));
    assert_eq!(desktop_shortcut(&ctrl("f"), EDITABLE, &find), None);
}

#[test]
fn any_catalog_command_can_be_bound_and_new_bindings_never_fire_while_typing() {
    let value = applied(
        &Overrides::new(),
        "help",
        Change::Bind(bind("L", Modifier::PrimaryShift)),
    );
    let chord = KeyInput {
        shift: true,
        ..meta("L")
    };
    assert_eq!(desktop_shortcut(&chord, PAGE, &value), Some("help"));
    let control = KeyInput {
        shift: true,
        ..ctrl("L")
    };
    assert_eq!(desktop_shortcut(&control, PAGE, &value), Some("help"));
    assert_eq!(desktop_shortcut(&chord, EDITABLE, &value), None);
    assert_eq!(desktop_shortcut(&meta("l"), PAGE, &value), None);
    assert_eq!(
        shortcut_label(&bind("L", Modifier::PrimaryShift), true),
        "⌘+Shift+L"
    );
    assert_eq!(
        shortcut_label(&bind("G", Modifier::Control), true),
        "Ctrl+G"
    );
}

#[test]
fn a_remapped_palette_keeps_ownership_and_drops_both_default_chords() {
    let value = applied(
        &Overrides::new(),
        "palette",
        Change::Bind(bind("O", Modifier::Primary)),
    );
    let both = Focus {
        modal: true,
        palette: true,
        ..PAGE
    };
    assert_eq!(desktop_shortcut(&meta("o"), both, &value), Some("palette"));
    assert_eq!(
        desktop_shortcut(&ctrl("o"), EDITABLE, &value),
        Some("palette")
    );
    assert_eq!(desktop_shortcut(&meta("k"), PAGE, &value), None);
    assert_eq!(desktop_shortcut(&meta("p"), EDITABLE, &value), None);
    assert_eq!(desktop_shortcut(&ctrl("p"), PAGE, &value), None);
    assert_eq!(desktop_shortcut(&meta("n"), PALETTE, &value), None);
}

#[test]
fn unbinding_removes_the_chord_and_resetting_restores_the_default() {
    let unbound = applied(&Overrides::new(), "find", Change::Unbind);
    assert_eq!(unbound, overrides(&[("find", None)]));
    assert_eq!(desktop_shortcut(&ctrl("f"), PAGE, &unbound), None);
    assert!(
        !bindings(&unbound)
            .iter()
            .any(|entry| entry.action == "find")
    );
    let reset = applied(&unbound, "find", Change::Reset);
    assert_eq!(reset, Overrides::new());
    assert_eq!(desktop_shortcut(&ctrl("f"), PAGE, &reset), Some("find"));
    let reused = applied(&unbound, "help", Change::Bind(bind("F", Modifier::Primary)));
    assert_eq!(desktop_shortcut(&meta("f"), PAGE, &reused), Some("help"));
    assert!(rejection(&reused, "find", Change::Reset).contains("/help"));
}

#[test]
fn invalid_reserved_and_unregistered_bindings_are_rejected_with_a_reason() {
    let none = Overrides::new();
    assert!(
        rejection(
            &none,
            "launch-missiles",
            Change::Bind(bind("L", Modifier::Primary))
        )
        .contains("not a Desktop command")
    );
    assert!(rejection(&none, "__proto__", Change::Unbind).contains("not a Desktop command"));
    for binding in [
        bind("C", Modifier::Primary),
        bind("V", Modifier::Primary),
        bind("X", Modifier::Primary),
        bind("A", Modifier::Primary),
        bind("Z", Modifier::Primary),
        bind("Z", Modifier::PrimaryShift),
        bind("Y", Modifier::Control),
        bind("Y", Modifier::Primary),
        bind("V", Modifier::Control),
    ] {
        assert!(rejection(&none, "help", Change::Bind(binding)).contains("text editing"));
    }
    for letter in ["Q", "W", "H", "M", "N", ","] {
        assert!(
            rejection(&none, "help", Change::Bind(bind(letter, Modifier::Primary)))
                .contains("app menu")
        );
    }
    assert_eq!(
        applied(&none, "new", Change::Bind(bind("N", Modifier::Primary))),
        overrides(&[("new", Some(bind("N", Modifier::Primary)))])
    );
    assert!(
        rejection(
            &none,
            "help",
            Change::Bind(bind("1", Modifier::PrimaryShift))
        )
        .contains("Shift")
    );
    assert!(
        rejection(
            &none,
            "help",
            Change::Bind(bind("Escape", Modifier::Primary))
        )
        .contains("not supported")
    );
    assert!(
        rejection(&none, "help", Change::Bind(bind("k", Modifier::Primary)))
            .contains("not supported")
    );
}

#[test]
fn a_chord_already_in_use_is_reported_instead_of_taken_over() {
    let none = Overrides::new();
    for (binding, owner) in [
        (bind("F", Modifier::Primary), "Find in conversation"),
        (bind("F", Modifier::Control), "Find in conversation"),
        (bind("P", Modifier::Primary), "Commands"),
        (bind("B", Modifier::PrimaryShift), "Toggle Session switcher"),
    ] {
        let error = rejection(&none, "help", Change::Bind(binding));
        assert!(error.contains(owner), "{error}");
    }
    assert_eq!(
        rejection(&none, "help", Change::Bind(bind("F", Modifier::Primary))),
        "This shortcut is already assigned to Find in conversation (/find). Change or unbind it first."
    );
    assert_eq!(
        applied(&none, "help", Change::Bind(bind("B", Modifier::Primary))),
        overrides(&[("help", Some(bind("B", Modifier::Primary)))])
    );
    let first = applied(&none, "help", Change::Bind(bind("L", Modifier::Primary)));
    assert!(
        rejection(&first, "usage", Change::Bind(bind("L", Modifier::Control))).contains("/help")
    );
    assert_eq!(
        applied(&first, "help", Change::Bind(bind("L", Modifier::Primary))),
        first
    );
}

#[test]
fn stored_overrides_parse_safely_and_drop_conflicting_entries() {
    let long = "x".repeat(70_000);
    for raw in [
        None,
        Some(""),
        Some("not json"),
        Some("[]"),
        Some("null"),
        Some("42"),
        Some(r#"{"help":"Ctrl+L"}"#),
        Some(long.as_str()),
    ] {
        assert_eq!(parse_overrides(raw), Overrides::new());
    }
    let parsed = parse_overrides(Some(
        r#"{"__proto__":{"key":"L","modifier":"primary"},"help":{"key":"L","modifier":"primary"},"find":null,"unknown":{"key":"U","modifier":"primary"},"usage":{"key":"C","modifier":"primary"},"sessions":{"key":"S","modifier":"primary","extra":true}}"#,
    ));
    assert_eq!(
        parsed,
        overrides(&[("help", Some(bind("L", Modifier::Primary))), ("find", None)])
    );
    assert_eq!(
        parse_overrides(Some(r#"{"help":{"key":"F","modifier":"primary"}}"#)),
        Overrides::new()
    );
    assert_eq!(
        parse_overrides(Some(
            r#"{"help":{"key":"F","modifier":"primary"},"find":{"key":"G","modifier":"primary"}}"#
        )),
        overrides(&[
            ("help", Some(bind("F", Modifier::Primary))),
            ("find", Some(bind("G", Modifier::Primary)))
        ])
    );
    assert_eq!(
        parse_overrides(Some(
            r#"{"help":{"key":"L","modifier":"primary"},"usage":{"key":"L","modifier":"control"},"sessions":{"key":"S","modifier":"primary"}}"#
        )),
        overrides(&[("sessions", Some(bind("S", Modifier::Primary)))])
    );
    assert_eq!(
        parse_overrides(Some(
            r#"{"palette":{"key":"K","modifier":"primary-shift"},"help":{"key":"K","modifier":"primary"}}"#
        )),
        overrides(&[
            ("palette", Some(bind("K", Modifier::PrimaryShift))),
            ("help", Some(bind("K", Modifier::Primary)))
        ])
    );
    assert_eq!(
        parse_overrides(Some(r#"{"help":{"key":"L","modifier":"alt"}}"#)),
        Overrides::new()
    );
}

#[test]
fn modal_palette_repeat_and_composition_ownership_apply_to_custom_bindings() {
    let value = applied(
        &Overrides::new(),
        "help",
        Change::Bind(bind("L", Modifier::Primary)),
    );
    assert_eq!(desktop_shortcut(&meta("l"), MODAL, &value), None);
    assert_eq!(desktop_shortcut(&meta("l"), PALETTE, &value), None);
    for input in [
        KeyInput {
            repeat: true,
            ..meta("l")
        },
        KeyInput {
            composing: true,
            ..meta("l")
        },
        KeyInput {
            default_prevented: true,
            ..meta("l")
        },
        KeyInput {
            alt: true,
            ..meta("l")
        },
        KeyInput {
            ctrl: true,
            ..meta("l")
        },
    ] {
        assert_eq!(desktop_shortcut(&input, PAGE, &value), None);
    }
}

#[test]
fn captured_key_presses_become_canonical_bindings_for_the_platform() {
    assert_eq!(
        binding_from_event(&meta("k"), true),
        Some(Ok(bind("K", Modifier::Primary)))
    );
    let shifted = KeyInput {
        shift: true,
        ..meta("K")
    };
    assert_eq!(
        binding_from_event(&shifted, true),
        Some(Ok(bind("K", Modifier::PrimaryShift)))
    );
    assert_eq!(
        binding_from_event(&ctrl("t"), true),
        Some(Ok(bind("T", Modifier::Control)))
    );
    assert_eq!(
        binding_from_event(&ctrl("t"), false),
        Some(Ok(bind("T", Modifier::Primary)))
    );
    let control_shift = KeyInput {
        shift: true,
        ..ctrl("T")
    };
    assert_eq!(
        binding_from_event(&control_shift, false),
        Some(Ok(bind("T", Modifier::PrimaryShift)))
    );
    assert_eq!(
        binding_from_event(&ctrl("ArrowUp"), true),
        Some(Ok(bind("ArrowUp", Modifier::Control)))
    );
    assert_eq!(
        binding_from_event(&meta(","), true),
        Some(Ok(bind(",", Modifier::Primary)))
    );
    for modifier in ["Meta", "Control", "Shift", "Alt"] {
        assert_eq!(binding_from_event(&meta(modifier), true), None);
    }
    assert_eq!(
        binding_from_event(&control_shift, true),
        Some(Err("Use ⌘+Shift, or Ctrl without Shift."))
    );
    let option = KeyInput {
        alt: true,
        ..meta("l")
    };
    assert_eq!(
        binding_from_event(&option, true),
        Some(Err("Option shortcuts are not supported."))
    );
    assert_eq!(
        binding_from_event(&option, false),
        Some(Err("Alt shortcuts are not supported."))
    );
    let both = KeyInput {
        ctrl: true,
        ..meta("l")
    };
    assert_eq!(
        binding_from_event(&both, true),
        Some(Err("Use either ⌘ or Ctrl, not both."))
    );
    assert_eq!(
        binding_from_event(&key("l"), true),
        Some(Err("Shortcuts need ⌘ or Ctrl."))
    );
    assert_eq!(
        binding_from_event(&key("l"), false),
        Some(Err("Shortcuts need Ctrl."))
    );
    assert!(matches!(
        binding_from_event(&meta("F5"), true),
        Some(Err(_))
    ));
}

#[test]
fn standard_edit_chords_stay_with_the_text_field() {
    let chord = |key: &str, meta: bool, ctrl: bool, alt: bool, shift: bool| {
        is_standard_edit_shortcut(key, meta, ctrl, alt, shift)
    };
    for key in ["v", "c", "x", "a", "z", "V", "C", "X", "A", "Z"] {
        assert!(chord(key, true, false, false, false));
        assert!(chord(key, false, true, false, false));
    }
    for key in ["z", "Z"] {
        assert!(chord(key, true, false, false, true));
        assert!(chord(key, false, true, false, true));
    }
    assert!(chord("y", false, true, false, false));
    assert!(chord("Y", false, true, false, false));
    assert!(!chord("y", true, false, false, false));
    for key in ["k", "n"] {
        assert!(!chord(key, true, false, false, false));
        assert!(!chord(key, false, true, false, false));
    }
    assert!(!chord("p", false, true, false, false));
    assert!(!chord("c", true, false, false, true));
    assert!(!chord("a", false, true, false, true));
    for key in ["v", "Enter", "Backspace", "ArrowLeft"] {
        assert!(!chord(key, false, false, false, false));
    }
    assert!(!chord("v", true, false, true, false));
    assert!(!chord("c", false, true, true, false));
    assert!(!chord("z", true, false, true, true));
}

#[test]
fn native_key_events_become_reference_key_inputs() {
    use keyboard::event_input;
    const SHIFT: usize = 1 << 17;
    const CONTROL: usize = 1 << 18;
    const OPTION: usize = 1 << 19;
    const COMMAND: usize = 1 << 20;
    let command_k = event_input("k", COMMAND, false, false);
    assert_eq!(command_k, meta("k"));
    assert_eq!(
        desktop_shortcut(&command_k, PAGE, &Overrides::new()),
        Some("palette")
    );
    assert_eq!(event_input("p", CONTROL, false, false), ctrl("p"));
    assert_eq!(
        event_input("\u{f700}", CONTROL | (1 << 23), false, false),
        ctrl("ArrowUp")
    );
    assert_eq!(
        event_input("\u{f701}", CONTROL, false, false).key,
        "ArrowDown"
    );
    assert_eq!(
        event_input("\u{f702}", CONTROL, false, false).key,
        "ArrowLeft"
    );
    assert_eq!(
        event_input("\u{f703}", CONTROL, false, false).key,
        "ArrowRight"
    );
    assert_eq!(event_input("\u{1b}", 0, false, false).key, "Escape");
    assert_eq!(event_input("\r", 0, false, false).key, "Enter");
    assert_eq!(event_input("\t", 0, false, false).key, "Tab");
    assert_eq!(event_input("\u{19}", SHIFT, false, false).key, "Tab");
    let sidebar = event_input("B", COMMAND | SHIFT, false, false);
    assert_eq!(
        sidebar,
        KeyInput {
            shift: true,
            ..meta("B")
        }
    );
    assert_eq!(
        desktop_shortcut(&sidebar, PAGE, &Overrides::new()),
        Some("sidebar")
    );
    let held = event_input("k", COMMAND | OPTION, true, true);
    assert!(held.alt && held.repeat && held.composing);
    assert_eq!(desktop_shortcut(&held, PAGE, &Overrides::new()), None);
}
