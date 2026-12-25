//! Texture manager, generation-tagged asset handles, and the background decode worker
//! (spec §5.5; `04` §5; AM-6, AM-29, AM-33).

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, sync_channel, Receiver, SyncSender};
use std::sync::Arc;
use std::thread;

use greencam_core::PipelineError;

use crate::limits::GpuLimits;

/// Minimum on-screen time per GIF slice (spec §5.5: delays clamped to `>= 16 ms`).
const MIN_GIF_SLICE_MS: u32 = 16;

/// Largest accepted decoded asset side (PNG/JPEG width/height, GIF canvas side), in pixels.
/// [`GpuLimits`] (limits.rs) carries no dimension fields — only byte budgets — so this
/// documented module constant bounds *declared* dimensions before any decoder allocates
/// a pixel buffer (AM-28: bounded render-plane resource growth). 16384 is the largest
/// side every supported backend samples reliably (typical `max_texture_size`); overlay
/// assets are UI-sized, never photographic.
const MAX_ASSET_DIMENSION: u32 = 16_384;

/// Largest accepted compressed asset input (file or in-memory bytes), checked before
/// any decode or file read allocates against it. No [`GpuLimits`] field covers
/// compressed input size — limits.rs ceilings are decoded-VRAM only — so this
/// documented module constant bounds `read_asset_file` and every decode entry
/// (AM-28: bounded render-plane resource growth). 64 MiB is far above any realistic
/// overlay PNG/JPEG/GIF (typically < 1 MiB compressed) while still bounding the read.
const MAX_ASSET_COMPRESSED_BYTES: usize = 64 * 1024 * 1024;

/// Maximum bounding box for user-selected custom images, matching the 1080p output goal.
const CUSTOM_ASSET_MAX_WIDTH: u32 = 1920;
const CUSTOM_ASSET_MAX_HEIGHT: u32 = 1080;
/// Bounded CPU scratch allowance for decoding a source that will be downscaled.
const MAX_SCALED_SOURCE_BYTES: u64 = 256 * 1024 * 1024;
/// Headroom left in the per-plugin VRAM budget when fitting custom GIFs so
/// co-resident bundled fallback assets on the same plugin instance still fit.
const CUSTOM_GIF_BUDGET_HEADROOM: u64 = 256 * 1024;
/// Minimum frame count preferred when subsampling frames to avoid resizing
/// `<= 1080p` GIFs (below this, shrink dimensions instead to keep playback smooth).
const MIN_SUBSAMPLED_GIF_FRAMES: usize = 12;

/// Controls whether an asset is decoded at its source size or fitted to the custom-image bound.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AssetResizePolicy {
    Original,
    Fit1080p,
}

/// Generation-tagged handle to a GPU texture or 2D array texture owned by [`TextureManager`].
/// Stale generations (device loss, eviction, slot re-allocation) no longer resolve.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct TextureHandle {
    pub index: u32,
    pub generation: u32,
}

/// Source descriptor retained in RAM (path or static test fixture bytes) so decoded RGBA
/// buffers are freed immediately after GPU upload and re-decoded from disk on
/// `GpuDeviceLost` (AM-29).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AssetSource {
    PngFile(PathBuf),
    JpegFile(PathBuf),
    GifFile(PathBuf),
    /// In-memory encoded PNG/JPEG/GIF bytes for unit/integration tests (still compressed,
    /// not a decoded shadow).
    EncodedPngBytes(Arc<[u8]>),
    EncodedJpegBytes(Arc<[u8]>),
    EncodedGifBytes(Arc<[u8]>),
}

/// Why compressed asset bytes could not be decoded. Budget overruns surface as
/// [`PipelineError::AssetBudgetExceeded`] instead.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AssetError {
    /// Corrupt or undecodable compressed bytes.
    Decode(String),
    /// The animated GIF has more frames than `limits.max_array_layers`.
    TooManyLayers(usize),
    /// A decode-time budget overrun: compressed input, declared dimensions, or
    /// decoded pixel bytes exceeded a [`GpuLimits`] ceiling or the module caps.
    /// [`TextureManager::poll_decoded`] surfaces this as
    /// [`PipelineError::AssetBudgetExceeded`], never as a decode failure.
    BudgetExceeded(String),
}

impl fmt::Display for AssetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decode(msg) => write!(f, "asset decode failed: {msg}"),
            Self::TooManyLayers(frames) => write!(f, "asset has {frames} frames"),
            Self::BudgetExceeded(msg) => write!(f, "asset budget exceeded: {msg}"),
        }
    }
}

impl std::error::Error for AssetError {}

/// Decoded premultiplied-alpha sRGB RGBA8 asset. Exists only between decode and upload;
/// the manager never retains it (AM-29).
#[derive(Debug)]
pub struct DecodedAsset {
    pub width: u32,
    pub height: u32,
    /// 1 for PNG / JPEG / still GIF; > 1 for animated GIF (uploaded as a 2D array texture).
    pub layers: u32,
    /// `layers * width * height * 4` premultiplied sRGB bytes, row-major then layer-major.
    pub pixels: Vec<u8>,
    /// Per-slice display delays in ms, each clamped to `>= 16 ms`. Empty for PNG/JPEG.
    pub delays_ms: Vec<u32>,
}

/// Read-only view of a manager-owned texture, returned by [`TextureManager::resolve`].
pub struct AssetView<'a> {
    pub texture: &'a wgpu::Texture,
    pub view: &'a wgpu::TextureView,
    pub width: u32,
    pub height: u32,
    /// 1 for PNG/JPEG; > 1 for animated GIF, sampled via [`select_gif_slice`].
    pub layers: u32,
    pub delays_ms: &'a [u32],
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.max(0.0).powf(1.0 / 2.4) - 0.055
    }
}

