use crate::{
    resources::attachment_store,
    tools::{builtin::filesystem, registry::Failure},
};
use ::image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::{io::Cursor, path::Path};
use ycoding_schema::{JsonObject, JsonValue};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Provider {
    GptImage,
    NanoBanana,
}

impl Provider {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::GptImage => "gpt_image",
            Self::NanoBanana => "nano_banana",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operation {
    Generate,
    Edit,
    Save,
}

impl Operation {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Generate => "generate",
            Self::Edit => "edit",
            Self::Save => "save",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Background {
    Opaque,
    Transparent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Role {
    Target,
    Reference,
}

#[derive(Clone)]
pub(super) struct Reference {
    pub(super) role: Role,
    pub(super) path: Option<String>,
    pub(super) attachment_uri: Option<String>,
}

#[derive(Clone)]
pub(super) struct Request {
    pub(super) operation: Operation,
    pub(super) prompt: String,
    pub(super) provider: Option<Provider>,
    pub(super) references: Vec<Reference>,
    pub(super) background: Option<Background>,
    pub(super) save_path: Option<String>,
}

fn fields<'a>(input: &'a JsonValue, allowed: &[&str]) -> Result<&'a JsonObject, Failure> {
    let object = filesystem::object(input)?;
    if object
        .iter()
        .any(|(key, _)| !key.as_str().is_some_and(|name| allowed.contains(&name)))
    {
        return Err(Failure::message("Unsupported image_gen input field"));
    }
    Ok(object)
}

fn text<'a>(fields: &'a JsonObject, key: &str) -> Result<Option<&'a str>, Failure> {
    match fields.get(&key.into()) {
        None => Ok(None),
        Some(JsonValue::String(value)) => value
            .as_str()
            .map(Some)
            .ok_or_else(|| Failure::message(format!("Expected valid UTF-8 for {key}"))),
        _ => Err(Failure::message(format!("Expected a string for {key}"))),
    }
}

fn local_path(value: &str) -> Result<String, Failure> {
    let path = Path::new(value);
    if value.trim().is_empty()
        || value.contains(['\0', '\n', '\r'])
        || value.contains("://")
        || value.starts_with("//")
        || value.starts_with(r"\\")
        || value.split(['/', '\\']).any(|part| part == "..")
        || path.file_name().is_none()
        || (!path.is_absolute() && url::Url::parse(value).is_ok())
    {
        return Err(Failure::message(
            "Expected a local image path without traversal or a URL",
        ));
    }
    Ok(value.to_owned())
}

fn reference(input: &JsonValue) -> Result<Reference, Failure> {
    let fields = fields(input, &["role", "path", "attachmentURI"])?;
    let role = match text(fields, "role")? {
        Some("target") => Role::Target,
        Some("reference") => Role::Reference,
        _ => {
            return Err(Failure::message(
                "Each image role must be target or reference",
            ));
        }
    };
    let path = text(fields, "path")?;
    let attachment_uri = text(fields, "attachmentURI")?;
    if path.is_some() == attachment_uri.is_some() {
        return Err(Failure::message(
            "Choose exactly one path or attachmentURI for each image",
        ));
    }
    if attachment_uri.is_some_and(|uri| attachment_store::managed_digest(uri).is_none()) {
        return Err(Failure::message("Expected a managed image attachmentURI"));
    }
    Ok(Reference {
        role,
        path: path.map(local_path).transpose()?,
        attachment_uri: attachment_uri.map(str::to_owned),
    })
}

pub(super) fn decode(input: &JsonValue) -> Result<Request, Failure> {
    let fields = fields(
        input,
        &[
            "operation",
            "prompt",
            "provider",
            "references",
            "background",
            "savePath",
        ],
    )?;
    let operation = match text(fields, "operation")? {
        Some("generate") => Operation::Generate,
        Some("edit") => Operation::Edit,
        Some("save") => Operation::Save,
        _ => {
            return Err(Failure::message(
                "Image operation must be generate, edit or save",
            ));
        }
    };
    let provider = match text(fields, "provider")? {
        None => None,
        Some("gpt_image") => Some(Provider::GptImage),
        Some("nano_banana") => Some(Provider::NanoBanana),
        _ => {
            return Err(Failure::message(
                "Image provider must be gpt_image or nano_banana",
            ));
        }
    };
    let background = match text(fields, "background")? {
        None => None,
        Some("transparent") => Some(Background::Transparent),
        Some("opaque") => Some(Background::Opaque),
        _ => {
            return Err(Failure::message(
                "Image background must be opaque or transparent",
            ));
        }
    };
    if background.is_some() && provider == Some(Provider::NanoBanana) {
        return Err(Failure::message(
            "Only GPT Image supports an enforced background",
        ));
    }
    let save_path = text(fields, "savePath")?.map(local_path).transpose()?;
    let references = match fields.get(&"references".into()) {
        None => Vec::new(),
        Some(JsonValue::Array(items)) if items.len() <= 5 => {
            items.iter().map(reference).collect::<Result<Vec<_>, _>>()?
        }
        _ => {
            return Err(Failure::message(
                "Expected an array of at most 5 image references",
            ));
        }
    };
    let prompt = text(fields, "prompt")?.map(str::trim);
    let prompt = if operation == Operation::Save {
        if save_path.is_none()
            || prompt.is_some()
            || provider.is_some()
            || background.is_some()
            || !matches!(
                references.as_slice(),
                [Reference {
                    role: Role::Target,
                    attachment_uri: Some(_),
                    ..
                }]
            )
        {
            return Err(Failure::message(
                "Save requires only savePath and one target attachmentURI",
            ));
        }
        ""
    } else {
        let targets = references
            .iter()
            .filter(|item| item.role == Role::Target)
            .count();
        if targets != usize::from(operation == Operation::Edit) {
            return Err(Failure::message(
                "Edit requires exactly one target; generate accepts none",
            ));
        }
        let prompt = prompt.unwrap_or_default();
        if prompt.is_empty() || prompt.contains('\0') || prompt.len() > 16 * 1024 {
            return Err(Failure::message(
                "Expected a nonempty image prompt of at most 16 KiB",
            ));
        }
        prompt
    };
    Ok(Request {
        operation,
        prompt: prompt.to_owned(),
        provider,
        references,
        background,
        save_path,
    })
}

