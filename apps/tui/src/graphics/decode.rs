use std::borrow::Cow;
use std::fmt;
use std::io::Cursor;
use std::sync::Arc;

use ::image::codecs::gif::GifDecoder;
use ::image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use ::image::imageops::{self, FilterType};
use ::image::{
    AnimationDecoder, ExtendedColorType, ImageDecoder, ImageEncoder, ImageError, ImageFormat,
    ImageReader, Rgba, RgbaImage,
};

pub(crate) const MIB: u64 = 1024 * 1024;

pub(crate) const DEFAULT_CELL: (u16, u16) = (10, 20);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Format {
    Png,
    Jpeg,
    WebP,
    Gif,
}

impl Format {
    fn image(self) -> ImageFormat {
        match self {
            Self::Png => ImageFormat::Png,
            Self::Jpeg => ImageFormat::Jpeg,
            Self::WebP => ImageFormat::WebP,
            Self::Gif => ImageFormat::Gif,
        }
    }
}

pub(crate) fn sniff(bytes: &[u8]) -> Option<Format> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(Format::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(Format::Jpeg)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(Format::Gif)
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some(Format::WebP)
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Limits {
    pub(crate) encoded: u64,
    pub(crate) side: u32,
    pub(crate) decoded: u64,
    pub(crate) frames: u32,
    pub(crate) frames_bytes: u64,
}

impl Limits {
    pub(crate) const DEFAULT: Limits = Limits {
        encoded: 20 * MIB,
        side: 8192,
        decoded: 64 * MIB,
        frames: 120,
        frames_bytes: 64 * MIB,
    };

    fn image(&self) -> ::image::Limits {
        let mut limits = ::image::Limits::default();
        limits.max_image_width = Some(self.side);
        limits.max_image_height = Some(self.side);
        limits.max_alloc = Some(self.decoded.saturating_mul(2));
        limits
    }

    fn header(&self) -> ::image::Limits {
        let mut limits = ::image::Limits::default();
        limits.max_alloc = Some(self.encoded.saturating_mul(2));
        limits
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    Unsupported,
    EncodedTooLarge { bytes: u64, limit: u64 },
    DimensionsTooLarge { width: u32, height: u32, limit: u32 },
    DimensionsZero,
    DecodedTooLarge { limit: u64 },
    TooManyFrames { limit: u32 },
    Corrupt,
    Exhausted,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Unsupported => f.write_str("Unsupported image format"),
            Self::EncodedTooLarge { bytes, limit } => write!(
                f,
                "Image file too large ({} MiB, limit {} MiB)",
                bytes.div_ceil(MIB),
                limit / MIB
            ),
            Self::DimensionsTooLarge {
                width,
                height,
                limit,
            } => write!(
                f,
                "Image too large ({width}x{height} px, limit {limit} px per side)"
            ),
            Self::DimensionsZero => f.write_str("Image has no pixels"),
            Self::DecodedTooLarge { limit } => {
                write!(f, "Image too large to decode (limit {} MiB)", limit / MIB)
            }
            Self::TooManyFrames { limit } => {
                write!(f, "Animation has too many frames (limit {limit})")
            }
            Self::Corrupt => f.write_str("Image data is damaged"),
            Self::Exhausted => f.write_str("Too many images on screen"),
        }
    }
}

fn refusal(error: ImageError, limits: &Limits) -> Refusal {
    match error {
        ImageError::Limits(_) => Refusal::DecodedTooLarge {
            limit: limits.decoded,
        },
        ImageError::Unsupported(_) => Refusal::Unsupported,
        _ => Refusal::Corrupt,
    }
}

pub(crate) fn check(width: u32, height: u32, limits: &Limits) -> Result<(), Refusal> {
    if width == 0 || height == 0 {
        return Err(Refusal::DimensionsZero);
    }
    if width > limits.side || height > limits.side {
        return Err(Refusal::DimensionsTooLarge {
            width,
            height,
            limit: limits.side,
        });
    }
    if u64::from(width) * u64::from(height) * 4 > limits.decoded {
        return Err(Refusal::DecodedTooLarge {
            limit: limits.decoded,
        });
    }
    Ok(())
}

fn reader(bytes: &[u8], format: Format, limits: ::image::Limits) -> ImageReader<Cursor<&[u8]>> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format.image());
    reader.limits(limits);
    reader
}

