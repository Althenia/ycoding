use std::borrow::Cow;
#[cfg(target_os = "macos")]
use std::ffi::c_void;

#[cfg(target_os = "macos")]
use gpui::{Font, FontId, FontStyle, FontWeight, TextSystem};
#[cfg(target_os = "macos")]
use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};

pub const SANS_FAMILY: &str = "Geist";
pub const PIXEL_FAMILY: &str = "Geist Pixel";
pub const MONO_FAMILY: &str = "JetBrains Mono";
pub const BODY_WEIGHT: f32 = 450.0;
pub const SANS_BODY_PS: &str = "Geist-450";
pub const PIXEL_PS: &str = "GeistPixel-Square";
pub const MONO_PS: &str = "JetBrainsMono-Regular";

pub const GEIST_REGULAR: &[u8] = include_bytes!("../../../assets/brand/fonts/Geist-Regular.ttf");
pub const GEIST_450: &[u8] = include_bytes!("../../../assets/brand/fonts/Geist-450.ttf");
pub const GEIST_MEDIUM: &[u8] = include_bytes!("../../../assets/brand/fonts/Geist-Medium.ttf");
pub const GEIST_SEMIBOLD: &[u8] = include_bytes!("../../../assets/brand/fonts/Geist-SemiBold.ttf");
pub const GEIST_BOLD: &[u8] = include_bytes!("../../../assets/brand/fonts/Geist-Bold.ttf");
pub const GEIST_ITALIC: &[u8] = include_bytes!("../../../assets/brand/fonts/Geist-Italic.ttf");
pub const GEIST_BOLD_ITALIC: &[u8] =
    include_bytes!("../../../assets/brand/fonts/Geist-BoldItalic.ttf");
pub const PIXEL: &[u8] = include_bytes!("../../../assets/brand/fonts/GeistPixel-Square.ttf");
pub const JETBRAINS_MONO_REGULAR: &[u8] =
    include_bytes!("../../../assets/brand/fonts/JetBrainsMono-Regular.ttf");
pub const JETBRAINS_MONO_MEDIUM: &[u8] =
    include_bytes!("../../../assets/brand/fonts/JetBrainsMono-Medium.ttf");
pub const JETBRAINS_MONO_SEMIBOLD: &[u8] =
    include_bytes!("../../../assets/brand/fonts/JetBrainsMono-SemiBold.ttf");
pub const JETBRAINS_MONO_BOLD: &[u8] =
    include_bytes!("../../../assets/brand/fonts/JetBrainsMono-Bold.ttf");
pub const JETBRAINS_MONO_ITALIC: &[u8] =
    include_bytes!("../../../assets/brand/fonts/JetBrainsMono-Italic.ttf");
pub const JETBRAINS_MONO_BOLD_ITALIC: &[u8] =
    include_bytes!("../../../assets/brand/fonts/JetBrainsMono-BoldItalic.ttf");

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontAsset {
    pub file: &'static str,
    pub family: &'static str,
    pub postscript_name: &'static str,
    pub weight: f32,
    pub italic: bool,
    pub monospace: bool,
    pub ascender: i16,
    pub descender: i16,
    pub line_gap: i16,
    pub sha256: &'static str,
    pub bytes: &'static [u8],
}

