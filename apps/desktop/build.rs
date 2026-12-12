use std::{env, fs, path::PathBuf};

fn main() {
    let design_path = "DESIGN.md";
    println!("cargo:rerun-if-changed={design_path}");
    let design = fs::read_to_string(design_path).expect("Desktop DESIGN.md is required");
    let front_matter = design
        .split("---")
        .nth(1)
        .expect("Desktop design front matter");
    let themes = [
        ("LIGHT", Some("light")),
        ("DARK", None),
        ("ONEDARK_LIGHT", Some("onedark-light")),
        ("ONEDARK_DARK", Some("onedark-dark")),
        ("ONEDARK_PRO", Some("onedark-pro-dark")),
        ("HIGH_CONTRAST_LIGHT", Some("high-contrast-light")),
        ("HIGH_CONTRAST_DARK", Some("high-contrast-dark")),
    ];
    let mut output = String::new();
    use std::fmt::Write as _;
    let default_colors = front_matter
        .split_once("colors:\n")
        .expect("default dark colors")
        .1;
    for (name, heading) in themes {
        let (colors, indentation) = if let Some(heading) = heading {
            let section = format!("\n  {heading}:\n    colors:\n");
            (
                front_matter
                    .split_once(&section)
                    .expect("named theme colors")
                    .1,
                "      ",
            )
        } else {
            (default_colors, "  ")
        };
        writeln!(output, "const {name}: ShellPalette = ShellPalette {{").unwrap();
        for (field, role) in [
            ("chrome", "plane-chrome"),
            ("canvas", "plane-canvas"),
            ("raised", "plane-raised"),
            ("terminal", "terminal-bg"),
            ("ink", "ink"),
            ("divider", "line-divider"),
            ("field_edge", "line-field"),
            ("subtle", "line-subtle"),
            ("secondary_ink", "ink-secondary"),
            ("hover", "plane-hover"),
            ("current", "green-tonal"),
            ("current_ink", "green-ink"),
            ("focus", "focus"),
            ("green_graphic", "green-graphic"),
            ("amber_graphic", "amber-graphic"),
            ("coral_graphic", "coral-graphic"),
            ("sky_graphic", "sky-graphic"),
            ("teal_graphic", "teal-graphic"),
            ("violet_graphic", "violet-graphic"),
            ("code_comment", "code-comment"),
            ("code_type", "code-type"),
            ("code_meta", "code-meta"),
            ("code_keyword", "code-keyword"),
            ("code_function", "code-function"),
            ("code_number", "code-number"),
            ("code_property", "code-property"),
            ("code_string", "code-string"),
        ] {
            let read = |colors: &str, indentation: &str| -> Option<String> {
                let prefix = format!("{indentation}{role}: \"#");
                colors
                    .lines()
                    .take_while(|line| line.starts_with(indentation))
                    .find_map(|line| Some(line.strip_prefix(&prefix)?.strip_suffix('"')?.into()))
            };
            let hex = read(colors, indentation)
                .or_else(|| match role {
                    "terminal-bg" => read(default_colors, "  "),
                    role if role.starts_with("code-") && name.ends_with("LIGHT") => {
                        let light = front_matter.split_once("\n  light:\n    colors:\n")?.1;
                        read(light, "      ")
                    }
                    role if role.starts_with("code-") => read(default_colors, "  "),
                    _ => None,
                })
                .filter(|value| {
                    value.len() == 6 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
                .unwrap_or_else(|| panic!("Desktop {name} theme lacks valid {role}"));
            writeln!(output, "    {field}: 0x{hex},").unwrap();
        }
        let read_rgba = |colors: &str, indentation: &str| -> Option<u32> {
            let prefix = format!("{indentation}selection: \"rgba(");
            let raw = colors
                .lines()
                .take_while(|line| line.starts_with(indentation))
                .find_map(|line| line.strip_prefix(&prefix)?.strip_suffix(")\""))?;
            let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
            if parts.len() != 4 {
                return None;
            }
            let r: u8 = parts[0].parse().ok()?;
            let g: u8 = parts[1].parse().ok()?;
            let b: u8 = parts[2].parse().ok()?;
            let a_f: f32 = parts[3].parse().ok()?;
            if !(0.0..=1.0).contains(&a_f) {
                return None;
            }
            let a = (a_f * 255.0).round().clamp(0.0, 255.0) as u8;
            Some(((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (a as u32))
        };
        let selection = read_rgba(colors, indentation)
            .unwrap_or_else(|| panic!("Desktop {name} theme lacks valid selection rgba"));
        writeln!(output, "    selection: 0x{selection:08x},").unwrap();
        writeln!(output, "}};").unwrap();
    }
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    fs::write(out_dir.join("shell_palette.rs"), output).expect("write native shell palette");
}