pub(crate) fn probe(bytes: &[u8], limits: &Limits) -> Result<(Format, u32, u32), Refusal> {
    let size = bytes.len() as u64;
    if size > limits.encoded {
        return Err(Refusal::EncodedTooLarge {
            bytes: size,
            limit: limits.encoded,
        });
    }
    let format = sniff(bytes).ok_or(Refusal::Unsupported)?;
    let (width, height) = reader(bytes, format, limits.header())
        .into_dimensions()
        .map_err(|error| refusal(error, limits))?;
    check(width, height, limits)?;
    Ok((format, width, height))
}

pub(crate) fn footprint(bytes: &[u8], limits: &Limits) -> Result<u64, Refusal> {
    let (format, width, height) = probe(bytes, limits)?;
    let canvas = u64::from(width) * u64::from(height) * 4;
    let decoded = match format {
        Format::Gif => limits
            .frames_bytes
            .min(canvas.saturating_mul(u64::from(limits.frames))),
        Format::Png | Format::Jpeg | Format::WebP => canvas,
    };
    Ok(bytes.len() as u64 + decoded)
}

#[derive(Clone, Debug)]
pub(crate) struct Frame {
    pub(crate) rgba: Arc<RgbaImage>,
    pub(crate) delay_ms: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct Decoded {
    pub(crate) format: Format,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) frames: Vec<Frame>,
}

impl Decoded {
    pub(crate) fn bytes(&self) -> u64 {
        self.frames
            .iter()
            .map(|frame| frame.rgba.as_raw().len() as u64)
            .sum()
    }