pub const BUNDLED: &[FontAsset] = &[
    FontAsset {
        file: "Geist-Regular.ttf",
        family: SANS_FAMILY,
        postscript_name: "Geist-Regular",
        weight: 400.0,
        italic: false,
        monospace: false,
        ascender: 1005,
        descender: -295,
        line_gap: 0,
        sha256: "5c8968eafb98a4c4f47033daf29e38e284a6f2a82eb017d171ab040fe7c4b615",
        bytes: GEIST_REGULAR,
    },
    FontAsset {
        file: "Geist-450.ttf",
        family: SANS_FAMILY,
        postscript_name: SANS_BODY_PS,
        weight: BODY_WEIGHT,
        italic: false,
        monospace: false,
        ascender: 1005,
        descender: -295,
        line_gap: 0,
        sha256: "6e09ca361480a330e51a9770091aacf4a3087b1c6c504f58db6b126b36e29b87",
        bytes: GEIST_450,
    },
    FontAsset {
        file: "Geist-Medium.ttf",
        family: SANS_FAMILY,
        postscript_name: "Geist-Medium",
        weight: 500.0,
        italic: false,
        monospace: false,
        ascender: 1005,
        descender: -295,
        line_gap: 0,
        sha256: "0090e004725f6f64b841715b4167920580f883fcf9b67fc6d744089103fec101",
        bytes: GEIST_MEDIUM,
    },
    FontAsset {
        file: "Geist-SemiBold.ttf",
        family: SANS_FAMILY,
        postscript_name: "Geist-SemiBold",
        weight: 600.0,
        italic: false,
        monospace: false,
        ascender: 1005,
        descender: -295,
        line_gap: 0,
        sha256: "612ec98df33935354f39e81e54101656961ab6e5549f64b63eb57868ba7bab8d",
        bytes: GEIST_SEMIBOLD,
    },
    FontAsset {
        file: "Geist-Bold.ttf",
        family: SANS_FAMILY,
        postscript_name: "Geist-Bold",
        weight: 700.0,
        italic: false,
        monospace: false,
        ascender: 1005,
        descender: -295,
        line_gap: 0,
        sha256: "e866b423b755233cae8bce6a37519f6fe630be9772fa08fc3114bff15bc8580f",
        bytes: GEIST_BOLD,
    },
    FontAsset {
        file: "Geist-Italic.ttf",
        family: SANS_FAMILY,
        postscript_name: "Geist-Italic",
        weight: 400.0,
        italic: true,
        monospace: false,
        ascender: 1005,
        descender: -295,
        line_gap: 0,
        sha256: "d4b95dddb27051775acefc49a6c25122d748400316b651e3cb85f0afd121a1f8",
        bytes: GEIST_ITALIC,
    },
    FontAsset {
        file: "Geist-BoldItalic.ttf",
        family: SANS_FAMILY,
        postscript_name: "Geist-BoldItalic",
        weight: 700.0,
        italic: true,
        monospace: false,
        ascender: 1005,
        descender: -295,
        line_gap: 0,
        sha256: "d0420f50612a7e8c2b697834555fbd5f92abc6f20b9ba6d96c0ffd5ab23b1a90",
        bytes: GEIST_BOLD_ITALIC,
    },
    FontAsset {
        file: "GeistPixel-Square.ttf",
        family: PIXEL_FAMILY,
        postscript_name: PIXEL_PS,
        weight: 400.0,
        italic: false,
        monospace: false,
        ascender: 1005,
        descender: -295,
        line_gap: 0,
        sha256: "c1fbf7316997c1749857708998958e8ca0343416b3f8d2c7156d634a9520e997",
        bytes: PIXEL,
    },
    FontAsset {
        file: "JetBrainsMono-Regular.ttf",
        family: MONO_FAMILY,
        postscript_name: MONO_PS,
        weight: 400.0,
        italic: false,
        monospace: true,
        ascender: 1020,
        descender: -300,
        line_gap: 0,
        sha256: "a0bf60ef0f83c5ed4d7a75d45838548b1f6873372dfac88f71804491898d138f",
        bytes: JETBRAINS_MONO_REGULAR,
    },
    FontAsset {
        file: "JetBrainsMono-Medium.ttf",
        family: MONO_FAMILY,
        postscript_name: "JetBrainsMono-Medium",
        weight: 500.0,
        italic: false,
        monospace: true,
        ascender: 1020,
        descender: -300,
        line_gap: 0,
        sha256: "31c92d01a8a08528b718a43addf0ad3df0af2ca4b7b3290a452f70f358e14d3d",
        bytes: JETBRAINS_MONO_MEDIUM,
    },
    FontAsset {
        file: "JetBrainsMono-SemiBold.ttf",
        family: MONO_FAMILY,
        postscript_name: "JetBrainsMono-SemiBold",
        weight: 600.0,
        italic: false,
        monospace: true,
        ascender: 1020,
        descender: -300,
        line_gap: 0,
        sha256: "1b3bfa1ed5665a4ce3f9feb68d2d4e40e70bf8b4b7d9a3edd418f321b4e166a0",
        bytes: JETBRAINS_MONO_SEMIBOLD,
    },
    FontAsset {
        file: "JetBrainsMono-Bold.ttf",
        family: MONO_FAMILY,
        postscript_name: "JetBrainsMono-Bold",
        weight: 700.0,
        italic: false,
        monospace: true,
        ascender: 1020,
        descender: -300,
        line_gap: 0,
        sha256: "5590990c82e097397517f275f430af4546e1c45cff408bde4255dad142479dcb",
        bytes: JETBRAINS_MONO_BOLD,
    },
    FontAsset {
        file: "JetBrainsMono-Italic.ttf",
        family: MONO_FAMILY,
        postscript_name: "JetBrainsMono-Italic",
        weight: 400.0,
        italic: true,
        monospace: true,
        ascender: 1020,
        descender: -300,
        line_gap: 0,
        sha256: "9d0a1f7a708e6af183f1193b7e81d40da294f5c67682c085d8401c60aac8ded4",
        bytes: JETBRAINS_MONO_ITALIC,
    },
    FontAsset {
        file: "JetBrainsMono-BoldItalic.ttf",
        family: MONO_FAMILY,
        postscript_name: "JetBrainsMono-BoldItalic",
        weight: 700.0,
        italic: true,
        monospace: true,
        ascender: 1020,
        descender: -300,
        line_gap: 0,
        sha256: "4039d5ce0ed225bf9c8b2c8c6436290ae2f356b7e90d70fa666227238324aa3b",
        bytes: JETBRAINS_MONO_BOLD_ITALIC,
    },
];