pub(super) fn select(
    request: &Request,
    origins: &[Option<Provider>],
    session: Option<Provider>,
    gpt: bool,
    nano: bool,
) -> Result<Option<Provider>, Failure> {
    if request.operation == Operation::Save {
        return Err(Failure::message(
            "Saving an attachment does not call an image provider",
        ));
    }
    if origins.len() != request.references.len() {
        return Err(Failure::message("Image reference origins are incomplete"));
    }
    let eligible = |provider: &Provider| match provider {
        Provider::GptImage => gpt,
        Provider::NanoBanana => nano,
    };
    let target = request
        .references
        .iter()
        .zip(origins)
        .find(|(item, _)| item.role == Role::Target)
        .and_then(|(_, origin)| *origin);
    let selected = match request
        .provider
        .or(target)
        .or_else(|| session.filter(eligible))
    {
        Some(provider) if !eligible(&provider) => {
            return Err(Failure::message(
                "The requested image subscription is unavailable",
            ));
        }
        Some(provider) => provider,
        None => match (gpt, nano) {
            (false, false) => {
                return Err(Failure::message(
                    "No eligible image subscription is available",
                ));
            }
            (true, true) if request.background.is_none() => return Ok(None),
            (true, _) => Provider::GptImage,
            (false, true) => Provider::NanoBanana,
        },
    };
    if request.background.is_some() && selected == Provider::NanoBanana {
        return Err(Failure::message(
            "Only GPT Image supports an enforced background",
        ));
    }
    if request.provider.is_none() && origins.iter().flatten().any(|origin| *origin != selected) {
        return Err(Failure::message(
            "Choose the image provider explicitly to transfer an earlier image across providers",
        ));
    }
    Ok(Some(selected))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::tools::builtin) struct Picture {
    pub(in crate::tools::builtin) mime: &'static str,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) transparent: bool,
}

fn transparency<T: PartialEq + Default>(
    alpha: impl Iterator<Item = T>,
    opaque: T,
) -> Result<bool, Failure> {
    let mut visible = false;
    let mut nonopaque = false;
    for value in alpha {
        visible |= value != T::default();
        nonopaque |= value != opaque;
        if visible && nonopaque {
            return Ok(true);
        }
    }
    if !visible {
        return Err(Failure::message("Image has no visible pixels"));
    }
    Ok(false)
}

pub(in crate::tools::builtin) fn inspect(
    bytes: &[u8],
    declared: Option<&str>,
    require_transparent: bool,
) -> Result<Picture, Failure> {
    const MAX_SIDE: u32 = 8192;
    const MAX_PIXELS: u64 = 4096 * 4096;
    if bytes.len() > attachment_store::MAX_BYTES {
        return Err(Failure::message("Image exceeds 20 MiB"));
    }
    let Ok(format @ (ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)) =
        ::image::guess_format(bytes)
    else {
        return Err(Failure::message("Expected a PNG, JPEG or WebP image"));
    };
    let mime = format.to_mime_type();
    if declared.is_some_and(|value| value != mime) {
        return Err(Failure::message("Image MIME type does not match its bytes"));
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_PIXELS * 8);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits.clone());
    let invalid = |_| Failure::message("Image is corrupt or exceeds decoding limits");
    let mut decoder = reader.into_decoder().map_err(invalid)?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(Failure::message(
            "Invalid image dimensions or too many pixels",
        ));
    }
    limits.reserve(decoder.total_bytes()).map_err(invalid)?;
    decoder.set_limits(limits).map_err(invalid)?;
    let decoded = DynamicImage::from_decoder(decoder).map_err(invalid)?;
    let transparent = match decoded {
        DynamicImage::ImageRgba8(image) => transparency(image.pixels().map(|p| p[3]), u8::MAX)?,
        DynamicImage::ImageLumaA8(image) => transparency(image.pixels().map(|p| p[1]), u8::MAX)?,
        DynamicImage::ImageRgba16(image) => transparency(image.pixels().map(|p| p[3]), u16::MAX)?,
        DynamicImage::ImageLumaA16(image) => transparency(image.pixels().map(|p| p[1]), u16::MAX)?,
        _ => false,
    };
    if require_transparent && !transparent {
        return Err(Failure::message(
            "The image lacks the requested transparency",
        ));
    }
    Ok(Picture {
        mime,
        width,
        height,
        transparent,
    })
}