    pub(crate) fn region(&self, crop: Option<PixelRect>) -> Option<PixelRect> {
        let full = PixelRect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        };
        let Some(crop) = crop else {
            return (self.width > 0 && self.height > 0).then_some(full);
        };
        let x = crop.x.min(self.width);
        let y = crop.y.min(self.height);
        let width = crop.width.min(self.width - x);
        let height = crop.height.min(self.height - y);
        (width > 0 && height > 0).then_some(PixelRect {
            x,
            y,
            width,
            height,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct PixelRect {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

pub(crate) fn decode(bytes: &[u8], limits: &Limits) -> Result<Decoded, Refusal> {
    let (format, _, _) = probe(bytes, limits)?;
    let frames = match format {
        Format::Gif => gif_frames(bytes, limits)?,
        Format::Png | Format::Jpeg | Format::WebP => {
            let image = reader(bytes, format, limits.image())
                .decode()
                .map_err(|error| refusal(error, limits))?
                .into_rgba8();
            vec![Frame {
                rgba: Arc::new(image),
                delay_ms: 0,
            }]
        }
    };
    let (width, height) = frames[0].rgba.dimensions();
    check(width, height, limits)?;
    Ok(Decoded {
        format,
        width,
        height,
        frames,
    })
}

fn gif_frames(bytes: &[u8], limits: &Limits) -> Result<Vec<Frame>, Refusal> {
    let mut decoder =
        GifDecoder::new(Cursor::new(bytes)).map_err(|error| refusal(error, limits))?;
    decoder
        .set_limits(limits.image())
        .map_err(|error| refusal(error, limits))?;
    let (width, height) = decoder.dimensions();
    let canvas = u64::from(width) * u64::from(height) * 4;
    let mut frames = Vec::new();
    let mut total = 0u64;
    for frame in decoder.into_frames() {
        let frame = frame.map_err(|error| refusal(error, limits))?;
        if frames.len() as u64 >= u64::from(limits.frames) {
            return Err(Refusal::TooManyFrames {
                limit: limits.frames,
            });
        }
        total += canvas;
        if total > limits.frames_bytes {
            return Err(Refusal::DecodedTooLarge {
                limit: limits.frames_bytes,
            });
        }
        let (numer, denom) = frame.delay().numer_denom_ms();
        let delay_ms = numer.checked_div(denom).unwrap_or(0);
        frames.push(Frame {
            rgba: Arc::new(frame.into_buffer()),
            delay_ms: if delay_ms <= 10 { 100 } else { delay_ms },
        });
    }
    if frames.is_empty() {
        return Err(Refusal::Corrupt);
    }
    Ok(frames)
}

pub(crate) fn fit(size: (u32, u32), bounds: (u32, u32), upscale: bool) -> (u32, u32) {
    let (width, height) = (u64::from(size.0), u64::from(size.1));
    let (box_width, box_height) = (u64::from(bounds.0), u64::from(bounds.1));
    if width == 0 || height == 0 || box_width == 0 || box_height == 0 {
        return (0, 0);
    }
    if !upscale && width <= box_width && height <= box_height {
        return size;
    }
    let (fitted_width, fitted_height) = if width * box_height >= height * box_width {
        (box_width, (height * box_width + width / 2) / width)
    } else {
        ((width * box_height + height / 2) / height, box_height)
    };
    (
        u32::try_from(fitted_width.max(1)).unwrap_or(bounds.0),
        u32::try_from(fitted_height.max(1)).unwrap_or(bounds.1),
    )
}

pub(crate) fn cell_px(cell: (u16, u16)) -> (u32, u32) {
    if cell.0 == 0 || cell.1 == 0 {
        (u32::from(DEFAULT_CELL.0), u32::from(DEFAULT_CELL.1))
    } else {
        (u32::from(cell.0), u32::from(cell.1))
    }
}

pub(crate) fn cells_for(
    size: (u32, u32),
    cell: (u16, u16),
    max_cols: u16,
    max_rows: u16,
) -> (u16, u16) {
    if size.0 == 0 || size.1 == 0 || max_cols == 0 || max_rows == 0 {
        return (0, 0);
    }
    let (cell_width, cell_height) = cell_px(cell);
    let (width, height) = fit(
        size,
        (
            u32::from(max_cols) * cell_width,
            u32::from(max_rows) * cell_height,
        ),
        false,
    );
    let cols = width.div_ceil(cell_width).clamp(1, u32::from(max_cols));
    let rows = height.div_ceil(cell_height).clamp(1, u32::from(max_rows));
    (
        u16::try_from(cols).unwrap_or(max_cols),
        u16::try_from(rows).unwrap_or(max_rows),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Png {
    pub(crate) data: Vec<u8>,
    pub(crate) delay_ms: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Rendered {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) frames: Vec<Png>,
}

impl Rendered {
    pub(crate) fn bytes(&self) -> u64 {
        self.frames
            .iter()
            .map(|frame| frame.data.len() as u64)
            .sum()
    }
}

fn scaled(image: &RgbaImage, rect: PixelRect, width: u32, height: u32) -> Cow<'_, RgbaImage> {
    let full = rect.x == 0 && rect.y == 0 && (rect.width, rect.height) == image.dimensions();
    let view = imageops::crop_imm(image, rect.x, rect.y, rect.width, rect.height);
    match (full, (rect.width, rect.height) == (width, height)) {
        (true, true) => Cow::Borrowed(image),
        (false, true) => Cow::Owned(view.to_image()),
        _ => Cow::Owned(imageops::resize(
            &*view,
            width,
            height,
            FilterType::Triangle,
        )),
    }
}

fn png(image: &RgbaImage) -> Result<Vec<u8>, Refusal> {
    let mut data = Vec::new();
    PngEncoder::new_with_quality(&mut data, CompressionType::Fast, PngFilter::Adaptive)
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            ExtendedColorType::Rgba8,
        )
        .map_err(|_| Refusal::Corrupt)?;
    Ok(data)
}

pub(crate) fn encode_png(width: u32, height: u32, rgba: Vec<u8>) -> Option<Vec<u8>> {
    let image = RgbaImage::from_raw(width, height, rgba)?;
    png(&image).ok()
}

pub(crate) fn render(
    decoded: &Decoded,
    crop: Option<PixelRect>,
    target: (u32, u32),
    animate: bool,
) -> Result<Rendered, Refusal> {
    let rect = decoded.region(crop).ok_or(Refusal::DimensionsZero)?;
    let (width, height) = target;
    check(width, height, &Limits::DEFAULT)?;
    let count = if animate { decoded.frames.len() } else { 1 };
    let frames = decoded
        .frames
        .iter()
        .take(count)
        .map(|frame| {
            Ok(Png {
                data: png(&scaled(&frame.rgba, rect, width, height))?,
                delay_ms: frame.delay_ms,
            })
        })
        .collect::<Result<Vec<_>, Refusal>>()?;
    Ok(Rendered {
        width,
        height,
        frames,
    })
}

fn blend(pixel: Rgba<u8>, background: [u8; 3]) -> [u8; 3] {
    let alpha = u16::from(pixel[3]);
    let mix = |front: u8, back: u8| {
        let value = (u16::from(front) * alpha + u16::from(back) * (255 - alpha) + 127) / 255;
        u8::try_from(value).unwrap_or(u8::MAX)
    };
    [
        mix(pixel[0], background[0]),
        mix(pixel[1], background[1]),
        mix(pixel[2], background[2]),
    ]
}

pub(crate) type Cells = Vec<Vec<([u8; 3], [u8; 3])>>;

pub(crate) fn halfblocks(
    decoded: &Decoded,
    crop: Option<PixelRect>,
    cols: u16,
    rows: u16,
    cell: (u16, u16),
    background: [u8; 3],
) -> Result<Cells, Refusal> {
    let rect = decoded.region(crop).ok_or(Refusal::DimensionsZero)?;
    let (cell_width, cell_height) = cell_px(cell);
    let cols = u32::from(cols.max(1));
    let rows = u32::from(rows.max(1));
    let (fitted_width, fitted_height) = fit(
        (rect.width, rect.height),
        (cols * cell_width, rows * cell_height),
        true,
    );
    let width = ((fitted_width + cell_width / 2) / cell_width).clamp(1, cols);
    let height = ((fitted_height * 2 + cell_height / 2) / cell_height).clamp(1, rows * 2);
    let image = scaled(&decoded.frames[0].rgba, rect, width, height);
    let (left, top) = ((cols - width) / 2, (rows * 2 - height) / 2);
    let pixel = |x: u32, y: u32| {
        if (left..left + width).contains(&x) && (top..top + height).contains(&y) {
            blend(*image.get_pixel(x - left, y - top), background)
        } else {
            background
        }
    };
    Ok((0..rows)
        .map(|row| {
            (0..cols)
                .map(|col| (pixel(col, row * 2), pixel(col, row * 2 + 1)))
                .collect()
        })
        .collect())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ::image::codecs::gif::{GifEncoder, Repeat};
    use ::image::codecs::jpeg::JpegEncoder;
    use ::image::codecs::webp::WebPEncoder;
    use ::image::{Delay, RgbImage};

    pub(crate) fn solid(width: u32, height: u32, color: [u8; 4]) -> RgbaImage {
        RgbaImage::from_pixel(width, height, Rgba(color))
    }

    pub(crate) fn png_bytes(image: &RgbaImage) -> Vec<u8> {
        png(image).expect("png")
    }

    fn jpeg_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut data = Vec::new();
        let image = RgbImage::from_pixel(width, height, ::image::Rgb([200, 10, 10]));
        JpegEncoder::new_with_quality(&mut data, 90)
            .write_image(image.as_raw(), width, height, ExtendedColorType::Rgb8)
            .expect("jpeg");
        data
    }

    fn webp_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut data = Vec::new();
        let image = solid(width, height, [0, 200, 0, 255]);
        WebPEncoder::new_lossless(&mut data)
            .write_image(image.as_raw(), width, height, ExtendedColorType::Rgba8)
            .expect("webp");
        data
    }

    pub(crate) fn gif_bytes(width: u32, height: u32, colors: &[([u8; 4], u32)]) -> Vec<u8> {
        let mut data = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut data);
            encoder.set_repeat(Repeat::Infinite).expect("repeat");
            for (color, delay) in colors {
                encoder
                    .encode_frame(::image::Frame::from_parts(
                        solid(width, height, *color),
                        0,
                        0,
                        Delay::from_numer_denom_ms(*delay, 1),
                    ))
                    .expect("frame");
            }
        }
        data
    }