pub fn appkit_interface_asset() -> &'static FontAsset {
    &BUNDLED[1]
}

pub fn appkit_mono_asset() -> &'static FontAsset {
    &BUNDLED[8]
}

pub fn expected_ct_weight(css_weight: f32) -> f64 {
    match css_weight.round() as u16 {
        400 => 0.0,
        450 => 0.1,
        500 => 0.2,
        600 => 0.3,
        700 => 0.4,
        other => (f64::from(other) - 400.0) / 500.0,
    }
}

pub fn font_data() -> Vec<Cow<'static, [u8]>> {
    BUNDLED
        .iter()
        .map(|asset| Cow::Borrowed(asset.bytes))
        .collect()
}

#[cfg(target_os = "macos")]
pub fn body_weight() -> FontWeight {
    FontWeight(BODY_WEIGHT)
}

#[cfg(target_os = "macos")]
pub fn sans_font(weight: f32, italic: bool) -> Font {
    Font {
        weight: FontWeight(weight),
        style: if italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
        ..gpui::font(SANS_FAMILY)
    }
}

#[cfg(target_os = "macos")]
pub fn pixel_font(weight: f32) -> Font {
    Font {
        weight: FontWeight(weight),
        style: FontStyle::Normal,
        ..gpui::font(PIXEL_FAMILY)
    }
}

#[cfg(target_os = "macos")]
pub fn mono_font(weight: f32, italic: bool) -> Font {
    Font {
        weight: FontWeight(weight),
        style: if italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
        ..gpui::font(MONO_FAMILY)
    }
}

#[cfg(target_os = "macos")]
pub fn verify_resolved(
    text_system: &TextSystem,
    font: &Font,
    expected_family: &str,
) -> Result<FontId, String> {
    let id = text_system.resolve_font(font);
    let resolved = text_system.get_font_for_id(id).ok_or_else(|| {
        format!(
            "Font {expected_family} {:?} resolved without metadata",
            font.weight
        )
    })?;
    if resolved.family.as_ref() != expected_family {
        return Err(format!(
            "Font {expected_family} {:?} {:?} fell back to {}",
            font.weight, font.style, resolved.family
        ));
    }
    Ok(id)
}

#[cfg(target_os = "macos")]
pub fn register(text_system: &TextSystem) -> Result<(), String> {
    text_system
        .add_fonts(font_data())
        .map_err(|error| format!("Cannot register bundled fonts: {error}"))?;
    verify_registered(text_system)
}