/// Premultiplies RGBA in place in sRGB space: `rgb_out = linear_to_srgb(srgb_to_linear(rgb)
/// * alpha)` (spec §5.5). Alpha bytes pass through unchanged.
fn premultiply_in_place(pixels: &mut [u8]) {
    static SRGB_TO_LINEAR_LUT: std::sync::LazyLock<[f32; 256]> =
        std::sync::LazyLock::new(|| std::array::from_fn(|i| srgb_to_linear(i as f32 / 255.0)));
    let lut = &*SRGB_TO_LINEAR_LUT;
    let (chunks, _remainder) = pixels.as_chunks_mut::<4>();
    for px in chunks {
        let alpha = px[3];
        if alpha == 255 {
            continue;
        }
        if alpha == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            continue;
        }
        let alpha = f32::from(alpha) / 255.0;
        for channel in &mut px[0..3] {
            let linear = lut[usize::from(*channel)] * alpha;
            *channel = (linear_to_srgb(linear) * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// Probes an image file's pixel dimensions `(width, height)` from its header
/// without decoding pixel data. Supports PNG, JPEG, and GIF.
#[must_use]
pub fn probe_asset_dimensions(path: &Path) -> Option<(u32, u32)> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    let dims = if ext.as_deref() == Some("gif") {
        let file = std::fs::File::open(path).ok()?;
        let decoder = gif::DecodeOptions::new()
            .read_info(std::io::BufReader::new(file))
            .ok()?;
        (u32::from(decoder.width()), u32::from(decoder.height()))
    } else {
        image::ImageReader::open(path)
            .ok()?
            .with_guessed_format()
            .ok()?
            .into_dimensions()
            .ok()?
    };
    (dims.0 > 0 && dims.1 > 0).then_some(dims)
}

/// Fits nonzero source dimensions inside the custom-image bounding box without upscaling.
fn fit_dimensions(width: u32, height: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (0, 0);
    }
    if width <= CUSTOM_ASSET_MAX_WIDTH && height <= CUSTOM_ASSET_MAX_HEIGHT {
        return (width, height);
    }

    let width = u64::from(width);
    let height = u64::from(height);
    let max_width = u64::from(CUSTOM_ASSET_MAX_WIDTH);
    let max_height = u64::from(CUSTOM_ASSET_MAX_HEIGHT);
    if width * max_height > height * max_width {
        let scaled_height = (height * max_width + width / 2) / width;
        (
            CUSTOM_ASSET_MAX_WIDTH,
            scaled_height.clamp(1, max_height) as u32,
        )
    } else {
        let scaled_width = (width * max_height + height / 2) / height;
        (
            scaled_width.clamp(1, max_width) as u32,
            CUSTOM_ASSET_MAX_HEIGHT,
        )
    }
}

/// Synchronously decodes a compressed [`AssetSource`] into premultiplied sRGB RGBA8.
/// The render thread reaches this only through [`AssetWorker`]; tests call it directly
/// for determinism (spec §5.5).
pub fn decode_asset(source: &AssetSource, limits: &GpuLimits) -> Result<DecodedAsset, AssetError> {
    decode_asset_with_policy(source, limits, AssetResizePolicy::Original)
}

fn decode_asset_with_policy(
    source: &AssetSource,
    limits: &GpuLimits,
    policy: AssetResizePolicy,
) -> Result<DecodedAsset, AssetError> {
    match source {
        AssetSource::PngFile(path) => decode_static_image(
            &read_asset_file(path)?,
            image::ImageFormat::Png,
            "png",
            limits,
            policy,
        ),
        AssetSource::JpegFile(path) => decode_static_image(
            &read_asset_file(path)?,
            image::ImageFormat::Jpeg,
            "jpeg",
            limits,
            policy,
        ),
        AssetSource::GifFile(path) => decode_gif(&read_asset_file(path)?, limits, policy),
        AssetSource::EncodedPngBytes(bytes) => {
            decode_static_image(bytes, image::ImageFormat::Png, "png", limits, policy)
        }
        AssetSource::EncodedJpegBytes(bytes) => {
            decode_static_image(bytes, image::ImageFormat::Jpeg, "jpeg", limits, policy)
        }
        AssetSource::EncodedGifBytes(bytes) => decode_gif(bytes, limits, policy),
    }
}

/// Rejects compressed input larger than [`MAX_ASSET_COMPRESSED_BYTES`] before any
/// decode or file read allocates against it (AM-28: bounded resource growth).
fn ensure_compressed_input_within_cap(bytes: usize) -> Result<(), AssetError> {
    if bytes > MAX_ASSET_COMPRESSED_BYTES {
        return Err(AssetError::BudgetExceeded(format!(
            "compressed asset is {bytes} bytes, max {MAX_ASSET_COMPRESSED_BYTES}"
        )));
    }
    Ok(())
}

/// Per-asset decoded-byte ceiling: the per-plugin VRAM budget ([`GpuLimits`]). An
/// asset decoding above it can never pass [`TextureManager::upload`], so decode
/// never allocates beyond it.
fn decoded_byte_budget(limits: &GpuLimits) -> u64 {
    u64::try_from(limits.max_texture_bytes_per_plugin).unwrap_or(u64::MAX)
}

/// Maps image decode failures: limit overruns are budget violations (surfaced as
/// [`PipelineError::AssetBudgetExceeded`] by [`TextureManager::poll_decoded`]);
/// everything else is corrupt input. `label` names the source format ("png"/"jpeg")
/// in every message.
fn map_image_error(err: image::ImageError, label: &'static str) -> AssetError {
    match err {
        image::ImageError::Limits(_) => AssetError::BudgetExceeded(format!("{label}: {err}")),
        other => AssetError::Decode(format!("{label}: {other}")),
    }
}

fn read_asset_file(path: &Path) -> Result<Vec<u8>, AssetError> {
    let len = std::fs::metadata(path)
        .map_err(|err| AssetError::Decode(format!("{}: {err}", path.display())))?
        .len();
    // Cap before reading: a multi-gigabyte file is never pulled into RAM.
    ensure_compressed_input_within_cap(usize::try_from(len).unwrap_or(usize::MAX))?;
    std::fs::read(path).map_err(|err| AssetError::Decode(format!("{}: {err}", path.display())))
}

/// Decodes a static PNG or JPEG image into premultiplied sRGB RGBA8 (spec §5.6A).
/// The format is pinned explicitly via `ImageReader::with_format` (no content
/// sniffing) and `label` ("png"/"jpeg") names the source in every error message.
fn decode_static_image(
    bytes: &[u8],
    format: image::ImageFormat,
    label: &'static str,
    limits: &GpuLimits,
    policy: AssetResizePolicy,
) -> Result<DecodedAsset, AssetError> {
    ensure_compressed_input_within_cap(bytes.len())?;
    // image 0.25 limits API: `max_image_width`/`max_image_height` are STRICT and are
    // checked against the declared header dimensions before any pixel buffer exists;
    // `max_alloc` is reserved against the decoder's declared output size
    // (width*height*channels) before pixel data is read. Custom sources get a separate
    // bounded scratch allowance; the final texture budget is checked below.
    let source_budget = match policy {
        AssetResizePolicy::Original => decoded_byte_budget(limits),
        AssetResizePolicy::Fit1080p => MAX_SCALED_SOURCE_BYTES,
    };
    let mut decode_limits = image::Limits::default();
    decode_limits.max_image_width = Some(MAX_ASSET_DIMENSION);
    decode_limits.max_image_height = Some(MAX_ASSET_DIMENSION);
    decode_limits.max_alloc = Some(source_budget);
    // Reject oversized RGBA expansions from the header alone before decoding RGB/gray pixels.
    let mut header_reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    header_reader.limits(decode_limits.clone());
    let (source_width, source_height) = header_reader
        .into_dimensions()
        .map_err(|err| map_image_error(err, label))?;
    let source_pixel_bytes = u64::from(source_width)
        .saturating_mul(u64::from(source_height))
        .saturating_mul(4);
    if source_pixel_bytes > source_budget {
        return Err(AssetError::BudgetExceeded(format!(
            "{label} source {}x{} requires {source_pixel_bytes} rgba bytes, max {source_budget}",
            source_width, source_height
        )));
    }
    let (width, height) = match policy {
        AssetResizePolicy::Original => (source_width, source_height),
        AssetResizePolicy::Fit1080p => fit_dimensions(source_width, source_height),
    };
    let output_pixel_bytes = u64::from(width)
        .saturating_mul(u64::from(height))
        .saturating_mul(4);
    let output_budget = decoded_byte_budget(limits);
    if output_pixel_bytes > output_budget {
        return Err(AssetError::BudgetExceeded(format!(
            "{label} {}x{} decodes to {output_pixel_bytes} rgba bytes, max {output_budget} per plugin",
            width, height
        )));
    }

    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    reader.limits(decode_limits);
    let image = reader.decode().map_err(|err| map_image_error(err, label))?;
    let has_alpha = format != image::ImageFormat::Jpeg && image.color().has_alpha();
    // Move existing Rgba8 buffers instead of cloning; premultiply only when alpha exists.
    let mut pixels = image.into_rgba8().into_raw();
    if has_alpha {
        premultiply_in_place(&mut pixels);
    }
    let pixels = if (width, height) == (source_width, source_height) {
        pixels
    } else {
        let source = image::RgbaImage::from_raw(source_width, source_height, pixels)
            .expect("decoded RGBA buffer matches its dimensions");
        image::imageops::resize(
            &source,
            width,
            height,
            image::imageops::FilterType::Lanczos3,
        )
        .into_raw()
    };
    Ok(DecodedAsset {
        width,
        height,
        layers: 1,
        pixels,
        delays_ms: Vec::new(),
    })
}

/// Maps GIF decode failures: `gif` memory-limit / OOM rejections surface as
/// [`AssetError::BudgetExceeded`]; everything else is corrupt input.
fn map_gif_error(err: gif::DecodingError, context: &str) -> AssetError {
    let is_budget = match &err {
        gif::DecodingError::Io(io) => io.kind() == std::io::ErrorKind::OutOfMemory,
        gif::DecodingError::Format(msg) => msg.to_string() == "memory limit reached",
    };
    if is_budget {
        AssetError::BudgetExceeded(format!("{context}: {err}"))
    } else {
        AssetError::Decode(format!("{context}: {err}"))
    }
}

/// Fits `width x height` proportionally (never upscaling) so `frames` RGBA8
/// slices fit within `budget_bytes`. Returns `None` if even 1x1 exceeds it.
fn fit_gif_dimensions(
    width: u32,
    height: u32,
    frames: usize,
    budget_bytes: u64,
) -> Option<(u32, u32)> {
    if width == 0 || height == 0 || frames == 0 {
        return None;
    }
    let bytes_per_pixel_total = 4u64.saturating_mul(frames as u64);
    let max_pixels_per_frame = budget_bytes / bytes_per_pixel_total;
    if max_pixels_per_frame == 0 {
        return None;
    }
    let src_pixels = u64::from(width) * u64::from(height);
    if src_pixels <= max_pixels_per_frame {
        return Some((width, height));
    }
    let scale = (max_pixels_per_frame as f64 / src_pixels as f64).sqrt();
    let mut target_w = (f64::from(width) * scale).floor().max(1.0) as u32;
    let mut target_h = (f64::from(height) * scale).floor().max(1.0) as u32;
    while u64::from(target_w) * u64::from(target_h) > max_pixels_per_frame {
        if target_w >= target_h && target_w > 1 {
            target_w -= 1;
        } else if target_h > 1 {
            target_h -= 1;
        } else {
            return None;
        }
    }
    Some((target_w, target_h))
}

/// Counts frames in a GIF without running LZW pixel decoding.
fn count_gif_frames(bytes: &[u8], source_budget: u64) -> Result<usize, AssetError> {
    let mut options = gif::DecodeOptions::new();
    options.skip_frame_decoding(true);
    if let Some(limit) = std::num::NonZeroU64::new(source_budget) {
        options.set_memory_limit(gif::MemoryLimit::Bytes(limit));
    }
    let mut decoder = options
        .read_info(bytes)
        .map_err(|err| map_gif_error(err, "gif"))?;
    let mut count = 0usize;
    while decoder
        .read_next_frame()
        .map_err(|err| map_gif_error(err, "gif frame"))?
        .is_some()
    {
        count += 1;
    }
    Ok(count)
}

/// Selects `max_layers` evenly distributed frames from `0..total` (always keeps frame 0).
fn keep_gif_frame(index: usize, total: usize, max_layers: usize) -> bool {
    if total <= max_layers {
        return true;
    }
    if max_layers == 0 {
        return false;
    }
    if index == 0 {
        return true;
    }
    let i = index as u64;
    let m = max_layers as u64;
    let t = total as u64;
    (i * m) / t != ((i - 1) * m) / t
}

/// Decodes an animated GIF into composited disposal-frame slices (spec §5.5). GIF alpha
/// is 1-bit, so compositing is an opaque replace; each slice is the fully composited
/// canvas, premultiplied, with delays clamped to `>= 16 ms`.
///
/// Under [`AssetResizePolicy::Fit1080p`], custom GIFs are also fitted to
/// `limits.max_array_layers` (even frame subsampling with merged delays) and
/// `limits.max_texture_bytes_per_plugin` (aspect-preserving downscale) so
/// real-world animations fit without raising the render-plane budgets.
fn decode_gif(
    bytes: &[u8],
    limits: &GpuLimits,
    policy: AssetResizePolicy,
) -> Result<DecodedAsset, AssetError> {
    ensure_compressed_input_within_cap(bytes.len())?;
    let source_budget = match policy {
        AssetResizePolicy::Original => decoded_byte_budget(limits),
        AssetResizePolicy::Fit1080p => MAX_SCALED_SOURCE_BYTES,
    };
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    if let Some(limit) = std::num::NonZeroU64::new(source_budget) {
        options.set_memory_limit(gif::MemoryLimit::Bytes(limit));
    }
    let mut decoder = options
        .read_info(bytes)
        .map_err(|err| map_gif_error(err, "gif"))?;

    let (canvas_w, canvas_h) = (u32::from(decoder.width()), u32::from(decoder.height()));
    if canvas_w == 0 || canvas_h == 0 {
        return Err(AssetError::Decode("gif canvas is empty".into()));
    }
    if canvas_w > MAX_ASSET_DIMENSION || canvas_h > MAX_ASSET_DIMENSION {
        return Err(AssetError::BudgetExceeded(format!(
            "gif canvas {canvas_w}x{canvas_h} exceeds max dimension {MAX_ASSET_DIMENSION}"
        )));
    }
    // Canvas ceiling BEFORE the canvas allocation: a declared 65535x65535 canvas is
    // ~17 GiB of RAM (u32 math would also overflow). Custom sources use bounded scratch;
    // the final per-plugin budget applies to the scaled slices below.
    let canvas_bytes = u64::from(canvas_w) * u64::from(canvas_h) * 4;
    if canvas_bytes > source_budget {
        return Err(AssetError::BudgetExceeded(format!(
            "gif canvas {canvas_w}x{canvas_h} decodes to {canvas_bytes} bytes, max {source_budget} per plugin"
        )));
    }
    let output_budget = decoded_byte_budget(limits);
    let max_layers = limits.max_array_layers as usize;
    let (total_frames, kept_limit, output_width, output_height) = match policy {
        AssetResizePolicy::Original => (None, max_layers, canvas_w, canvas_h),
        AssetResizePolicy::Fit1080p => {
            let total = count_gif_frames(bytes, source_budget)?;
            if total == 0 {
                return Err(AssetError::Decode("gif has no frames".into()));
            }
            if max_layers == 0 {
                return Err(AssetError::TooManyLayers(total));
            }
            let max_kept = total.min(max_layers);
            let (fit_w, fit_h) = fit_dimensions(canvas_w, canvas_h);
            let target_budget = if output_budget >= 2 * 1024 * 1024 {
                output_budget - CUSTOM_GIF_BUDGET_HEADROOM
            } else {
                output_budget
            };
            let slice_bytes = u64::from(fit_w)
                .saturating_mul(u64::from(fit_h))
                .saturating_mul(4);
            let max_frames_for_budget = target_budget
                .checked_div(slice_bytes)
                .map_or(0, |n| usize::try_from(n).unwrap_or(usize::MAX));
            if max_frames_for_budget >= max_kept {
                // Fits at <= 1080p dimensions and <= max_layers: no resize beyond Fit1080p.
                (Some(total), max_kept, fit_w, fit_h)
            } else if max_frames_for_budget >= MIN_SUBSAMPLED_GIF_FRAMES {
                // Prefer subsampling frames over resizing every frame so <= 1080p GIFs
                // keep native sharpness and skip CPU resampling entirely.
                (Some(total), max_frames_for_budget, fit_w, fit_h)
            } else {
                let (out_w, out_h) = fit_gif_dimensions(fit_w, fit_h, max_kept, target_budget)
                    .ok_or_else(|| {
                        AssetError::BudgetExceeded(format!(
                            "gif {canvas_w}x{canvas_h} ({max_kept} frames) cannot fit in {output_budget} bytes"
                        ))
                    })?;
                (Some(total), max_kept, out_w, out_h)
            }
        }
    };
    let output_slice_bytes = u64::from(output_width) * u64::from(output_height) * 4;
    if output_slice_bytes > output_budget {
        return Err(AssetError::BudgetExceeded(format!(
            "gif scaled canvas {output_width}x{output_height} requires {output_slice_bytes} bytes, max {output_budget} per plugin"
        )));
    }
    let stride = canvas_w as usize;
    let budget_usize = usize::try_from(output_budget).unwrap_or(usize::MAX);

    // Straight-alpha composite canvas; GIF alpha from `gif::ColorOutput::RGBA` is
    // strictly 1-bit (`0x00` or `0xFF`), and unwritten/cleared pixels are zeroed, so
    // `canvas` is already premultiplied at all times.
    let mut canvas = vec![0u8; stride * canvas_h as usize * 4];
    let mut snapshot: Vec<u8> = Vec::new();
    let mut pending_disposal: Option<(gif::DisposalMethod, u32, u32, u32, u32)> = None;
    let initial_cap = if total_frames.is_some() {
        kept_limit
            .saturating_mul(output_slice_bytes as usize)
            .min(budget_usize)
    } else {
        0
    };
    let mut slices: Vec<u8> = Vec::with_capacity(initial_cap);
    let mut delays_ms: Vec<u32> = Vec::with_capacity(kept_limit.min(max_layers));
    let mut frame_index = 0usize;
    let needs_resize = (output_width, output_height) != (canvas_w, canvas_h);

    while let Some(frame) = decoder
        .read_next_frame()
        .map_err(|err| map_gif_error(err, "gif frame"))?
    {
        // Apply the previous frame's disposal before compositing this one.
        if let Some((disposal, left, top, width, height)) = pending_disposal.take() {
            match disposal {
                gif::DisposalMethod::Background => {
                    clear_rect(&mut canvas, stride, canvas_h, left, top, width, height)
                }
                gif::DisposalMethod::Previous => canvas.clone_from(&snapshot),
                gif::DisposalMethod::Keep | gif::DisposalMethod::Any => {}
            }
        }
        if frame.dispose == gif::DisposalMethod::Previous {
            snapshot.clone_from(&canvas);
        }

        // Clip the frame rect to the canvas: malformed GIFs may overrun it.
        let (left, top) = (u32::from(frame.left), u32::from(frame.top));
        let frame_w = u32::from(frame.width) as usize;
        let width = (frame_w).min(canvas_w.saturating_sub(left) as usize);
        let height = u32::from(frame.height).min(canvas_h.saturating_sub(top)) as usize;
        let left_px = left as usize;
        let top_px = top as usize;
        let row_bytes = width * 4;
        if frame.transparent.is_none() {
            for y in 0..height {
                let src_start = y * frame_w * 4;
                let dst_start = ((top_px + y) * stride + left_px) * 4;
                canvas[dst_start..dst_start + row_bytes]
                    .copy_from_slice(&frame.buffer[src_start..src_start + row_bytes]);
            }
        } else {
            for y in 0..height {
                let src_start = y * frame_w * 4;
                let dst_start = ((top_px + y) * stride + left_px) * 4;
                let src_row = frame.buffer[src_start..src_start + row_bytes]
                    .as_chunks::<4>()
                    .0;
                let dst_row = canvas[dst_start..dst_start + row_bytes]
                    .as_chunks_mut::<4>()
                    .0;
                for (dst, src) in dst_row.iter_mut().zip(src_row) {
                    if src[3] != 0 {
                        *dst = *src; // 1-bit alpha: opaque replace, transparent keeps canvas
                    }
                }
            }
        }

        let delay_ms = u32::from(frame.delay)
            .saturating_mul(10)
            .max(MIN_GIF_SLICE_MS);
        let keep = match total_frames {
            Some(total) => keep_gif_frame(frame_index, total, kept_limit),
            None => true,
        };
        frame_index += 1;

        if keep {
            // Slice-accumulation ceiling BEFORE the extend (early exit, not after-cap):
            // bounds decode-time RAM for frame counts under `max_array_layers`, which
            // only fires after a full-canvas slice was already appended.
            if !needs_resize {
                let projected = slices.len().saturating_add(canvas.len());
                if projected > budget_usize {
                    return Err(AssetError::BudgetExceeded(format!(
                        "gif slices would reach {projected} bytes, max {output_budget} decoded per plugin"
                    )));
                }
                slices.extend_from_slice(&canvas);
            } else {
                let source = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(
                    canvas_w,
                    canvas_h,
                    &canvas[..],
                )
                .expect("composited GIF canvas matches its dimensions");
                let resized = image::imageops::resize(
                    &source,
                    output_width,
                    output_height,
                    image::imageops::FilterType::Triangle,
                );
                let slice = resized.as_raw();
                let projected = slices.len().saturating_add(slice.len());
                if projected > budget_usize {
                    return Err(AssetError::BudgetExceeded(format!(
                        "gif slices would reach {projected} bytes, max {output_budget} decoded per plugin"
                    )));
                }
                slices.extend_from_slice(slice);
            }
            delays_ms.push(delay_ms);
        } else if let Some(last) = delays_ms.last_mut() {
            *last = last.saturating_add(delay_ms);
        }
        pending_disposal = Some((frame.dispose, left, top, width as u32, height as u32));

        if delays_ms.len() > max_layers {
            return Err(AssetError::TooManyLayers(delays_ms.len()));
        }
    }

    if delays_ms.is_empty() {
        return Err(AssetError::Decode("gif has no frames".into()));
    }
    Ok(DecodedAsset {
        width: output_width,
        height: output_height,
        layers: delays_ms.len() as u32,
        pixels: slices,
        delays_ms,
    })
}

fn clear_rect(
    canvas: &mut [u8],
    stride: usize,
    canvas_h: u32,
    left: u32,
    top: u32,
    width: u32,
    height: u32,
) {
    let x_start = (left as usize).min(stride);
    let x_end = (left.saturating_add(width) as usize).min(stride);
    if x_start >= x_end {
        return;
    }
    let y_start = (top as usize).min(canvas_h as usize);
    let y_end = (top.saturating_add(height) as usize).min(canvas_h as usize);
    for y in y_start..y_end {
        let row = y * stride;
        canvas[(row + x_start) * 4..(row + x_end) * 4].fill(0);
    }
}

/// Picks the current 2D-array slice from monotonic `elapsed_ms`: modulo of the total
/// (clamped) cycle duration, latest-wins, zero allocation (spec §5.5).
pub fn select_gif_slice(elapsed_ms: u64, delays_ms: &[u32]) -> u32 {
    if delays_ms.is_empty() {
        return 0;
    }
    let clamped = |delay: u32| u64::from(delay.max(MIN_GIF_SLICE_MS));
    let total: u64 = delays_ms.iter().map(|&delay| clamped(delay)).sum();
    let t = elapsed_ms % total;
    let mut acc = 0u64;
    for (index, &delay) in delays_ms.iter().enumerate() {
        acc += clamped(delay);
        if t < acc {
            return index as u32;
        }
    }
    // Unreachable: `t < total` always lands in some slice window.
    (delays_ms.len() - 1) as u32
}

struct DecodeRequest {
    slot: usize,
    generation: u32,
    source: AssetSource,
    limits: GpuLimits,
    policy: AssetResizePolicy,
}

struct DecodeReport {
    slot: usize,
    generation: u32,
    result: Result<DecodedAsset, AssetError>,
}

/// Background decode thread: bounded request channel in, result channel out. Exits when
/// the manager drops its request sender (spec §5.5).
struct AssetWorker {
    requests: SyncSender<DecodeRequest>,
    results: Receiver<DecodeReport>,
}

impl AssetWorker {
    fn spawn() -> Self {
        let (requests, requests_rx) = sync_channel::<DecodeRequest>(8);
        let (results, results_rx) = channel::<DecodeReport>();
        thread::spawn(move || {
            for request in requests_rx {
                let result =
                    decode_asset_with_policy(&request.source, &request.limits, request.policy);
                if results
                    .send(DecodeReport {
                        slot: request.slot,
                        generation: request.generation,
                        result,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            requests,
            results: results_rx,
        }
    }
}

#[derive(PartialEq)]
enum SlotState {
    Empty,
    /// Decode enqueued on the [`AssetWorker`]; no texture yet.
    Decoding,
    /// Texture uploaded and live.
    Ready,
    /// Invalidated by device loss; re-decode queued or in flight.
    PendingReload,
    /// Decode or upload failed; the handle never resolves.
    Failed,
}

struct AssetSlot {
    state: SlotState,
    generation: u32,
    plugin_id: u32,
    /// Compressed source only — decoded RGBA is never retained (AM-29).
    source: Option<AssetSource>,
    policy: AssetResizePolicy,
    redecode_queued: bool,
    texture: Option<wgpu::Texture>,
    view: Option<wgpu::TextureView>,
    width: u32,
    height: u32,
    layers: u32,
    delays_ms: Vec<u32>,
    vram_bytes: usize,
    last_used: u64,
}

impl AssetSlot {
    fn empty() -> Self {
        Self {
            state: SlotState::Empty,
            generation: 0,
            plugin_id: 0,
            source: None,
            policy: AssetResizePolicy::Original,
            redecode_queued: false,
            texture: None,
            view: None,
            width: 0,
            height: 0,
            layers: 0,
            delays_ms: Vec::new(),
            vram_bytes: 0,
            last_used: 0,
        }
    }

    /// Frees the slot for re-allocation (LRU eviction); the next occupant bumps generation.
    fn release(&mut self) {
        self.state = SlotState::Empty;
        self.source = None;
        self.policy = AssetResizePolicy::Original;
        self.redecode_queued = false;
        self.texture = None;
        self.view = None;
        self.delays_ms.clear();
        self.vram_bytes = 0;
    }
}

/// Owns every GPU asset texture, enforces per-plugin and process VRAM budgets with LRU
/// eviction (AM-6), and re-decodes from compressed sources after `GpuDeviceLost` (AM-29).
/// Every method is off the hot path: request at load time, poll decoded results at frame
/// start (spec §5.5).
pub struct TextureManager {
    device: wgpu::Device,
    queue: wgpu::Queue,
    limits: GpuLimits,
    worker: AssetWorker,
    slots: Vec<AssetSlot>,
    resident_decoded_bytes: usize,
    use_counter: u64,
    last_decode_error: Option<AssetError>,
}

impl TextureManager {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, limits: GpuLimits) -> Self {
        Self {
            device: device.clone(),
            queue: queue.clone(),
            limits,
            worker: AssetWorker::spawn(),
            slots: Vec::new(),
            resident_decoded_bytes: 0,
            use_counter: 0,
            last_decode_error: None,
        }
    }

    /// Off the hot path: reserves a slot and enqueues the compressed decode on the
    /// [`AssetWorker`]. The returned handle resolves only once [`Self::poll_decoded`]
    /// has uploaded the asset.
    pub fn request_asset(&mut self, plugin_id: u32, source: AssetSource) -> TextureHandle {
        self.request_asset_with_policy(plugin_id, source, AssetResizePolicy::Original)
    }

    /// Requests an asset with an explicit decode policy for custom user files.
    pub fn request_asset_with_policy(
        &mut self,
        plugin_id: u32,
        source: AssetSource,
        policy: AssetResizePolicy,
    ) -> TextureHandle {
        let index = self.free_slot_index();
        let worker_source = source.clone();
        let last_used = self.next_use();
        let slot = &mut self.slots[index];
        slot.state = SlotState::Decoding;
        // Re-allocation invalidates handles from the slot's previous occupant.
        slot.generation += 1;
        slot.plugin_id = plugin_id;
        slot.source = Some(source);
        slot.policy = policy;
        slot.redecode_queued = false;
        slot.texture = None;
        slot.view = None;
        slot.delays_ms.clear();
        slot.vram_bytes = 0;
        slot.last_used = last_used;
        let generation = slot.generation;
        self.worker
            .requests
            .send(DecodeRequest {
                slot: index,
                generation,
                source: worker_source,
                limits: self.limits,
                policy,
            })
            .expect("asset worker is alive");
        TextureHandle {
            index: index as u32,
            generation,
        }
    }

    /// Non-blocking: uploads every asset the [`AssetWorker`] has finished decoding.
    /// The render thread calls this at frame start; decoded bytes are dropped
    /// immediately after `Queue::write_texture` (AM-29). Returns the first budget
    /// error encountered.
    pub fn poll_decoded(&mut self) -> Result<(), PipelineError> {
        let mut first_error: Option<PipelineError> = None;
        // Collect first: the receiver borrow must not overlap `self.upload(&mut self)`.
        let reports: Vec<DecodeReport> = self.worker.results.try_iter().collect();
        for report in reports {
            // Drop stale reports from evicted, superseded, or pre-device-loss decodes.
            let Some(slot) = self.slots.get(report.slot) else {
                continue;
            };
            if slot.state == SlotState::Empty || slot.generation != report.generation {
                continue;
            }
            match report.result {
                Err(AssetError::TooManyLayers(frames)) => {
                    self.slots[report.slot].state = SlotState::Failed;
                    if first_error.is_none() {
                        first_error = Some(PipelineError::AssetBudgetExceeded(
                            format!(
                                "gif has {frames} frames, max_array_layers is {}",
                                self.limits.max_array_layers
                            )
                            .into(),
                        ));
                    }
                }
                Err(AssetError::BudgetExceeded(msg)) => {
                    // Decode-time budget overruns surface as budget errors, never
                    // as corrupt-decode diagnostics (AssetError contract).
                    self.slots[report.slot].state = SlotState::Failed;
                    if first_error.is_none() {
                        first_error = Some(PipelineError::AssetBudgetExceeded(msg.into()));
                    }
                }
                Err(err) => {
                    self.slots[report.slot].state = SlotState::Failed;
                    self.last_decode_error = Some(err);
                }
                Ok(asset) => {
                    let byte_count = asset.pixels.len();
                    self.resident_decoded_bytes += byte_count;
                    let result = self.upload(report.slot, asset);
                    // AM-29: `upload` dropped the decoded buffer right after write_texture.
                    self.resident_decoded_bytes -= byte_count;
                    if let Err(err) = result {
                        self.slots[report.slot].state = SlotState::Failed;
                        if first_error.is_none() {
                            first_error = Some(err);
                        }
                    }
                }
            }
        }
        match first_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// Budget-checks, creates the texture, uploads the premultiplied bytes, and drops
    /// them immediately after `Queue::write_texture` — no RAM shadow (spec §5.5, AM-29).
    fn upload(&mut self, slot_index: usize, mut asset: DecodedAsset) -> Result<(), PipelineError> {
        let plugin_id = self.slots[slot_index].plugin_id;

        // Budget checks before any VRAM allocation (spec §5.5, AM-6).
        if asset.layers as usize > self.limits.max_array_layers as usize {
            return Err(PipelineError::AssetBudgetExceeded(
                format!(
                    "array layers {} exceed max_array_layers {}",
                    asset.layers, self.limits.max_array_layers
                )
                .into(),
            ));
        }
        let new_bytes = asset.pixels.len();
        let plugin_bytes: usize = self
            .slots
            .iter()
            .filter(|slot| slot.state == SlotState::Ready && slot.plugin_id == plugin_id)
            .map(|slot| slot.vram_bytes)
            .sum();
        if plugin_bytes + new_bytes > self.limits.max_texture_bytes_per_plugin {
            return Err(PipelineError::AssetBudgetExceeded(
                format!(
                    "plugin {plugin_id} would use {} bytes, max {} per plugin",
                    plugin_bytes + new_bytes,
                    self.limits.max_texture_bytes_per_plugin
                )
                .into(),
            ));
        }
        let total = self.total_vram();
        if total + new_bytes > self.limits.max_texture_bytes_process && !self.evict_lru(new_bytes) {
            return Err(PipelineError::AssetBudgetExceeded(
                format!(
                    "process would use {} bytes, max {}",
                    total + new_bytes,
                    self.limits.max_texture_bytes_process
                )
                .into(),
            ));
        }

        let (width, height, layers) = (asset.width, asset.height, asset.layers);
        let last_used = self.next_use();
        // wgpu has no array `TextureDimension`: `D2` with `depth_or_array_layers > 1`
        // is the 2D array texture.
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("greencam-asset"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            // COPY_SRC keeps assets readback-verifiable in headless tests.
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

        // write_texture row strides must be COPY_BYTES_PER_ROW_ALIGNMENT-aligned:
        // pad narrow rows once, at load time.
        let row_bytes = width as usize * 4;
        let row_stride = row_bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
        let padded: Vec<u8>;
        let data: &[u8] = if row_stride == row_bytes {
            &asset.pixels
        } else {
            padded = pad_rows(&asset.pixels, width, height, layers, row_stride);
            &padded
        };
        self.queue.write_texture(
            texture.as_image_copy(),
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row_stride as u32),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: layers,
            },
        );
        // Single submitter (AM-29): NO submit here. The queued write flushes with the
        // next `Queue::submit` — `RenderEngine::render_frame` submits exactly once per
        // frame, after this `poll_decoded` upload at frame start, so wgpu orders the
        // write ahead of that frame's encoder work (the same contract
        // `RenderEngine::upload_matte_mask` relies on). The slot becomes Ready below
        // and is consumed on subsequent frames; the only same-frame consumer path
        // (post-rebuild overlay refresh) registers and draws inside that same single
        // submit, where the write is flushed before the encoder executes.

        let delays_ms = std::mem::take(&mut asset.delays_ms);
        drop(asset); // AM-29: the decoded CPU bytes die here.

        let slot = &mut self.slots[slot_index];
        slot.state = SlotState::Ready;
        slot.texture = Some(texture);
        slot.view = Some(view);
        slot.width = width;
        slot.height = height;
        slot.layers = layers;
        slot.delays_ms = delays_ms;
        slot.vram_bytes = new_bytes;
        slot.last_used = last_used;
        Ok(())
    }

    /// Evicts oldest-loaded Ready slots until `new_bytes` fits under the process ceiling.
    /// Returns false when nothing evictable remains (the caller reports
    /// `AssetBudgetExceeded`) (spec §5.5, AM-6).
    fn evict_lru(&mut self, new_bytes: usize) -> bool {
        while self.total_vram() + new_bytes > self.limits.max_texture_bytes_process {
            let Some(victim) = self
                .slots
                .iter()
                .enumerate()
                .filter(|(_, slot)| slot.state == SlotState::Ready)
                .min_by_key(|(_, slot)| slot.last_used)
                .map(|(index, _)| index)
            else {
                return false;
            };
            self.slots[victim].release();
        }
        true
    }

    /// Resolves a generation-tagged handle; stale generations (device loss, eviction,
    /// slot re-allocation) resolve to `None` (spec §5.5).
    pub fn resolve(&self, handle: &TextureHandle) -> Option<AssetView<'_>> {
        let slot = self.slots.get(handle.index as usize)?;
        if slot.state != SlotState::Ready || slot.generation != handle.generation {
            return None;
        }
        Some(AssetView {
            texture: slot.texture.as_ref()?,
            view: slot.view.as_ref()?,
            width: slot.width,
            height: slot.height,
            layers: slot.layers,
            delays_ms: &slot.delays_ms,
        })
    }

    /// Off the hot path: evicts the slot matching both `handle.index` and
    /// `handle.generation`, dropping its cached texture/view and compressed
    /// source and decrementing live VRAM accounting. Returns `true` if a live
    /// slot matched.
    pub fn evict(&mut self, handle: &TextureHandle) -> bool {
        let Some(slot) = self.slots.get_mut(handle.index as usize) else {
            return false;
        };
        if slot.state == SlotState::Empty || slot.generation != handle.generation {
            return false;
        }
        // Bump generation so any in-flight DecodeReport for this evicted slot is dropped.
        slot.generation += 1;
        slot.release();
        true
    }

    /// Handle of a slot awaiting post-device-loss reload, if any.
    pub(crate) fn pending_reload_handle(&self, index: u32) -> Option<TextureHandle> {
        let slot = self.slots.get(index as usize)?;
        (slot.state == SlotState::PendingReload).then_some(TextureHandle {
            index,
            generation: slot.generation,
        })
    }

    /// The handle currently valid for a slot index, or `None` while the slot is not
    /// Ready (decoding, pending reload, failed, empty).
    pub fn current_handle(&self, index: u32) -> Option<TextureHandle> {
        let slot = self.slots.get(index as usize)?;
        (slot.state == SlotState::Ready).then_some(TextureHandle {
            index,
            generation: slot.generation,
        })
    }

    /// `GpuDeviceLost`: drops every texture, bumps generations so stale handles stay
    /// invalid, and re-enqueues each active compressed source to the [`AssetWorker`]
    /// for disk re-decode (AM-29). Re-uploads land on the rebuilt device after
    /// [`Self::rebind_device`].
    pub fn on_device_lost(&mut self) {
        for slot in &mut self.slots {
            match slot.state {
                SlotState::Ready | SlotState::PendingReload => {
                    slot.texture = None;
                    slot.view = None;
                    slot.generation += 1;
                    slot.state = SlotState::PendingReload;
                }
                // In-flight decode: bump generation and transition to PendingReload so
                // the old report is dropped and a fresh decode runs on the rebuilt device.
                SlotState::Decoding => {
                    slot.generation += 1;
                    slot.state = SlotState::PendingReload;
                }
                SlotState::Empty | SlotState::Failed => {}
            }
        }
        for index in 0..self.slots.len() {
            if self.slots[index].state == SlotState::PendingReload {
                self.enqueue_redecode(index);
            }
        }
    }

    /// Re-enqueues every invalidated slot for disk re-decode; idempotent for slots
    /// [`Self::on_device_lost`] already queued. Recovery calls this after rebuilding
    /// the device (spec §5.8 step 5).
    pub fn redecode_all_from_disk(&mut self) {
        for index in 0..self.slots.len() {
            if self.slots[index].state == SlotState::PendingReload {
                self.enqueue_redecode(index);
            }
        }
    }

    fn enqueue_redecode(&mut self, index: usize) {
        let slot = &mut self.slots[index];
        if slot.redecode_queued {
            return;
        }
        let Some(source) = slot.source.clone() else {
            return;
        };
        slot.redecode_queued = true;
        self.worker
            .requests
            .send(DecodeRequest {
                slot: index,
                generation: slot.generation,
                source,
                limits: self.limits,
                policy: slot.policy,
            })
            .expect("asset worker is alive");
    }

    /// Rebinds device/queue after a `GpuContext` rebuild so re-decoded assets upload
    /// onto the new device (spec §5.8 step 4).
    pub fn rebind_device(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        self.device = device.clone();
        self.queue = queue.clone();
    }

    /// Decoded RGBA bytes currently resident off-GPU. Always 0 once [`Self::poll_decoded`]
    /// has run: decoded buffers are dropped immediately after upload (AM-29).
    pub fn resident_decoded_bytes(&self) -> usize {
        self.resident_decoded_bytes
    }

    /// Total VRAM bytes held by ready textures.
    pub fn total_vram_bytes(&self) -> usize {
        self.total_vram()
    }

    /// Most recent decode failure (corrupt compressed bytes), for diagnostics.
    pub fn take_decode_error(&mut self) -> Option<AssetError> {
        self.last_decode_error.take()
    }

    fn total_vram(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| slot.state == SlotState::Ready)
            .map(|slot| slot.vram_bytes)
            .sum()
    }

    fn free_slot_index(&mut self) -> usize {
        if let Some(index) = self
            .slots
            .iter()
            .position(|slot| slot.state == SlotState::Empty)
        {
            return index;
        }
        self.slots.push(AssetSlot::empty());
        self.slots.len() - 1
    }

    fn next_use(&mut self) -> u64 {
        self.use_counter += 1;
        self.use_counter
    }
}

/// Re-lays out `pixels` with every row padded to `stride` bytes (write_texture alignment).
fn pad_rows(pixels: &[u8], width: u32, height: u32, layers: u32, stride: usize) -> Vec<u8> {
    let row_bytes = width as usize * 4;
    let total_rows = height as usize * layers as usize;
    let mut padded = vec![0u8; stride * total_rows];
    for row in 0..total_rows {
        let src_start = row * row_bytes;
        let dst_start = row * stride;
        padded[dst_start..dst_start + row_bytes]
            .copy_from_slice(&pixels[src_start..src_start + row_bytes]);
    }
    padded
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::GpuContext;
    use greencam_core::PipelineError;
    use std::borrow::Cow;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    // ------------------------------------------------------------------
    // Test helpers: encode compressed fixture bytes in-memory (never decoded shadow).
    // ------------------------------------------------------------------

    /// Encodes straight-alpha RGBA pixels as PNG bytes via the `image` crate.
    fn png_bytes(width: u32, height: u32, pixels: &[[u8; 4]]) -> Vec<u8> {
        use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};
        let flat: Vec<u8> = pixels.iter().flat_map(|p| p.iter().copied()).collect();
        let mut buf = Vec::new();
        PngEncoder::new(&mut buf)
            .write_image(&flat, width, height, ExtendedColorType::Rgba8)
            .expect("png encode");
        buf
    }

    /// Encodes 3-channel RGB pixels as JPEG bytes via the `image` crate (pure-Rust
    /// `jpeg-encoder` backend, M4 Task 4). JPEG carries no alpha channel.
    fn jpeg_bytes(width: u32, height: u32, rgb: &[[u8; 3]]) -> Vec<u8> {
        use image::{codecs::jpeg::JpegEncoder, ExtendedColorType, ImageEncoder};
        let flat: Vec<u8> = rgb.iter().flat_map(|p| p.iter().copied()).collect();
        let mut buf = Vec::new();
        JpegEncoder::new(&mut buf)
            .write_image(&flat, width, height, ExtendedColorType::Rgb8)
            .expect("jpeg encode");
        buf
    }

    /// Builds one fully-opaque GIF frame of a single color (local palette via `color_quant`).
    fn rgba_frame(
        width: u16,
        height: u16,
        color: [u8; 4],
        delay_10ms: u16,
        dispose: gif::DisposalMethod,
        left: u16,
        top: u16,
    ) -> gif::Frame<'static> {
        let mut pixels = vec![0u8; usize::from(width) * usize::from(height) * 4];
        for chunk in pixels.as_chunks_mut::<4>().0 {
            chunk.copy_from_slice(&color);
        }
        let mut frame = gif::Frame::from_rgba(width, height, &mut pixels);
        frame.delay = delay_10ms;
        frame.dispose = dispose;
        frame.left = left;
        frame.top = top;
        frame
    }

    /// Builds a solid indexed GIF frame without allocating an RGBA shadow.
    fn indexed_frame(width: u16, height: u16, palette: &[u8]) -> gif::Frame<'static> {
        gif::Frame {
            width,
            height,
            palette: Some(palette.to_vec()),
            buffer: Cow::Owned(vec![0; usize::from(width) * usize::from(height)]),
            ..Default::default()
        }
    }

    /// Encodes GIF frames onto a `width`x`height` canvas.
    fn gif_bytes(width: u16, height: u16, frames: &[gif::Frame<'static>]) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut encoder = gif::Encoder::new(&mut buf, width, height, &[]).expect("gif encoder");
            for frame in frames {
                encoder.write_frame(frame).expect("gif frame write");
            }
        }
        buf
    }

    /// Standard CRC-32 (reflected polynomial) for hand-built PNG chunk headers.
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        crc ^ 0xFFFF_FFFF
    }

    /// A PNG whose IHDR declares `width`x`height`: a real 1x1 PNG is encoded, then
    /// the IHDR dimensions are patched and the chunk CRC recomputed. The header
    /// parses cleanly (no truncated-stream EOF), so a bounded decoder must reject
    /// the declared size from metadata alone, before any OOM-scale pixel buffer
    /// exists.
    fn png_with_declared_dimensions(width: u32, height: u32) -> Vec<u8> {
        let mut buf = png_bytes(1, 1, &[[0, 0, 0, 255]]);
        // IHDR layout: signature 0..8, length 8..12, type 12..16, data 16..29,
        // CRC 29..33 (CRC covers type + data).
        assert_eq!(&buf[12..16], b"IHDR", "unexpected PNG chunk layout");
        buf[16..20].copy_from_slice(&width.to_be_bytes());
        buf[20..24].copy_from_slice(&height.to_be_bytes());
        let crc = crc32(&buf[12..29]);
        buf[29..33].copy_from_slice(&crc.to_be_bytes());
        buf
    }

    /// A GIF whose logical screen descriptor declares `width`x`height`: a real tiny
    /// GIF is encoded, then the LSD canvas (signature 0..6, width 6..8 LE, height
    /// 8..10 LE) is patched. The header parses cleanly; the canvas check must reject
    /// the declared size before allocating the canvas vec.
    fn gif_with_declared_canvas(width: u16, height: u16) -> Vec<u8> {
        let mut buf = gif_bytes(
            1,
            1,
            &[rgba_frame(
                1,
                1,
                [255, 0, 0, 255],
                1,
                gif::DisposalMethod::Keep,
                0,
                0,
            )],
        );
        assert_eq!(&buf[..6], b"GIF89a", "unexpected GIF signature");
        buf[6..8].copy_from_slice(&width.to_le_bytes());
        buf[8..10].copy_from_slice(&height.to_le_bytes());
        buf
    }

    /// Headless readback: copies every array layer of `texture` into one 256-aligned
    /// buffer and returns the `width*height*layers` RGBA pixels, row-major, layer-major.
    fn readback_rgba(
        ctx: &GpuContext,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
        layers: u32,
    ) -> Vec<[u8; 4]> {
        let device = ctx.device();
        let queue = ctx.queue();
        let stride =
            (width as usize * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test-texture-readback"),
            size: (stride * height as usize * layers as usize) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-texture-readback-encoder"),
        });
        for layer in 0..layers {
            let mut source = texture.as_image_copy();
            source.origin = wgpu::Origin3d {
                x: 0,
                y: 0,
                z: layer,
            };
            encoder.copy_texture_to_buffer(
                source,
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: (layer as usize * stride * height as usize) as u64,
                        bytes_per_row: Some(stride as u32),
                        rows_per_image: Some(height),
                    },
                },
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
        }
        queue.submit([encoder.finish()]);

        let ready = Arc::new(AtomicBool::new(false));
        let ready_cb = Arc::clone(&ready);
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |res| {
                ready_cb.store(true, Ordering::Release);
                let _ = tx.send(res);
            });
        while !ready.load(Ordering::Acquire) {
            let _ = device.poll(wgpu::PollType::Poll);
        }
        rx.recv().expect("map callback").expect("map ok");

        let mapped = readback.slice(..).get_mapped_range().expect("mapped");
        let mut pixels = Vec::with_capacity((width * height * layers) as usize);
        for layer in 0..layers as usize {
            let base = layer * stride * height as usize;
            for y in 0..height as usize {
                let row = &mapped[base + y * stride..base + y * stride + width as usize * 4];
                for x in 0..width as usize {
                    pixels.push([row[x * 4], row[x * 4 + 1], row[x * 4 + 2], row[x * 4 + 3]]);
                }
            }
        }
        drop(mapped);
        readback.unmap();
        pixels
    }

    /// Non-blocking poll loop until the slot behind `index` is Ready (worker decode is async).
    fn wait_ready(mgr: &mut TextureManager, index: u32) {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Err(err) = mgr.poll_decoded() {
                panic!("poll_decoded failed while waiting for slot {index}: {err}");
            }
            if mgr.current_handle(index).is_some() {
                assert_eq!(
                    mgr.resident_decoded_bytes(),
                    0,
                    "decoded bytes dropped after upload"
                );
                return;
            }
            assert!(Instant::now() < deadline, "slot {index} never became ready");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn assert_budget_exceeded(err: &PipelineError, contains: &str) {
        match err {
            PipelineError::AssetBudgetExceeded(msg) => {
                assert!(
                    msg.contains(contains),
                    "budget message {msg:?} should mention {contains:?}"
                );
            }
            other => panic!("expected AssetBudgetExceeded, got {other}"),
        }
    }

    // ------------------------------------------------------------------
    // Unit tests: decode + slice selection (no GPU)
    // ------------------------------------------------------------------

    #[test]
    fn png_decode_premultiplies_alpha_in_srgb_space() {
        // Straight-alpha 2x2: half-transparent red, fully transparent, opaque white, dark partial.
        let straight: [[u8; 4]; 4] = [
            [200, 100, 50, 128],
            [10, 20, 30, 0],
            [255, 255, 255, 255],
            [0, 0, 0, 64],
        ];
        let png = png_bytes(2, 2, &straight);
        let asset = decode_asset(
            &AssetSource::EncodedPngBytes(Arc::from(png)),
            &GpuLimits::default(),
        )
        .expect("png decode");

        assert_eq!((asset.width, asset.height, asset.layers), (2, 2, 1));
        assert_eq!(asset.pixels.len(), 16);
        assert!(asset.delays_ms.is_empty(), "PNG has no slice delays");

        let px = |i: usize| {
            [
                asset.pixels[i * 4],
                asset.pixels[i * 4 + 1],
                asset.pixels[i * 4 + 2],
                asset.pixels[i * 4 + 3],
            ]
        };

        // rgb_out = linear_to_srgb(srgb_to_linear(rgb) * alpha), alpha = 128/255.
        // Hand-computed reference: (200,100,50)*0.50196 in linear -> sRGB -> ~ (147,72,34).
        let p0 = px(0);
        let straight0 = straight[0];
        assert!(
            p0.iter().zip(&straight0).any(|(a, b)| a.abs_diff(*b) > 2),
            "premultiplied rgb {p0:?} must differ from straight {straight0:?}"
        );
        for (actual, expected) in p0.iter().zip([147u8, 72, 34, 128]) {
            assert!(
                actual.abs_diff(expected) <= 2,
                "pixel 0: got {p0:?}, expected ~{expected}"
            );
        }
        // Fully transparent stays fully transparent.
        assert_eq!(px(1), [0, 0, 0, 0]);
        // Fully opaque is untouched.
        assert_eq!(px(2), [255, 255, 255, 255]);
        // Black partial stays black.
        assert_eq!(px(3), [0, 0, 0, 64]);
    }

    #[test]
    fn jpeg_decode_yields_opaque_rgba8_from_bytes_and_file() {
        // Flat 4x3 RGB: JPEG is lossy, so allow a small per-channel tolerance, but
        // alpha must be exactly 255 everywhere (JPEG has no alpha channel) and the
        // premultiply step is a no-op on opaque pixels.
        let rgb = [[120u8, 121, 122]; 4 * 3];
        let jpeg = jpeg_bytes(4, 3, &rgb);
        let asset = decode_asset(
            &AssetSource::EncodedJpegBytes(Arc::from(jpeg.clone())),
            &GpuLimits::default(),
        )
        .expect("jpeg decode");

        assert_eq!((asset.width, asset.height, asset.layers), (4, 3, 1));
        assert_eq!(asset.pixels.len(), 4 * 3 * 4);
        assert!(asset.delays_ms.is_empty(), "JPEG has no slice delays");
        for px in asset.pixels.as_chunks::<4>().0 {
            assert_eq!(px[3], 255, "JPEG alpha must be opaque");
            for (actual, expected) in px.iter().zip([120u8, 121, 122]) {
                assert!(
                    actual.abs_diff(expected) <= 4,
                    "lossy rgb {px:?} vs ~{expected}"
                );
            }
        }

        // Same bytes through the disk path (JpegFile): file read + re-decode share
        // the pinned-format decoder and produce identical output.
        let path = std::env::temp_dir().join(format!(
            "greencam-jpeg-file-test-{}-jpg",
            std::process::id()
        ));
        std::fs::write(&path, &jpeg).expect("write jpeg fixture");
        let from_file = decode_asset(&AssetSource::JpegFile(path.clone()), &GpuLimits::default())
            .expect("jpeg file decode");
        std::fs::remove_file(&path).ok();
        assert_eq!(
            (from_file.width, from_file.height, from_file.layers),
            (4, 3, 1)
        );
        assert_eq!(from_file.pixels, asset.pixels);
    }

    #[test]
    fn jpeg_and_png_decode_errors_name_their_format() {
        // Corrupt JPEG bytes: decode failure must name "jpeg".
        let mut corrupt = jpeg_bytes(4, 4, &[[7u8, 8, 9]; 16]);
        corrupt.truncate(corrupt.len() / 2); // chop the entropy stream
        let err = decode_asset(
            &AssetSource::EncodedJpegBytes(Arc::from(corrupt)),
            &GpuLimits::default(),
        )
        .expect_err("truncated jpeg");
        match err {
            AssetError::Decode(msg) => {
                assert!(msg.contains("jpeg"), "message {msg:?} must name jpeg")
            }
            other => panic!("expected Decode, got {other:?}"),
        }

        // Wrong format: PNG bytes through the JPEG path must fail naming "jpeg"...
        let png = png_bytes(2, 2, &[[1, 2, 3, 255]; 4]);
        let err = decode_asset(
            &AssetSource::EncodedJpegBytes(Arc::from(png)),
            &GpuLimits::default(),
        )
        .expect_err("png bytes are not jpeg");
        match err {
            AssetError::Decode(msg) => {
                assert!(msg.contains("jpeg"), "message {msg:?} must name jpeg")
            }
            other => panic!("expected Decode, got {other:?}"),
        }
        // ...and JPEG bytes through the PNG path must fail naming "png".
        let jpeg = jpeg_bytes(2, 2, &[[1, 2, 3]; 4]);
        let err = decode_asset(
            &AssetSource::EncodedPngBytes(Arc::from(jpeg)),
            &GpuLimits::default(),
        )
        .expect_err("jpeg bytes are not png");
        match err {
            AssetError::Decode(msg) => {
                assert!(msg.contains("png"), "message {msg:?} must name png")
            }
            other => panic!("expected Decode, got {other:?}"),
        }
    }

    #[test]
    fn gif_decode_composites_disposal_frames_and_clamps_delays() {
        // 4x2 canvas: f0 full red (delay 0 -> clamp 16, Keep);
        // f1 left-half green (delay 0 -> clamp 16, Background -> clears left half before f2);
        // f2 right-half blue (delay 5 -> 50 ms, Keep).
        let gif = gif_bytes(
            4,
            2,
            &[
                rgba_frame(4, 2, [255, 0, 0, 255], 0, gif::DisposalMethod::Keep, 0, 0),
                rgba_frame(
                    2,
                    2,
                    [0, 255, 0, 255],
                    0,
                    gif::DisposalMethod::Background,
                    0,
                    0,
                ),
                rgba_frame(2, 2, [0, 0, 255, 255], 5, gif::DisposalMethod::Keep, 2, 0),
            ],
        );
        let asset = decode_asset(
            &AssetSource::EncodedGifBytes(Arc::from(gif)),
            &GpuLimits::default(),
        )
        .expect("gif decode");

        assert_eq!((asset.width, asset.height), (4, 2));
        assert_eq!(asset.layers, 3);
        assert_eq!(
            asset.delays_ms,
            vec![16, 16, 50],
            "delays clamped to >= 16 ms"
        );
        assert_eq!(asset.pixels.len(), 3 * 4 * 2 * 4);

        // Pixel accessor: slice-major, row-major over the 4x2 canvas.
        let pixel = |slice: usize, idx: usize| {
            let base = slice * 32 + idx * 4;
            [
                asset.pixels[base],
                asset.pixels[base + 1],
                asset.pixels[base + 2],
                asset.pixels[base + 3],
            ]
        };
        // Slice 0: fully composited red frame.
        for idx in 0..8 {
            assert_eq!(pixel(0, idx), [255, 0, 0, 255], "slice 0 pixel {idx}");
        }
        // Slice 1: left half (x 0..2) green over red, right half still red (Keep disposal).
        for &idx in &[0, 1, 4, 5] {
            assert_eq!(pixel(1, idx), [0, 255, 0, 255], "slice 1 left pixel {idx}");
        }
        for &idx in &[2, 3, 6, 7] {
            assert_eq!(pixel(1, idx), [255, 0, 0, 255], "slice 1 right pixel {idx}");
        }
        // Slice 2: Background disposal cleared the left half to transparent, right half blue.
        for &idx in &[0, 1, 4, 5] {
            assert_eq!(
                pixel(2, idx),
                [0, 0, 0, 0],
                "slice 2 cleared left pixel {idx}"
            );
        }
        for &idx in &[2, 3, 6, 7] {
            assert_eq!(pixel(2, idx), [0, 0, 255, 255], "slice 2 right pixel {idx}");
        }
    }

    #[test]
    fn gif_decode_rejects_more_frames_than_max_array_layers() {
        let frames: Vec<gif::Frame<'static>> = (0..65)
            .map(|i| {
                rgba_frame(
                    8,
                    8,
                    [i as u8, 0, 0, 255],
                    1,
                    gif::DisposalMethod::Keep,
                    0,
                    0,
                )
            })
            .collect();
        let gif = gif_bytes(8, 8, &frames);
        let err = decode_asset(
            &AssetSource::EncodedGifBytes(Arc::from(gif)),
            &GpuLimits::default(),
        )
        .expect_err("65 frames exceed max_array_layers 64");
        assert_eq!(err, AssetError::TooManyLayers(65));
    }

    #[test]
    fn fit_dimensions_respects_1080p_without_upscaling() {
        assert_eq!(fit_dimensions(3840, 2160), (1920, 1080));
        assert_eq!(fit_dimensions(2160, 3840), (608, 1080));
        assert_eq!(fit_dimensions(100, 50), (100, 50));
    }

    #[test]
    fn custom_png_fit_1080p_decodes_before_final_budget_check() {
        let width = 3200;
        let height = 3200;
        let pixels = vec![[10, 20, 30, 255]; (width * height) as usize];
        let png = png_bytes(width, height, &pixels);
        let source = AssetSource::EncodedPngBytes(Arc::from(png));

        assert!(matches!(
            decode_asset(&source, &GpuLimits::default()),
            Err(AssetError::BudgetExceeded(_))
        ));
        let scaled =
            decode_asset_with_policy(&source, &GpuLimits::default(), AssetResizePolicy::Fit1080p)
                .expect("custom PNG scales before the final budget check");
        assert_eq!((scaled.width, scaled.height), (1080, 1080));
        assert_eq!(scaled.pixels.len(), 1080 * 1080 * 4);
    }

    #[test]
    fn custom_gif_fit_1080p_scales_composited_frames() {
        let width = 2000;
        let height = 2000;
        let frames = [
            rgba_frame(
                width,
                height,
                [255, 0, 0, 255],
                1,
                gif::DisposalMethod::Keep,
                0,
                0,
            ),
            rgba_frame(
                width,
                height,
                [0, 255, 0, 255],
                5,
                gif::DisposalMethod::Keep,
                0,
                0,
            ),
        ];
        let gif = gif_bytes(width, height, &frames);
        let source = AssetSource::EncodedGifBytes(Arc::from(gif));
        let limits = GpuLimits {
            max_texture_bytes_per_plugin: 12 * 1024 * 1024,
            ..GpuLimits::default()
        };

        assert!(matches!(
            decode_asset(&source, &limits),
            Err(AssetError::BudgetExceeded(_))
        ));
        let scaled = decode_asset_with_policy(&source, &limits, AssetResizePolicy::Fit1080p)
            .expect("custom GIF scales before the final budget check");
        assert_eq!((scaled.width, scaled.height), (1080, 1080));
        assert_eq!(scaled.layers, 2);
        assert_eq!(scaled.delays_ms, vec![16, 50]);
        assert_eq!(scaled.pixels.len(), 2 * 1080 * 1080 * 4);
    }

    #[test]
    fn gif_decode_enforces_the_shared_dimension_cap() {
        let gif = gif_with_declared_canvas(20_000, 1);
        for policy in [AssetResizePolicy::Original, AssetResizePolicy::Fit1080p] {
            let err = decode_asset_with_policy(
                &AssetSource::EncodedGifBytes(Arc::from(gif.clone())),
                &GpuLimits::default(),
                policy,
            )
            .expect_err("GIF canvas side exceeds MAX_ASSET_DIMENSION");
            assert!(
                matches!(err, AssetError::BudgetExceeded(_)),
                "dimension overrun must be a budget error, got {err:?}"
            );
        }
    }

    #[test]
    fn custom_gif_frame_limit_uses_the_scaled_source_budget() {
        // A solid indexed frame keeps the fixture small while its RGBA output is
        // 51,840,000 bytes: above gif 0.13's independent 50,000,000-byte default,
        // but below the custom 256 MiB scratch allowance.
        let frame = indexed_frame(3600, 3600, &[255, 0, 0]);
        let gif = gif_bytes(3600, 3600, &[frame]);
        let scaled = decode_asset_with_policy(
            &AssetSource::EncodedGifBytes(Arc::from(gif)),
            &GpuLimits::default(),
            AssetResizePolicy::Fit1080p,
        )
        .expect("custom GIF frame limit must come from the decode policy");
        assert_eq!((scaled.width, scaled.height), (1080, 1080));
        assert_eq!(scaled.layers, 1);
    }

    #[test]
    fn gif_decode_clips_overrunning_frame_using_source_stride() {
        // Frame is 4x2 (row 0 = red, row 1 = green) on a 2x2 canvas: clipping
        // width to 2 must still read row 1 from source offset 4*4, not 2*4.
        let mut pixels = vec![0u8; 4 * 2 * 4];
        for x in 0..4 {
            pixels[x * 4..x * 4 + 4].copy_from_slice(&[255, 0, 0, 255]);
            pixels[(4 + x) * 4..(4 + x) * 4 + 4].copy_from_slice(&[0, 255, 0, 255]);
        }
        let mut frame = gif::Frame::from_rgba(4, 2, &mut pixels);
        frame.delay = 2;
        frame.dispose = gif::DisposalMethod::Keep;
        let gif = gif_bytes(2, 2, &[frame]);

        let decoded = decode_asset_with_policy(
            &AssetSource::EncodedGifBytes(Arc::from(gif)),
            &GpuLimits::default(),
            AssetResizePolicy::Fit1080p,
        )
        .expect("clipped GIF frame decodes");
        assert_eq!((decoded.width, decoded.height, decoded.layers), (2, 2, 1));
        assert_eq!(&decoded.pixels[0..4], &[255, 0, 0, 255]);
        assert_eq!(&decoded.pixels[4..8], &[255, 0, 0, 255]);
        assert_eq!(&decoded.pixels[8..12], &[0, 255, 0, 255]);
        assert_eq!(&decoded.pixels[12..16], &[0, 255, 0, 255]);
    }

    #[test]
    fn custom_gif_subsamples_frames_before_resizing_under_budget() {
        // 120x120 x 44 frames = 2,534,400 B (> 2 MiB budget), already <= 1080p.
        // Because 31 frames fit in (2 MiB - 256 KiB) at native 120x120
        // (>= MIN_SUBSAMPLED_GIF_FRAMES), Fit1080p subsamples frames and skips
        // CPU resampling completely.
        let frames: Vec<gif::Frame<'static>> = (0..44)
            .map(|i| {
                let mut f = indexed_frame(120, 120, &[i as u8 * 5, 100, 200]);
                f.delay = 7;
                f
            })
            .collect();
        let gif = gif_bytes(120, 120, &frames);
        let source = AssetSource::EncodedGifBytes(Arc::from(gif));
        let limits = GpuLimits {
            max_texture_bytes_per_plugin: 2 * 1024 * 1024,
            ..GpuLimits::default()
        };

        assert!(matches!(
            decode_asset(&source, &limits),
            Err(AssetError::BudgetExceeded(_))
        ));
        let fitted = decode_asset_with_policy(&source, &limits, AssetResizePolicy::Fit1080p)
            .expect("Fit1080p subsamples GIF frames to fit without resizing");
        assert_eq!((fitted.width, fitted.height), (120, 120));
        assert_eq!(fitted.layers, 31);
        assert!(fitted.pixels.len() <= limits.max_texture_bytes_per_plugin);
        assert_eq!(fitted.delays_ms.iter().sum::<u32>(), 44 * 70);
    }

    #[test]
    fn custom_gif_scales_down_when_subsampling_would_drop_too_many_frames() {
        // 240x240 x 20 frames = 4,608,000 B (> 1 MiB budget); only 4 native frames
        // fit (< MIN_SUBSAMPLED_GIF_FRAMES), so Fit1080p scales dimensions instead.
        let frames: Vec<gif::Frame<'static>> = (0..20)
            .map(|i| {
                let mut f = indexed_frame(240, 240, &[i as u8 * 10, 100, 200]);
                f.delay = 5;
                f
            })
            .collect();
        let gif = gif_bytes(240, 240, &frames);
        let source = AssetSource::EncodedGifBytes(Arc::from(gif));
        let limits = GpuLimits {
            max_texture_bytes_per_plugin: 1024 * 1024,
            ..GpuLimits::default()
        };

        let scaled = decode_asset_with_policy(&source, &limits, AssetResizePolicy::Fit1080p)
            .expect("Fit1080p scales GIF frames when few native frames fit");
        assert_eq!(scaled.layers, 20);
        assert_eq!(scaled.width, scaled.height);
        assert!(scaled.width < 240);
        assert!(scaled.pixels.len() <= limits.max_texture_bytes_per_plugin);
        assert_eq!(scaled.delays_ms.iter().sum::<u32>(), 20 * 50);
    }

    #[test]
    fn custom_gif_subsamples_frames_over_max_array_layers_preserving_duration() {
        let frames: Vec<gif::Frame<'static>> = (0..100)
            .map(|i| {
                let mut f = indexed_frame(8, 8, &[i as u8 * 2, 50, 150]);
                f.delay = 5;
                f
            })
            .collect();
        let gif = gif_bytes(8, 8, &frames);
        let source = AssetSource::EncodedGifBytes(Arc::from(gif));
        let limits = GpuLimits::default();

        assert_eq!(
            decode_asset(&source, &limits).unwrap_err(),
            AssetError::TooManyLayers(65)
        );
        let fitted = decode_asset_with_policy(&source, &limits, AssetResizePolicy::Fit1080p)
            .expect("Fit1080p caps GIF frames to max_array_layers");
        assert_eq!((fitted.width, fitted.height), (8, 8));
        assert_eq!(fitted.layers, limits.max_array_layers);
        assert_eq!(fitted.delays_ms.iter().sum::<u32>(), 100 * 50);
    }

    #[test]
    fn custom_scaled_png_policy_survives_device_redecode() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let mut mgr = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());
        let width = 2560;
        let height = 1440;
        let pixels = vec![[10, 20, 30, 255]; (width * height) as usize];
        let png = png_bytes(width, height, &pixels);
        let handle = mgr.request_asset_with_policy(
            1,
            AssetSource::EncodedPngBytes(Arc::from(png)),
            AssetResizePolicy::Fit1080p,
        );
        wait_ready(&mut mgr, handle.index);
        {
            let view = mgr.resolve(&handle).expect("scaled PNG ready");
            assert_eq!((view.width, view.height), (1920, 1080));
        }

        mgr.on_device_lost();
        mgr.redecode_all_from_disk();
        wait_ready(&mut mgr, handle.index);
        let refreshed = mgr.current_handle(handle.index).expect("re-uploaded");
        let view = mgr.resolve(&refreshed).expect("restored scaled PNG");
        assert_eq!((view.width, view.height), (1920, 1080));
    }

    // ------------------------------------------------------------------
    // Review fix A (defect 1): bounded decode budgets — every rejection below
    // fires before any OOM-scale allocation.
    // ------------------------------------------------------------------

    #[test]
    fn png_decode_rejects_oversized_declared_dimensions_before_allocating() {
        // 40000x40000 exceeds MAX_ASSET_DIMENSION: the strict image-crate dimension
        // check fires on the patched IHDR header alone — a 6.4 GiB pixel buffer is
        // never allocated (the fixture carries only a 1x1 pixel payload).
        let png = png_with_declared_dimensions(40_000, 40_000);
        let err = decode_asset(
            &AssetSource::EncodedPngBytes(Arc::from(png)),
            &GpuLimits::default(),
        )
        .expect_err("40000x40000 exceeds MAX_ASSET_DIMENSION");
        assert!(
            matches!(err, AssetError::BudgetExceeded(_)),
            "dimension overrun must be a budget error, got {err:?}"
        );

        // 16384x16384 fits the dimension cap but declares 1 GiB of RGBA: the
        // max_alloc reserve fires on the declared output size before the decoder
        // allocates the pixel buffer (only a row-sized unfilter buffer exists).
        let png = png_with_declared_dimensions(MAX_ASSET_DIMENSION, MAX_ASSET_DIMENSION);
        let err = decode_asset(
            &AssetSource::EncodedPngBytes(Arc::from(png)),
            &GpuLimits::default(),
        )
        .expect_err("16384x16384 RGBA exceeds the per-plugin decode budget");
        assert!(
            matches!(err, AssetError::BudgetExceeded(_)),
            "declared-size overrun must be a budget error, got {err:?}"
        );
    }

    #[test]
    fn png_decode_rejects_rgba_expansion_over_plugin_budget() {
        // A 3-byte-per-pixel source within the budget expands past it at to_rgba8:
        // 3200x3000 RGB declares 28.8 MiB (under the 32 MiB ceiling, so the decoder's
        // own reserve passes) but decodes to 38.4 MiB RGBA — the explicit RGBA8 check
        // must reject before to_rgba8 allocates.
        use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};
        let pixels = vec![[10, 20, 30u8]; 3200 * 3000];
        let flat: Vec<u8> = pixels.iter().flat_map(|p| p.iter().copied()).collect();
        let mut buf = Vec::new();
        PngEncoder::new(&mut buf)
            .write_image(&flat, 3200, 3000, ExtendedColorType::Rgb8)
            .expect("rgb png encode");
        let err = decode_asset(
            &AssetSource::EncodedPngBytes(Arc::from(buf)),
            &GpuLimits::default(),
        )
        .expect_err("38.4 MiB RGBA exceeds the 32 MiB per-plugin budget");
        assert!(
            matches!(err, AssetError::BudgetExceeded(_)),
            "rgba expansion overrun must be a budget error, got {err:?}"
        );
    }

    #[test]
    fn jpeg_decode_rejects_rgba_expansion_over_plugin_budget() {
        // Every baseline JPEG is 3-channel RGB: 64x64 declares 12,288 source bytes
        // (under a 14,000-byte ceiling, so the decoder's own reserve passes) but
        // expands to 16,384 RGBA bytes at to_rgba8 — the explicit RGBA8 check must
        // reject before to_rgba8 allocates, naming "jpeg".
        let jpeg = jpeg_bytes(64, 64, &[[10, 20, 30]; 64 * 64]);
        let limits = GpuLimits {
            max_texture_bytes_per_plugin: 14_000,
            ..GpuLimits::default()
        };
        let err = decode_asset(&AssetSource::EncodedJpegBytes(Arc::from(jpeg)), &limits)
            .expect_err("16,384 RGBA bytes exceed the 14,000-byte budget");
        match err {
            AssetError::BudgetExceeded(msg) => assert!(
                msg.contains("jpeg"),
                "budget message {msg:?} must name jpeg"
            ),
            other => panic!("expected BudgetExceeded, got {other:?}"),
        }
    }

    #[test]
    fn gif_decode_rejects_huge_declared_canvas_before_allocating() {
        // 65535x65535 declared canvas = ~17 GiB: the u64 canvas check fires before
        // the vec![0u8; w*h*4] allocation (u32 math would also overflow). The
        // patched-header fixture parses cleanly through read_info, so the rejection
        // provably happens at the canvas budget check, not at stream EOF.
        let gif = gif_with_declared_canvas(65_535, 65_535);
        let err = decode_asset(
            &AssetSource::EncodedGifBytes(Arc::from(gif)),
            &GpuLimits::default(),
        )
        .expect_err("65535x65535 canvas exceeds the per-plugin decode budget");
        assert!(
            matches!(err, AssetError::BudgetExceeded(_)),
            "canvas overrun must be a budget error, got {err:?}"
        );

        // Scaled budget: a valid tiny GIF whose 64-byte canvas exceeds a 32-byte
        // per-plugin ceiling is rejected before the canvas allocation too.
        let gif = gif_bytes(
            4,
            4,
            &[rgba_frame(
                4,
                4,
                [255, 0, 0, 255],
                1,
                gif::DisposalMethod::Keep,
                0,
                0,
            )],
        );
        let limits = GpuLimits {
            max_texture_bytes_per_plugin: 32,
            ..GpuLimits::default()
        };
        let err = decode_asset(&AssetSource::EncodedGifBytes(Arc::from(gif)), &limits)
            .expect_err("64-byte canvas exceeds the 32-byte budget");
        assert!(
            matches!(err, AssetError::BudgetExceeded(_)),
            "canvas overrun must be a budget error, got {err:?}"
        );
    }

    #[test]
    fn gif_decode_bounded_by_byte_budget_before_slice_accumulation() {
        // 10 frames x 16x16 (1 KiB/slice) under a 4 KiB per-plugin ceiling: the
        // accumulation check fires at frame 5 BEFORE its slice is appended — frames
        // 6..=10 are never decoded, and the 64-frame TooManyLayers cap (far away)
        // stays authoritative for frame count only.
        let frames: Vec<gif::Frame<'static>> = (0..10)
            .map(|i| {
                rgba_frame(
                    16,
                    16,
                    [i as u8, 0, 0, 255],
                    1,
                    gif::DisposalMethod::Keep,
                    0,
                    0,
                )
            })
            .collect();
        let gif = gif_bytes(16, 16, &frames);
        let limits = GpuLimits {
            max_texture_bytes_per_plugin: 4 * 1024,
            ..GpuLimits::default()
        };
        let err = decode_asset(&AssetSource::EncodedGifBytes(Arc::from(gif)), &limits)
            .expect_err("slice accumulation exceeds the 4 KiB budget");
        match err {
            AssetError::BudgetExceeded(msg) => assert!(
                msg.contains("4096"),
                "budget message {msg:?} should mention the 4096-byte ceiling"
            ),
            other => panic!("expected BudgetExceeded, got {other:?}"),
        }
    }

    #[test]
    fn compressed_input_over_cap_rejected_before_decode() {
        // MAX_ASSET_COMPRESSED_BYTES + 1 synthetic bytes: the cap fires before any
        // decode work (64 MiB fixture — bounded, not OOM-scale).
        let huge = vec![0u8; MAX_ASSET_COMPRESSED_BYTES + 1];
        let err = decode_asset(
            &AssetSource::EncodedPngBytes(Arc::from(huge)),
            &GpuLimits::default(),
        )
        .expect_err("compressed input exceeds MAX_ASSET_COMPRESSED_BYTES");
        assert!(
            matches!(err, AssetError::BudgetExceeded(_)),
            "compressed overrun must be a budget error, got {err:?}"
        );
    }

    #[test]
    fn select_gif_slice_walks_clamped_delays_and_wraps_the_cycle() {
        // Clamped delays [16, 16, 50] -> total 82 ms cycle.
        assert_eq!(select_gif_slice(0, &[16, 16, 50]), 0);
        assert_eq!(select_gif_slice(15, &[16, 16, 50]), 0);
        assert_eq!(select_gif_slice(16, &[16, 16, 50]), 1);
        assert_eq!(select_gif_slice(31, &[16, 16, 50]), 1);
        assert_eq!(select_gif_slice(32, &[16, 16, 50]), 2);
        assert_eq!(select_gif_slice(81, &[16, 16, 50]), 2);
        assert_eq!(select_gif_slice(82, &[16, 16, 50]), 0, "modulo total cycle");
        assert_eq!(select_gif_slice(100, &[16, 16, 50]), 1);
        // Sub-16 ms delays are clamped inside the selector too.
        assert_eq!(select_gif_slice(0, &[5, 5]), 0);
        assert_eq!(select_gif_slice(16, &[5, 5]), 1);
        assert_eq!(select_gif_slice(32, &[5, 5]), 0);
    }

    // ------------------------------------------------------------------
    // Headless wgpu tests (spec §5.5 acceptance)
    // ------------------------------------------------------------------

    #[test]
    fn png_upload_stores_premultiplied_srgb_rgba8() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let mut mgr = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());

        let straight: [[u8; 4]; 4] = [
            [200, 100, 50, 128],
            [10, 20, 30, 0],
            [255, 255, 255, 255],
            [0, 0, 0, 64],
        ];
        let png = png_bytes(2, 2, &straight);
        let handle = mgr.request_asset(1, AssetSource::EncodedPngBytes(Arc::from(png)));
        wait_ready(&mut mgr, handle.index);

        let view = mgr.resolve(&handle).expect("png resolved");
        assert_eq!((view.width, view.height, view.layers), (2, 2, 1));
        assert_eq!(view.texture.format(), wgpu::TextureFormat::Rgba8UnormSrgb);
        assert_eq!(view.texture.dimension(), wgpu::TextureDimension::D2);
        assert_eq!(view.texture.size().depth_or_array_layers, 1);

        let pixels = readback_rgba(&ctx, view.texture, 2, 2, 1);
        for (actual, expected) in pixels.iter().zip([
            [147u8, 72, 34, 128],
            [0, 0, 0, 0],
            [255, 255, 255, 255],
            [0, 0, 0, 64],
        ]) {
            for c in 0..4 {
                assert!(
                    actual[c].abs_diff(expected[c]) <= 2,
                    "uploaded pixel {actual:?} vs expected ~{expected:?}"
                );
            }
        }
        // AM-29: no decoded CPU shadow survives the upload.
        assert_eq!(mgr.resident_decoded_bytes(), 0);
        assert_eq!(mgr.total_vram_bytes(), 16);
    }

    #[test]
    fn gif_upload_creates_2d_array_and_selects_slices_by_delay() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let mut mgr = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());

        let gif = gif_bytes(
            4,
            2,
            &[
                rgba_frame(4, 2, [255, 0, 0, 255], 0, gif::DisposalMethod::Keep, 0, 0),
                rgba_frame(
                    2,
                    2,
                    [0, 255, 0, 255],
                    0,
                    gif::DisposalMethod::Background,
                    0,
                    0,
                ),
                rgba_frame(2, 2, [0, 0, 255, 255], 5, gif::DisposalMethod::Keep, 2, 0),
            ],
        );
        let handle = mgr.request_asset(2, AssetSource::EncodedGifBytes(Arc::from(gif)));
        wait_ready(&mut mgr, handle.index);

        let view = mgr.resolve(&handle).expect("gif resolved");
        assert_eq!((view.width, view.height), (4, 2));
        assert_eq!(view.layers, 3);
        assert_eq!(view.delays_ms, &[16, 16, 50]);
        assert_eq!(view.texture.format(), wgpu::TextureFormat::Rgba8UnormSrgb);
        // wgpu has no array dimension enum: 3 layers on a D2 texture is the 2D array.
        assert_eq!(view.texture.dimension(), wgpu::TextureDimension::D2);
        assert_eq!(view.texture.size().depth_or_array_layers, 3);

        // Slice selection over the clamped-delay cycle.
        assert_eq!(select_gif_slice(0, view.delays_ms), 0);
        assert_eq!(select_gif_slice(16, view.delays_ms), 1);
        assert_eq!(select_gif_slice(32, view.delays_ms), 2);
        assert_eq!(select_gif_slice(82, view.delays_ms), 0);

        // Per-layer readback: composited disposal frames, premultiplied. Layer indices
        // are row-major over the 4x2 canvas: left half = {0,1,4,5}, right = {2,3,6,7}.
        let pixels = readback_rgba(&ctx, view.texture, 4, 2, 3);
        for (idx, pixel) in pixels.iter().take(8).enumerate() {
            assert_eq!(*pixel, [255, 0, 0, 255], "layer 0 pixel {idx}");
        }
        for &idx in &[0, 1, 4, 5] {
            assert_eq!(
                pixels[8 + idx],
                [0, 255, 0, 255],
                "layer 1 left pixel {idx}"
            );
        }
        for &idx in &[2, 3, 6, 7] {
            assert_eq!(
                pixels[8 + idx],
                [255, 0, 0, 255],
                "layer 1 right pixel {idx}"
            );
        }
        for &idx in &[0, 1, 4, 5] {
            assert_eq!(
                pixels[16 + idx],
                [0, 0, 0, 0],
                "layer 2 cleared left pixel {idx}"
            );
        }
        for &idx in &[2, 3, 6, 7] {
            assert_eq!(
                pixels[16 + idx],
                [0, 0, 255, 255],
                "layer 2 right pixel {idx}"
            );
        }
        assert_eq!(mgr.resident_decoded_bytes(), 0);
    }

    #[test]
    fn per_plugin_budget_exceeded_at_32_mib() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let mut mgr = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());

        // 2048x2048 RGBA = 16 MiB per asset; two fit exactly under the 32 MiB plugin cap.
        let flat: Vec<[u8; 4]> = vec![[42, 43, 44, 255]; 2048 * 2048];
        let png = png_bytes(2048, 2048, &flat);
        let a = mgr.request_asset(7, AssetSource::EncodedPngBytes(Arc::from(png.clone())));
        let b = mgr.request_asset(7, AssetSource::EncodedPngBytes(Arc::from(png.clone())));
        wait_ready(&mut mgr, a.index);
        wait_ready(&mut mgr, b.index);
        assert_eq!(mgr.total_vram_bytes(), 32 * 1024 * 1024);

        // Third asset for the same plugin exceeds the per-plugin cap immediately (no eviction).
        let c = mgr.request_asset(7, AssetSource::EncodedPngBytes(Arc::from(png)));
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match mgr.poll_decoded() {
                Ok(()) => {}
                Err(err) => {
                    assert_budget_exceeded(&err, "33554432");
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "per-plugin budget never rejected"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            mgr.resolve(&c).is_none(),
            "rejected asset has no live texture"
        );
        assert!(
            mgr.resolve(&a).is_some() && mgr.resolve(&b).is_some(),
            "existing assets untouched"
        );
        assert_eq!(mgr.total_vram_bytes(), 32 * 1024 * 1024);
    }

    #[test]
    fn array_layer_limit_rejects_gifs_over_64_frames() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let mut mgr = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());

        let frames: Vec<gif::Frame<'static>> = (0..65)
            .map(|i| {
                rgba_frame(
                    8,
                    8,
                    [i as u8, 0, 0, 255],
                    1,
                    gif::DisposalMethod::Keep,
                    0,
                    0,
                )
            })
            .collect();
        let gif = gif_bytes(8, 8, &frames);
        let handle = mgr.request_asset(3, AssetSource::EncodedGifBytes(Arc::from(gif)));

        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match mgr.poll_decoded() {
                Ok(()) => {}
                Err(err) => {
                    assert_budget_exceeded(&err, "65");
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "array-layer limit never rejected"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(mgr.resolve(&handle).is_none());
    }

    #[test]
    fn decode_budget_violation_surfaces_as_asset_budget_exceeded() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        // 1 KiB per-plugin ceiling: a 32x32 PNG declares 4 KiB of RGBA, so the
        // decode-time max_alloc reserve rejects it inside the AssetWorker.
        let limits = GpuLimits {
            max_texture_bytes_per_plugin: 1024,
            ..GpuLimits::default()
        };
        let mut mgr = TextureManager::new(ctx.device(), ctx.queue(), limits);
        let png = png_bytes(32, 32, &[[1, 2, 3, 255]; 32 * 32]);
        let handle = mgr.request_asset(1, AssetSource::EncodedPngBytes(Arc::from(png)));

        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match mgr.poll_decoded() {
                Ok(()) => {}
                Err(err) => {
                    assert!(
                        matches!(err, PipelineError::AssetBudgetExceeded(_)),
                        "decode-time budget overrun must surface as AssetBudgetExceeded, got {err:?}"
                    );
                    break;
                }
            }
            assert!(Instant::now() < deadline, "decode budget never rejected");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            mgr.resolve(&handle).is_none(),
            "rejected asset has no live texture"
        );
        assert_eq!(mgr.total_vram_bytes(), 0);
    }

    #[test]
    fn jpeg_budget_violation_surfaces_as_asset_budget_exceeded() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        // 14,000-byte per-plugin ceiling: a 64x64 JPEG declares 12,288 RGB source
        // bytes but expands to 16,384 RGBA, so the decode-time RGBA8 budget check
        // rejects it inside the AssetWorker and poll_decoded surfaces
        // PipelineError::AssetBudgetExceeded (never a corrupt-decode diagnostic).
        let limits = GpuLimits {
            max_texture_bytes_per_plugin: 14_000,
            ..GpuLimits::default()
        };
        let mut mgr = TextureManager::new(ctx.device(), ctx.queue(), limits);
        let jpeg = jpeg_bytes(64, 64, &[[10, 20, 30]; 64 * 64]);
        let handle = mgr.request_asset(1, AssetSource::EncodedJpegBytes(Arc::from(jpeg)));

        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match mgr.poll_decoded() {
                Ok(()) => {}
                Err(err) => {
                    assert_budget_exceeded(&err, "jpeg");
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "jpeg decode budget never rejected"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            mgr.resolve(&handle).is_none(),
            "rejected asset has no live texture"
        );
        assert_eq!(mgr.total_vram_bytes(), 0);
    }

    #[test]
    fn process_budget_evicts_lru_under_pressure() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        // Scaled process ceiling exercises the exact eviction path the default 256 MiB
        // ceiling runs; 1024x1024 RGBA = 4 MiB per asset.
        let limits = GpuLimits {
            max_texture_bytes_process: 8 * 1024 * 1024,
            ..GpuLimits::default()
        };
        let mut mgr = TextureManager::new(ctx.device(), ctx.queue(), limits);

        let flat: Vec<[u8; 4]> = vec![[42, 43, 44, 255]; 1024 * 1024];
        let png = png_bytes(1024, 1024, &flat);
        let a = mgr.request_asset(1, AssetSource::EncodedPngBytes(Arc::from(png.clone())));
        let b = mgr.request_asset(2, AssetSource::EncodedPngBytes(Arc::from(png.clone())));
        wait_ready(&mut mgr, a.index);
        wait_ready(&mut mgr, b.index);
        assert_eq!(mgr.total_vram_bytes(), 8 * 1024 * 1024);

        // Third 4 MiB asset: process ceiling reached -> LRU evicts oldest (a), then fits.
        let c = mgr.request_asset(3, AssetSource::EncodedPngBytes(Arc::from(png)));
        wait_ready(&mut mgr, c.index);
        assert!(
            mgr.resolve(&a).is_none(),
            "oldest slot evicted under process pressure"
        );
        assert!(mgr.resolve(&b).is_some(), "newer slot kept");
        assert!(mgr.resolve(&c).is_some(), "new asset uploaded");
        assert_eq!(mgr.total_vram_bytes(), 8 * 1024 * 1024);
        assert_eq!(mgr.resident_decoded_bytes(), 0);
    }

    #[test]
    fn process_budget_exceeded_when_eviction_cannot_fit() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        // 4 MiB ceiling with an 8 MiB asset: evicting everything still cannot fit.
        let limits = GpuLimits {
            max_texture_bytes_process: 4 * 1024 * 1024,
            ..GpuLimits::default()
        };
        let mut mgr = TextureManager::new(ctx.device(), ctx.queue(), limits);

        let small: Vec<[u8; 4]> = vec![[42, 43, 44, 255]; 1024 * 1024];
        let small_png = png_bytes(1024, 1024, &small);
        let filler = mgr.request_asset(1, AssetSource::EncodedPngBytes(Arc::from(small_png)));
        wait_ready(&mut mgr, filler.index);

        let flat: Vec<[u8; 4]> = vec![[200, 100, 50, 255]; 2048 * 1024];
        let big_png = png_bytes(2048, 1024, &flat);
        let handle = mgr.request_asset(2, AssetSource::EncodedPngBytes(Arc::from(big_png)));

        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match mgr.poll_decoded() {
                Ok(()) => {}
                Err(err) => {
                    assert_budget_exceeded(&err, "4194304");
                    break;
                }
            }
            assert!(Instant::now() < deadline, "process ceiling never rejected");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(mgr.resolve(&handle).is_none(), "oversized asset rejected");
        assert!(mgr.resolve(&filler).is_none(), "evicted slot freed");
    }

    #[test]
    fn on_device_lost_bumps_generation_and_disk_redecode_restores_textures() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let mut mgr = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());

        let png = png_bytes(
            2,
            2,
            &[
                [10, 20, 30, 255],
                [40, 50, 60, 255],
                [70, 80, 90, 255],
                [100, 110, 120, 255],
            ],
        );
        let handle = mgr.request_asset(1, AssetSource::EncodedPngBytes(Arc::from(png.clone())));
        wait_ready(&mut mgr, handle.index);
        let before = {
            let view = mgr.resolve(&handle).expect("png ready");
            readback_rgba(&ctx, view.texture, 2, 2, 1)
        };

        // Device loss: textures dropped, generation bumped, stale handle invalid.
        mgr.on_device_lost();
        assert!(
            mgr.resolve(&handle).is_none(),
            "stale generation must not resolve"
        );
        assert_eq!(
            mgr.total_vram_bytes(),
            0,
            "all textures dropped on device loss"
        );

        // Disk re-decode + re-upload over the compressed source only (AM-29).
        mgr.redecode_all_from_disk();
        wait_ready(&mut mgr, handle.index);
        let refreshed = mgr.current_handle(handle.index).expect("re-uploaded");
        assert_eq!(refreshed.generation, handle.generation + 1);
        assert!(mgr.resolve(&handle).is_none(), "old handle stays stale");

        let view = mgr.resolve(&refreshed).expect("restored texture");
        assert_eq!((view.width, view.height, view.layers), (2, 2, 1));
        let after = readback_rgba(&ctx, view.texture, 2, 2, 1);
        assert_eq!(
            after, before,
            "re-decoded texture matches the original upload"
        );

        // Zero retained decoded RAM buffers after restore.
        assert_eq!(mgr.resident_decoded_bytes(), 0);
    }

    #[test]
    fn on_device_lost_jpeg_file_rerecodes_from_disk() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let mut mgr = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());

        let jpeg = jpeg_bytes(2, 2, &[[200, 100, 50]; 4]);
        let path = std::env::temp_dir().join(format!(
            "greencam-jpeg-device-lost-test-{}-jpg",
            std::process::id()
        ));
        std::fs::write(&path, &jpeg).expect("write jpeg fixture");

        let handle = mgr.request_asset(1, AssetSource::JpegFile(path.clone()));
        wait_ready(&mut mgr, handle.index);
        let vram = {
            let view = mgr.resolve(&handle).expect("jpeg ready");
            assert_eq!((view.width, view.height, view.layers), (2, 2, 1));
            assert_eq!(view.texture.format(), wgpu::TextureFormat::Rgba8UnormSrgb);
            mgr.total_vram_bytes()
        };
        assert_eq!(vram, 2 * 2 * 4, "JPEG VRAM accounting matches RGBA8 size");

        // Device loss: textures dropped, generation bumped, stale handle invalid.
        mgr.on_device_lost();
        assert!(
            mgr.resolve(&handle).is_none(),
            "stale generation must not resolve"
        );
        assert_eq!(
            mgr.total_vram_bytes(),
            0,
            "all textures dropped on device loss"
        );

        // Disk re-decode + re-upload over the compressed source only (AM-29).
        mgr.redecode_all_from_disk();
        wait_ready(&mut mgr, handle.index);
        let refreshed = mgr.current_handle(handle.index).expect("re-uploaded");
        assert_eq!(refreshed.generation, handle.generation + 1);

        let view = mgr.resolve(&refreshed).expect("restored texture");
        assert_eq!((view.width, view.height, view.layers), (2, 2, 1));
        // AM-29: zero retained decoded RAM buffers after restore.
        assert_eq!(mgr.resident_decoded_bytes(), 0);
        assert_eq!(mgr.total_vram_bytes(), 2 * 2 * 4);

        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn probe_asset_dimensions_reads_png_jpeg_and_gif() {
        let tmp = std::env::temp_dir();
        let pid = std::process::id();
        let png_path = tmp.join(format!("greencam-probe-{pid}.png"));
        let jpg_path = tmp.join(format!("greencam-probe-{pid}.jpg"));
        let gif_path = tmp.join(format!("greencam-probe-{pid}.gif"));
        std::fs::write(&png_path, png_bytes(12, 8, &vec![[255u8; 4]; 12 * 8])).unwrap();
        std::fs::write(&jpg_path, jpeg_bytes(16, 10, &vec![[128u8; 3]; 16 * 10])).unwrap();
        let mut gif_buf = Vec::new();
        {
            let mut enc = gif::Encoder::new(&mut gif_buf, 6, 4, &[]).unwrap();
            enc.write_frame(&rgba_frame(
                6,
                4,
                [0, 255, 0, 255],
                10,
                gif::DisposalMethod::Any,
                0,
                0,
            ))
            .unwrap();
        }
        std::fs::write(&gif_path, &gif_buf).unwrap();

        assert_eq!(probe_asset_dimensions(&png_path), Some((12, 8)));
        assert_eq!(probe_asset_dimensions(&jpg_path), Some((16, 10)));
        assert_eq!(probe_asset_dimensions(&gif_path), Some((6, 4)));
        assert_eq!(
            probe_asset_dimensions(&tmp.join("does-not-exist.png")),
            None
        );

        std::fs::remove_file(&png_path).ok();
        std::fs::remove_file(&jpg_path).ok();
        std::fs::remove_file(&gif_path).ok();
    }

    #[test]
    fn evict_checks_index_and_generation_and_decrements_vram() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let mut mgr = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());
        let png = png_bytes(2, 2, &[[10, 20, 30, 255]; 4]);

        let h1 = mgr.request_asset(1, AssetSource::EncodedPngBytes(Arc::from(png.as_slice())));
        let h2 = mgr.request_asset(1, AssetSource::EncodedPngBytes(Arc::from(png)));
        wait_ready(&mut mgr, h1.index);
        wait_ready(&mut mgr, h2.index);
        assert_eq!(mgr.total_vram_bytes(), 32);

        let stale = TextureHandle {
            index: h1.index,
            generation: h1.generation + 1,
        };
        assert!(!mgr.evict(&stale), "stale generation must not evict");
        assert!(
            !mgr.evict(&TextureHandle {
                index: 99,
                generation: 1
            }),
            "out-of-bounds handle must not evict"
        );
        assert_eq!(mgr.total_vram_bytes(), 32);

        assert!(mgr.evict(&h1), "matching index + generation evicts");
        assert!(!mgr.evict(&h1), "double evict is a no-op");
        assert!(mgr.resolve(&h1).is_none());
        assert!(mgr.resolve(&h2).is_some());
        assert_eq!(mgr.total_vram_bytes(), 16);
    }
}