    fn gif_header(width: u16, height: u16) -> Vec<u8> {
        let mut data = gif_bytes(4, 4, &[([1, 2, 3, 255], 50)]);
        data[6..8].copy_from_slice(&width.to_le_bytes());
        data[8..10].copy_from_slice(&height.to_le_bytes());
        data
    }

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = u32::MAX;
        for byte in bytes {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
            }
        }
        !crc
    }

    fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }

    fn apng_bytes(width: u32, height: u32, frames: u32) -> Vec<u8> {
        let still = png_bytes(&solid(width, height, [10, 200, 30, 255]));
        let mut chunks = Vec::new();
        let mut at = 8;
        while at < still.len() {
            let len = u32::from_be_bytes(still[at..at + 4].try_into().unwrap()) as usize;
            let kind: [u8; 4] = still[at + 4..at + 8].try_into().unwrap();
            chunks.push((kind, still[at + 8..at + 8 + len].to_vec()));
            at += 12 + len;
        }
        let ihdr = &chunks.iter().find(|(kind, _)| kind == b"IHDR").unwrap().1;
        let idat: Vec<u8> = chunks
            .iter()
            .filter(|(kind, _)| kind == b"IDAT")
            .flat_map(|(_, data)| data.clone())
            .collect();
        let control = |sequence: u32| {
            let mut data = Vec::new();
            for value in [sequence, width, height, 0, 0] {
                data.extend_from_slice(&value.to_be_bytes());
            }
            data.extend_from_slice(&[0, 1, 0, 10, 0, 0]);
            data
        };
        let mut out = still[..8].to_vec();
        png_chunk(&mut out, b"IHDR", ihdr);
        let mut actl = frames.to_be_bytes().to_vec();
        actl.extend_from_slice(&0u32.to_be_bytes());
        png_chunk(&mut out, b"acTL", &actl);
        png_chunk(&mut out, b"fcTL", &control(0));
        png_chunk(&mut out, b"IDAT", &idat);
        let mut sequence = 1;
        for _ in 1..frames {
            png_chunk(&mut out, b"fcTL", &control(sequence));
            let mut fdat = (sequence + 1).to_be_bytes().to_vec();
            fdat.extend_from_slice(&idat);
            png_chunk(&mut out, b"fdAT", &fdat);
            sequence += 2;
        }
        png_chunk(&mut out, b"IEND", &[]);
        out
    }

    fn animated_webp(width: u32, height: u32, frames: u32) -> Vec<u8> {
        let still = webp_bytes(width, height);
        let vp8l = still[12..].to_vec();
        let side = |value: u32| (value - 1).to_le_bytes()[..3].to_vec();
        let riff_chunk = |kind: &[u8; 4], data: &[u8]| {
            let mut chunk = kind.to_vec();
            chunk.extend_from_slice(&(data.len() as u32).to_le_bytes());
            chunk.extend_from_slice(data);
            if data.len() % 2 == 1 {
                chunk.push(0);
            }
            chunk
        };
        let mut vp8x = vec![0x12, 0, 0, 0];
        vp8x.extend(side(width));
        vp8x.extend(side(height));
        let mut body = b"WEBP".to_vec();
        body.extend(riff_chunk(b"VP8X", &vp8x));
        body.extend(riff_chunk(b"ANIM", &[0, 0, 0, 0, 0, 0]));
        for _ in 0..frames {
            let mut frame = vec![0; 6];
            frame.extend(side(width));
            frame.extend(side(height));
            frame.extend_from_slice(&[100, 0, 0, 0]);
            frame.extend_from_slice(&vp8l);
            body.extend(riff_chunk(b"ANMF", &frame));
        }
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend(body);
        out
    }

    #[test]
    fn large_animated_png_and_webp_decode_to_one_bounded_frame() {
        for (bytes, format) in [
            (apng_bytes(600, 400, 40), Format::Png),
            (animated_webp(600, 400, 40), Format::WebP),
        ] {
            let decoded = decode(&bytes, &Limits::DEFAULT).expect("decode");
            assert_eq!(decoded.format, format);
            assert_eq!((decoded.width, decoded.height), (600, 400));
            assert_eq!(decoded.frames.len(), 1);
            assert_eq!(decoded.bytes(), 600 * 400 * 4);
            assert_eq!(
                footprint(&bytes, &Limits::DEFAULT),
                Ok(bytes.len() as u64 + 600 * 400 * 4)
            );
        }
    }

    #[test]
    fn footprint_reserves_encoded_bytes_and_the_largest_decoded_output() {
        let gif = gif_bytes(4, 2, &[([1, 0, 0, 255], 50), ([2, 0, 0, 255], 50)]);
        assert_eq!(
            footprint(&gif, &Limits::DEFAULT),
            Ok(gif.len() as u64 + 4 * 2 * 4 * 120)
        );
        let big = gif_header(4000, 4000);
        assert_eq!(
            footprint(&big, &Limits::DEFAULT),
            Ok(big.len() as u64 + 64 * MIB)
        );
        let decoded = decode(&gif, &Limits::DEFAULT).expect("decode");
        assert!(decoded.bytes() + gif.len() as u64 <= footprint(&gif, &Limits::DEFAULT).unwrap());
        assert_eq!(
            footprint(&gif_header(8000, 8000), &Limits::DEFAULT),
            Err(Refusal::DecodedTooLarge { limit: 64 * MIB })
        );
    }

    #[test]
    fn sniff_reads_magic_bytes_only() {
        let png = png_bytes(&solid(3, 2, [1, 2, 3, 255]));
        assert_eq!(sniff(&png), Some(Format::Png));
        assert_eq!(sniff(&jpeg_bytes(3, 2)), Some(Format::Jpeg));
        assert_eq!(sniff(&webp_bytes(3, 2)), Some(Format::WebP));
        assert_eq!(
            sniff(&gif_bytes(3, 2, &[([1, 2, 3, 255], 50)])),
            Some(Format::Gif)
        );
        assert_eq!(sniff(b"hello.png"), None);
        assert_eq!(sniff(b"RIFF\0\0\0\0WAVE"), None);
        assert_eq!(sniff(b""), None);
    }

    #[test]
    fn probe_and_decode_every_supported_format() {
        let cases = [
            (png_bytes(&solid(5, 3, [9, 9, 9, 255])), Format::Png),
            (jpeg_bytes(5, 3), Format::Jpeg),
            (webp_bytes(5, 3), Format::WebP),
            (gif_bytes(5, 3, &[([9, 9, 9, 255], 50)]), Format::Gif),
        ];
        for (bytes, format) in cases {
            assert_eq!(probe(&bytes, &Limits::DEFAULT), Ok((format, 5, 3)));
            let decoded = decode(&bytes, &Limits::DEFAULT).expect("decode");
            assert_eq!(decoded.format, format);
            assert_eq!((decoded.width, decoded.height), (5, 3));
            assert_eq!(decoded.frames.len(), 1);
            assert_eq!(decoded.bytes(), 5 * 3 * 4);
        }
    }

    #[test]
    fn animated_gif_frames_are_full_canvas_with_delays() {
        let bytes = gif_bytes(
            4,
            2,
            &[
                ([255, 0, 0, 255], 80),
                ([0, 0, 255, 255], 0),
                ([0, 255, 0, 255], 30),
            ],
        );
        let decoded = decode(&bytes, &Limits::DEFAULT).expect("decode");
        assert_eq!(decoded.frames.len(), 3);
        let delays: Vec<u32> = decoded.frames.iter().map(|frame| frame.delay_ms).collect();
        assert_eq!(delays, vec![80, 100, 30]);
        for frame in &decoded.frames {
            assert_eq!(frame.rgba.dimensions(), (4, 2));
        }
        assert_eq!(
            decoded.frames[1].rgba.get_pixel(3, 1),
            &Rgba([0, 0, 255, 255])
        );
        assert_eq!(decoded.bytes(), 3 * 4 * 2 * 4);
    }

    #[test]
    fn gif_frame_count_and_total_bytes_are_bounded() {
        let bytes = gif_bytes(
            4,
            2,
            &[
                ([1, 0, 0, 255], 50),
                ([2, 0, 0, 255], 50),
                ([3, 0, 0, 255], 50),
            ],
        );
        let frames = Limits {
            frames: 2,
            ..Limits::DEFAULT
        };
        assert_eq!(
            decode(&bytes, &frames).map(|_| ()),
            Err(Refusal::TooManyFrames { limit: 2 })
        );
        let total = Limits {
            frames_bytes: 4 * 2 * 4 * 2,
            ..Limits::DEFAULT
        };
        assert_eq!(
            decode(&bytes, &total).map(|_| ()),
            Err(Refusal::DecodedTooLarge { limit: 64 })
        );
    }

    #[test]
    fn oversized_headers_are_refused_before_pixel_decode() {
        let header = gif_header(9000, 10);
        let refused = Refusal::DimensionsTooLarge {
            width: 9000,
            height: 10,
            limit: 8192,
        };
        assert_eq!(probe(&header, &Limits::DEFAULT), Err(refused));
        assert_eq!(decode(&header, &Limits::DEFAULT).map(|_| ()), Err(refused));
        let wide = png_bytes(&solid(9000, 1, [0, 0, 0, 255]));
        assert_eq!(
            probe(&wide, &Limits::DEFAULT),
            Err(Refusal::DimensionsTooLarge {
                width: 9000,
                height: 1,
                limit: 8192
            })
        );
        let huge = gif_header(8000, 8000);
        assert_eq!(
            decode(&huge, &Limits::DEFAULT).map(|_| ()),
            Err(Refusal::DecodedTooLarge { limit: 64 * MIB })
        );
        assert_eq!(
            probe(&gif_header(0, 5), &Limits::DEFAULT).map(|_| ()),
            Err(Refusal::DimensionsZero)
        );
    }

    #[test]
    fn encoded_size_is_checked_first() {
        let bytes = png_bytes(&solid(2, 2, [0, 0, 0, 255]));
        let limits = Limits {
            encoded: 10,
            ..Limits::DEFAULT
        };
        assert_eq!(
            probe(&bytes, &limits),
            Err(Refusal::EncodedTooLarge {
                bytes: bytes.len() as u64,
                limit: 10
            })
        );
    }

    #[test]
    fn truncated_and_mislabeled_bytes_are_refused() {
        let bytes = png_bytes(&solid(16, 16, [10, 20, 30, 255]));
        assert_eq!(
            probe(&bytes[..20], &Limits::DEFAULT).map(|_| ()),
            Err(Refusal::Corrupt)
        );
        assert_eq!(
            decode(&bytes[..bytes.len() - 20], &Limits::DEFAULT).map(|_| ()),
            Err(Refusal::Corrupt)
        );
        let mut mislabeled = b"\x89PNG\r\n\x1a\n".to_vec();
        mislabeled.extend_from_slice(&jpeg_bytes(4, 4));
        assert_eq!(
            decode(&mislabeled, &Limits::DEFAULT).map(|_| ()),
            Err(Refusal::Corrupt)
        );
        assert_eq!(
            decode(b"<svg onload=alert(1)>", &Limits::DEFAULT).map(|_| ()),
            Err(Refusal::Unsupported)
        );
        let gif = gif_bytes(4, 4, &[([1, 2, 3, 255], 50)]);
        assert_eq!(
            decode(&gif[..gif.len() - 6], &Limits::DEFAULT).map(|_| ()),
            Err(Refusal::Corrupt)
        );
    }

    #[test]
    fn refusal_text_is_short_and_numeric() {
        let texts = [
            Refusal::Unsupported.to_string(),
            Refusal::EncodedTooLarge {
                bytes: 21 * MIB + 1,
                limit: 20 * MIB,
            }
            .to_string(),
            Refusal::DimensionsTooLarge {
                width: 9000,
                height: 10,
                limit: 8192,
            }
            .to_string(),
            Refusal::DecodedTooLarge { limit: 64 * MIB }.to_string(),
            Refusal::TooManyFrames { limit: 120 }.to_string(),
            Refusal::DimensionsZero.to_string(),
            Refusal::Corrupt.to_string(),
            Refusal::Exhausted.to_string(),
        ];
        assert_eq!(texts[1], "Image file too large (22 MiB, limit 20 MiB)");
        assert_eq!(
            texts[2],
            "Image too large (9000x10 px, limit 8192 px per side)"
        );
        assert_eq!(texts[3], "Image too large to decode (limit 64 MiB)");
        for text in texts {
            assert!(text.len() < 64);
            assert!(text.chars().all(|c| c.is_ascii_graphic() || c == ' '));
        }
    }

    #[test]
    fn fit_preserves_aspect_and_never_upscales_by_default() {
        assert_eq!(fit((100, 50), (40, 40), false), (40, 20));
        assert_eq!(fit((50, 100), (40, 40), false), (20, 40));
        assert_eq!(fit((10, 5), (40, 40), false), (10, 5));
        assert_eq!(fit((10, 5), (40, 40), true), (40, 20));
        assert_eq!(fit((1000, 1), (10, 10), false), (10, 1));
        assert_eq!(fit((0, 5), (40, 40), false), (0, 0));
        assert_eq!(fit((5, 5), (0, 40), true), (0, 0));
    }

    #[test]
    fn cells_cover_the_fitted_image() {
        assert_eq!(cells_for((100, 40), (10, 20), 80, 24), (10, 2));
        assert_eq!(cells_for((101, 41), (10, 20), 80, 24), (11, 3));
        assert_eq!(cells_for((4000, 1000), (10, 20), 80, 24), (80, 10));
        assert_eq!(cells_for((1000, 4000), (10, 20), 80, 24), (12, 24));
        assert_eq!(cells_for((1, 1), (10, 20), 80, 24), (1, 1));
        assert_eq!(cells_for((100, 40), (0, 0), 80, 24), (10, 2));
        assert_eq!(cells_for((0, 40), (10, 20), 80, 24), (0, 0));
        assert_eq!(cells_for((10, 40), (10, 20), 0, 24), (0, 0));
    }

    fn quadrants() -> Decoded {
        let mut image = solid(4, 4, [255, 0, 0, 255]);
        for y in 0..4 {
            for x in 0..4 {
                let color = match (x < 2, y < 2) {
                    (true, true) => [255, 0, 0, 255],
                    (false, true) => [0, 255, 0, 255],
                    (true, false) => [0, 0, 255, 255],
                    (false, false) => [0, 0, 0, 0],
                };
                image.put_pixel(x, y, Rgba(color));
            }
        }
        Decoded {
            format: Format::Png,
            width: 4,
            height: 4,
            frames: vec![Frame {
                rgba: Arc::new(image),
                delay_ms: 0,
            }],
        }
    }

    #[test]
    fn render_resizes_crops_and_leaves_the_original() {
        let decoded = quadrants();
        let before = decoded.frames[0].rgba.as_raw().clone();
        let rendered = render(&decoded, None, (2, 2), true).expect("render");
        assert_eq!((rendered.width, rendered.height), (2, 2));
        assert_eq!(rendered.frames.len(), 1);
        let back = ::image::load_from_memory(&rendered.frames[0].data)
            .expect("png")
            .into_rgba8();
        assert_eq!(back.dimensions(), (2, 2));
        let crop = PixelRect {
            x: 2,
            y: 0,
            width: 10,
            height: 2,
        };
        let cropped = render(&decoded, Some(crop), (2, 2), true).expect("crop");
        let back = ::image::load_from_memory(&cropped.frames[0].data)
            .expect("png")
            .into_rgba8();
        assert!(back.pixels().all(|pixel| *pixel == Rgba([0, 255, 0, 255])));
        assert_eq!(decoded.frames[0].rgba.as_raw(), &before);
        let outside = PixelRect {
            x: 4,
            y: 0,
            width: 2,
            height: 2,
        };
        assert_eq!(
            render(&decoded, Some(outside), (2, 2), true),
            Err(Refusal::DimensionsZero)
        );
        assert_eq!(
            render(&decoded, None, (0, 2), true),
            Err(Refusal::DimensionsZero)
        );
    }

    #[test]
    fn render_keeps_animation_frames_only_when_asked() {
        let bytes = gif_bytes(4, 2, &[([255, 0, 0, 255], 80), ([0, 0, 255, 255], 40)]);
        let decoded = decode(&bytes, &Limits::DEFAULT).expect("decode");
        let all = render(&decoded, None, (4, 2), true).expect("render");
        assert_eq!(
            all.frames
                .iter()
                .map(|frame| frame.delay_ms)
                .collect::<Vec<_>>(),
            vec![80, 40]
        );
        assert!(all.bytes() > 0);
        let still = render(&decoded, None, (4, 2), false).expect("render");
        assert_eq!(still.frames.len(), 1);
    }

    #[test]
    fn halfblocks_pair_vertical_pixels_and_blend_alpha() {
        let decoded = quadrants();
        let cells = halfblocks(&decoded, None, 4, 2, (10, 20), [7, 7, 7]).expect("cells");
        assert_eq!(cells.len(), 2);
        assert_eq!(cells[0].len(), 4);
        let red = [255, 0, 0];
        let green = [0, 255, 0];
        let blue = [0, 0, 255];
        assert_eq!(cells[0][0], (red, red));
        assert_eq!(cells[0][3], (green, green));
        assert_eq!(cells[1][0], (blue, blue));
        assert_eq!(cells[1][3], ([7, 7, 7], [7, 7, 7]));
        let wide = halfblocks(&decoded, None, 8, 2, (10, 20), [1, 2, 3]).expect("cells");
        assert_eq!(wide[0][0], ([1, 2, 3], [1, 2, 3]));
        assert_eq!(wide[0][2], (red, red));
        assert_eq!(wide[0][7], ([1, 2, 3], [1, 2, 3]));
    }
}