#[cfg(target_os = "macos")]
pub fn verify_registered(text_system: &TextSystem) -> Result<(), String> {
    let mut geist_ids = Vec::new();
    let mut mono_ids = Vec::new();
    for asset in BUNDLED {
        let query = Font {
            weight: FontWeight(asset.weight),
            style: if asset.italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            },
            ..gpui::font(asset.family)
        };
        let id = verify_resolved(text_system, &query, asset.family)?;
        if asset.family == SANS_FAMILY && !asset.italic {
            geist_ids.push((asset.weight, id));
        } else if asset.family == MONO_FAMILY && !asset.italic {
            mono_ids.push((asset.weight, id));
        }
    }
    for (family, ids) in [(SANS_FAMILY, &geist_ids), (MONO_FAMILY, &mono_ids)] {
        for index in 0..ids.len() {
            for next in index + 1..ids.len() {
                if ids[index].1 == ids[next].1 {
                    return Err(format!(
                        "{family} weight {} collapsed onto weight {}",
                        ids[next].0, ids[index].0
                    ));
                }
            }
        }
    }
    let geist_italic = verify_resolved(text_system, &sans_font(400.0, true), SANS_FAMILY)?;
    let geist_bold_italic = verify_resolved(text_system, &sans_font(700.0, true), SANS_FAMILY)?;
    if geist_italic == geist_bold_italic {
        return Err(format!("{SANS_FAMILY} italic 400 and 700 collapsed"));
    }
    let mono_italic = verify_resolved(text_system, &mono_font(400.0, true), MONO_FAMILY)?;
    let mono_bold_italic = verify_resolved(text_system, &mono_font(700.0, true), MONO_FAMILY)?;
    if mono_italic == mono_bold_italic {
        return Err(format!("{MONO_FAMILY} italic 400 and 700 collapsed"));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(value: *const c_void);
    fn CFNumberGetValue(number: *const c_void, kind: isize, out: *mut c_void) -> u8;
    fn CFDictionaryGetValue(dict: *const c_void, key: *const c_void) -> *const c_void;
}

#[cfg(target_os = "macos")]
#[link(name = "CoreText", kind = "framework")]
unsafe extern "C" {
    static kCTFontWeightTrait: *const c_void;
    static kCTFontSymbolicTrait: *const c_void;
    fn CTFontManagerCreateFontDescriptorFromData(data: *mut AnyObject) -> *mut AnyObject;
    fn CTFontCreateWithFontDescriptor(
        descriptor: *const AnyObject,
        size: f64,
        matrix: *const c_void,
    ) -> *mut AnyObject;
    fn CTFontCopyPostScriptName(font: *const AnyObject) -> *mut AnyObject;
    fn CTFontCopyFamilyName(font: *const AnyObject) -> *mut AnyObject;
    fn CTFontCopyTraits(font: *const AnyObject) -> *const c_void;
}

#[cfg(target_os = "macos")]
const CF_NUMBER_FLOAT64: isize = 6;
#[cfg(target_os = "macos")]
const CF_NUMBER_SINT32: isize = 3;
#[cfg(target_os = "macos")]
const CT_FONT_ITALIC_TRAIT: u32 = 1 << 0;
#[cfg(target_os = "macos")]
const CT_FONT_MONO_SPACE_TRAIT: u32 = 1 << 10;

#[cfg(target_os = "macos")]
fn cf_string_to_rust(value: &AnyObject) -> String {
    let utf8: *const std::ffi::c_char = unsafe { msg_send![value, UTF8String] };
    if utf8.is_null() {
        return String::new();
    }
    unsafe {
        std::ffi::CStr::from_ptr(utf8)
            .to_string_lossy()
            .into_owned()
    }
}

#[cfg(target_os = "macos")]
fn ct_font_postscript_name(font: &AnyObject) -> String {
    let name = unsafe { Retained::from_raw(CTFontCopyPostScriptName(font)) };
    name.map_or_else(String::new, |value| cf_string_to_rust(&value))
}

#[cfg(target_os = "macos")]
fn ct_font_weight_trait(font: &AnyObject) -> Option<f64> {
    unsafe {
        let traits = CTFontCopyTraits(font);
        if traits.is_null() {
            return None;
        }
        let number = CFDictionaryGetValue(traits, kCTFontWeightTrait);
        let mut weight = 0.0_f64;
        let ok = !number.is_null()
            && CFNumberGetValue(number, CF_NUMBER_FLOAT64, (&mut weight as *mut f64).cast()) != 0;
        CFRelease(traits);
        ok.then_some(weight)
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn verify_appkit_font(font: &AnyObject, asset: &FontAsset) -> Result<(), String> {
    let ps = ct_font_postscript_name(font);
    if ps != asset.postscript_name {
        return Err(format!(
            "Expected PostScript font {}, got {ps}",
            asset.postscript_name
        ));
    }
    let family = unsafe { Retained::from_raw(CTFontCopyFamilyName(font)) }
        .map_or_else(String::new, |value| cf_string_to_rust(&value));
    if family != asset.family {
        return Err(format!(
            "Expected font family {} for {}, got {family}",
            asset.family, asset.postscript_name
        ));
    }
    let weight = ct_font_weight_trait(font)
        .ok_or_else(|| format!("Missing weight trait on {}", asset.postscript_name))?;
    let expected = expected_ct_weight(asset.weight);
    if (weight - expected).abs() > 0.02 {
        return Err(format!(
            "Expected weight trait {expected:.2} for {}, got {weight:.4}",
            asset.postscript_name
        ));
    }
    unsafe {
        let traits = CTFontCopyTraits(font);
        if traits.is_null() {
            return Err(format!(
                "Missing traits dictionary on {}",
                asset.postscript_name
            ));
        }
        let number = CFDictionaryGetValue(traits, kCTFontSymbolicTrait);
        let mut symbolic = 0_i32;
        let ok = !number.is_null()
            && CFNumberGetValue(number, CF_NUMBER_SINT32, (&mut symbolic as *mut i32).cast()) != 0;
        CFRelease(traits);
        if !ok {
            return Err(format!(
                "Missing symbolic traits on {}",
                asset.postscript_name
            ));
        }
        let is_italic = (symbolic as u32 & CT_FONT_ITALIC_TRAIT) != 0;
        if is_italic != asset.italic {
            return Err(format!(
                "Expected italic={} for {}, got {is_italic}",
                asset.italic, asset.postscript_name
            ));
        }
        let is_mono = (symbolic as u32 & CT_FONT_MONO_SPACE_TRAIT) != 0;
        if is_mono != asset.monospace {
            return Err(format!(
                "Expected monospace={} for {}, got {is_mono}",
                asset.monospace, asset.postscript_name
            ));
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn load_appkit_font(asset: &FontAsset, size: f64) -> Result<Retained<AnyObject>, String> {
    unsafe {
        let data: *mut AnyObject = msg_send![
            class!(NSData),
            dataWithBytes: asset.bytes.as_ptr().cast::<c_void>(),
            length: asset.bytes.len()
        ];
        if data.is_null() {
            return Err(format!("Cannot wrap bytes for {}", asset.file));
        }
        let descriptor = Retained::from_raw(CTFontManagerCreateFontDescriptorFromData(data))
            .ok_or_else(|| format!("Cannot read font descriptor for {}", asset.file))?;
        let font = Retained::from_raw(CTFontCreateWithFontDescriptor(
            &*descriptor,
            size,
            std::ptr::null(),
        ))
        .ok_or_else(|| format!("Cannot create CoreText font for {}", asset.file))?;
        verify_appkit_font(&font, asset)?;
        Ok(font)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    fn be_u16(bytes: &[u8], offset: usize) -> u16 {
        u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
    }

    fn be_i16(bytes: &[u8], offset: usize) -> i16 {
        i16::from_be_bytes([bytes[offset], bytes[offset + 1]])
    }

    fn be_u32(bytes: &[u8], offset: usize) -> u32 {
        u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ])
    }

    fn sfnt_tables(bytes: &[u8]) -> BTreeMap<[u8; 4], (usize, usize)> {
        assert_eq!(&bytes[0..4], &[0, 1, 0, 0], "expected TrueType SFNT header");
        let count = usize::from(be_u16(bytes, 4));
        let mut tables = BTreeMap::new();
        for index in 0..count {
            let entry = 12 + index * 16;
            let tag: [u8; 4] = bytes[entry..entry + 4].try_into().unwrap();
            let offset = be_u32(bytes, entry + 8) as usize;
            let length = be_u32(bytes, entry + 12) as usize;
            assert!(offset + length <= bytes.len());
            tables.insert(tag, (offset, length));
        }
        tables
    }

    fn name_record(
        bytes: &[u8],
        tables: &BTreeMap<[u8; 4], (usize, usize)>,
        target_id: u16,
    ) -> Option<String> {
        let (offset, _) = *tables.get(b"name")?;
        let count = usize::from(be_u16(bytes, offset + 2));
        let storage = offset + usize::from(be_u16(bytes, offset + 4));
        for index in 0..count {
            let rec = offset + 6 + index * 12;
            let platform = be_u16(bytes, rec);
            let name_id = be_u16(bytes, rec + 6);
            if platform == 3 && name_id == target_id {
                let len = usize::from(be_u16(bytes, rec + 8));
                let start = storage + usize::from(be_u16(bytes, rec + 10));
                let units: Vec<u16> = bytes[start..start + len]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(u16::from_be_bytes)
                    .collect();
                return Some(String::from_utf16_lossy(&units));
            }
        }
        None
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        ring::digest::digest(&ring::digest::SHA256, bytes)
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    #[test]
    fn bundled_fonts_match_provenance_sha256_metrics_and_names() {
        assert_eq!(BUNDLED.len(), 14);
        let mut postscript_names = BTreeSet::new();
        for asset in BUNDLED {
            assert_eq!(sha256_hex(asset.bytes), asset.sha256, "{}", asset.file);
            assert!(
                postscript_names.insert(asset.postscript_name),
                "duplicate PostScript name {}",
                asset.postscript_name
            );
            let tables = sfnt_tables(asset.bytes);
            let (os2, _) = tables[b"OS/2"];
            assert_eq!(
                f32::from(be_u16(asset.bytes, os2 + 4)),
                asset.weight,
                "{} usWeightClass",
                asset.file
            );
            let (hhea, _) = tables[b"hhea"];
            assert_eq!(
                be_i16(asset.bytes, hhea + 4),
                asset.ascender,
                "{} asc",
                asset.file
            );
            assert_eq!(
                be_i16(asset.bytes, hhea + 6),
                asset.descender,
                "{} desc",
                asset.file
            );
            assert_eq!(
                be_i16(asset.bytes, hhea + 8),
                asset.line_gap,
                "{} gap",
                asset.file
            );
            let family = name_record(asset.bytes, &tables, 16)
                .or_else(|| name_record(asset.bytes, &tables, 1))
                .expect("family name");
            assert_eq!(family, asset.family, "{} family", asset.file);
            let ps = name_record(asset.bytes, &tables, 6).expect("PostScript name");
            assert_eq!(ps, asset.postscript_name, "{} PostScript name", asset.file);
            assert!(
                !tables.contains_key(b"fvar"),
                "{} must be static TTF",
                asset.file
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn core_text_loads_all_bundled_fonts_with_exact_traits_and_no_fallback() {
        for asset in BUNDLED {
            let loaded = load_appkit_font(asset, 16.0).unwrap_or_else(|error| panic!("{error}"));
            assert_eq!(ct_font_postscript_name(&loaded), asset.postscript_name);
        }
        let reg = load_appkit_font(&BUNDLED[0], 16.0).unwrap();
        let w450 = load_appkit_font(appkit_interface_asset(), 16.0).unwrap();
        let med = load_appkit_font(&BUNDLED[2], 16.0).unwrap();
        let wr = ct_font_weight_trait(&reg).unwrap();
        let wb = ct_font_weight_trait(&w450).unwrap();
        let wm = ct_font_weight_trait(&med).unwrap();
        assert!(wr < wb && wb < wm, "expected {wr} < {wb} < {wm}");
        assert!(
            (wb - 0.1).abs() < 0.01,
            "expected Geist-450 trait +0.10, got {wb}"
        );
        let wrong_expectation = verify_appkit_font(&w450, &BUNDLED[0]);
        assert!(wrong_expectation.is_err());
    }
}
