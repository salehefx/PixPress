use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread;

use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use image::{ExtendedColorType, ImageDecoder, ImageFormat, ImageReader};
use pdf_writer::{Content, Filter, Name, Pdf, Rect, Ref};

use crate::images::{check_dimensions, decode_image_bytes, image_limits, read_image_file, rotate_cw};
use crate::model::{plan_page, PagePlan, Quality, Settings};

pub struct ExportInput {
    pub path: PathBuf,
    pub rotation: u16,
}

pub enum ExportEvent {
    Progress {
        done: usize,
        total: usize,
        label: String,
    },
    Done {
        path: PathBuf,
        bytes: u64,
        pages: usize,
        skipped: Vec<String>,
    },
    Failed(String),
    Cancelled,
}

/// Build the PDF on a background thread and report progress over `events`.
pub fn spawn_export(
    inputs: Vec<ExportInput>,
    settings: Settings,
    out: PathBuf,
    events: Sender<ExportEvent>,
    cancel: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        if let Err(err) = run_export(inputs, settings, out, &events, &cancel) {
            let _ = events.send(ExportEvent::Failed(err));
        }
    });
}

fn run_export(
    inputs: Vec<ExportInput>,
    settings: Settings,
    out: PathBuf,
    events: &Sender<ExportEvent>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let total = inputs.len();
    let mut pdf = Pdf::new();
    let catalog_id = Ref::new(1);
    let pages_id = Ref::new(2);
    let mut next_ref = 3i32;
    let mut kids = Vec::new();
    let mut skipped = Vec::new();

    for (index, input) in inputs.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            let _ = events.send(ExportEvent::Cancelled);
            return Ok(());
        }

        let label = file_name(&input.path);
        let _ = events.send(ExportEvent::Progress {
            done: index,
            total,
            label: label.clone(),
        });

        match prepare_image(&input.path, input.rotation, &settings, cancel) {
            Ok(Some(prepared)) => {
                let pdf_dims = match (
                    i32::try_from(prepared.width),
                    i32::try_from(prepared.height),
                ) {
                    (Ok(width), Ok(height)) => Some((width, height)),
                    _ => None,
                };
                if let Some((pdf_width, pdf_height)) = pdf_dims {
                    let plan = plan_page(prepared.width, prepared.height, &settings);
                    let page_ref = Ref::new(next_ref);
                    next_ref += 1;
                    let content_ref = Ref::new(next_ref);
                    next_ref += 1;
                    let image_ref = Ref::new(next_ref);
                    next_ref += 1;

                    {
                        let mut page = pdf.page(page_ref);
                        page.parent(pages_id);
                        page.media_box(Rect::new(0.0, 0.0, plan.width, plan.height));
                        page.resources()
                            .x_objects()
                            .pair(Name(b"Im0"), image_ref);
                        page.contents(content_ref);
                    }

                    let mut content = Content::new();
                    content.transform([
                        plan.w,
                        0.0,
                        0.0,
                        plan.h,
                        plan.x,
                        plan.y,
                    ]);
                    content.x_object(Name(b"Im0"));
                    pdf.stream(content_ref, &content.finish());

                    {
                        let mut img = pdf.image_xobject(image_ref, &prepared.data);
                        img.width(pdf_width);
                        img.height(pdf_height);
                        img.color_space().device_rgb();
                        img.bits_per_component(8);
                        img.interpolate(true);
                        img.filter(Filter::DctDecode);
                    }

                    kids.push(page_ref);
                } else {
                    skipped.push(format!(
                        "{label} — image dimensions are too large for PDF"
                    ));
                }
            }
            Ok(None) => {
                let _ = events.send(ExportEvent::Cancelled);
                return Ok(());
            }
            Err(err) => skipped.push(format!("{label} — {err}")),
        }

        let _ = events.send(ExportEvent::Progress {
            done: index + 1,
            total,
            label,
        });
    }

    if cancel.load(Ordering::Relaxed) {
        let _ = events.send(ExportEvent::Cancelled);
        return Ok(());
    }

    if kids.is_empty() {
        let message = if skipped.is_empty() {
            "No images were selected.".to_owned()
        } else {
            format!("Could not convert any images:\n\n{}", skipped.join("\n"))
        };
        let _ = events.send(ExportEvent::Failed(message));
        return Ok(());
    }

    pdf.catalog(catalog_id).pages(pages_id);
    let page_count = i32::try_from(kids.len())
        .map_err(|_| "Too many pages for a single PDF.".to_owned())?;
    pdf.pages(pages_id)
        .kids(kids.iter().copied())
        .count(page_count);

    let bytes = pdf.finish();
    write_pdf_atomic(&out, &bytes).map_err(|err| format!("Could not save the PDF: {err}"))?;

    let _ = events.send(ExportEvent::Done {
        path: out,
        bytes: bytes.len() as u64,
        pages: kids.len(),
        skipped,
    });
    Ok(())
}

/// Write the finished PDF beside the destination and atomically rename it, so an
/// I/O failure never truncates an existing file or leaves a partial PDF behind.
fn write_pdf_atomic(out: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = out
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = out
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "output.pdf".to_owned());
    let tmp = parent.join(format!(".{name}.{}.tmp", std::process::id()));

    let result = (|| {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, out)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

struct Prepared {
    data: Vec<u8>,
    width: u32,
    height: u32,
}

fn dpi_target(plan: &PagePlan) -> (u32, u32) {
    let target_w = (plan.w / 72.0 * 300.0).round().max(1.0) as u32;
    let target_h = (plan.h / 72.0 * 300.0).round().max(1.0) as u32;
    (target_w, target_h)
}

/// Number of color components declared in the first JPEG SOF segment.
fn jpeg_component_count(data: &[u8]) -> Option<u8> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return None;
    }
    let mut index = 2usize;
    while index + 1 < data.len() {
        if data[index] != 0xFF {
            index += 1;
            continue;
        }
        let mut marker = data[index + 1];
        while marker == 0xFF && index + 2 < data.len() {
            index += 1;
            marker = data[index + 1];
        }
        index += 2;
        match marker {
            // Standalone markers without a payload length.
            0xD8 | 0x01 | 0xD0..=0xD7 => continue,
            0xD9 => return None,
            0xDA => return None,
            _ => {}
        }
        if index + 2 > data.len() {
            return None;
        }
        let segment_len = usize::from(u16::from_be_bytes([data[index], data[index + 1]]));
        if segment_len < 2 || index + segment_len > data.len() {
            return None;
        }
        // SOF0-SOF3, SOF5-SOF7, SOF9-SOF11, SOF13-SOF15 (skip DHT, JPG, DAC).
        if matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        ) {
            if segment_len >= 8 {
                return Some(data[index + 7]);
            }
            return None;
        }
        index += segment_len;
    }
    None
}

fn prepare_image(
    path: &Path,
    rotation: u16,
    settings: &Settings,
    cancel: &AtomicBool,
) -> Result<Option<Prepared>, String> {
    let raw = read_image_file(path)?;
    let is_jpeg = image::guess_format(&raw)
        .map(|format| format == ImageFormat::Jpeg)
        .unwrap_or(false);
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }

    // Best quality and size: embed original JPEG bytes when nothing has to change.
    // Only plain 3-component (RGB/YCbCr) JPEGs can be declared as DeviceRGB.
    if is_jpeg
        && rotation % 360 == 0
        && settings.quality == Quality::Original
        && jpeg_component_count(&raw) == Some(3)
    {
        let dimensions = {
            let mut reader = ImageReader::new(Cursor::new(&raw))
                .with_guessed_format()
                .map_err(|err| err.to_string())?;
            reader.limits(image_limits());
            let mut result = None;
            if let Ok(mut decoder) = reader.into_decoder() {
                if check_dimensions(&decoder).is_ok()
                    && decoder.orientation().unwrap_or(Orientation::NoTransforms)
                        == Orientation::NoTransforms
                {
                    let (width, height) = decoder.dimensions();
                    if width > 0 && height > 0 {
                        result = Some((width, height));
                    }
                }
            }
            result
        };
        if let Some((width, height)) = dimensions {
            let within_limit = if settings.optimize {
                let plan = plan_page(width, height, settings);
                let (target_w, target_h) = dpi_target(&plan);
                width <= target_w && height <= target_h
            } else {
                true
            };
            if within_limit {
                return Ok(Some(Prepared {
                    data: raw,
                    width,
                    height,
                }));
            }
        }
    }

    let mut img = decode_image_bytes(&raw)?;
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    img = rotate_cw(img, rotation);
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }

    if settings.optimize {
        let plan = plan_page(img.width(), img.height(), settings);
        let (target_w, target_h) = dpi_target(&plan);
        if img.width() > target_w || img.height() > target_h {
            img = img.thumbnail(target_w, target_h);
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }

    let (width, height) = (img.width(), img.height());
    if width == 0 || height == 0 {
        return Err("image has no pixels".to_owned());
    }

    let rgba = img.to_rgba8();
    let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for (index, pixel) in rgba.pixels().enumerate() {
        if index & 0xFFFFF == 0 && cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let [r, g, b, a] = pixel.0;
        if a == 255 {
            rgb.extend_from_slice(&[r, g, b]);
        } else {
            // PDF has no alpha here: flatten transparent pixels onto white paper.
            let alpha = a as u32;
            let mix = |channel: u8| {
                ((channel as u32 * alpha + 255 * (255 - alpha)) / 255) as u8
            };
            rgb.extend_from_slice(&[mix(r), mix(g), mix(b)]);
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }

    let mut data = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut data, settings.quality.jpeg_quality());
    encoder
        .encode(&rgb, width, height, ExtendedColorType::Rgb8)
        .map_err(|err| err.to_string())?;

    Ok(Some(Prepared {
        data,
        width,
        height,
    }))
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string_lossy().to_string())
}

pub fn open_in_shell(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Launch via Explorer instead of cmd.exe so shell metacharacters (&, %)
        // in user-chosen file names are never interpreted.
        let _ = std::process::Command::new("explorer")
            .arg(path)
            .creation_flags(0x0800_0000)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

pub fn reveal_in_folder(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut select = std::ffi::OsString::from("/select,");
        select.push(path);
        let _ = std::process::Command::new("explorer")
            .arg(select)
            .creation_flags(0x0800_0000)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        if let Some(parent) = path.parent() {
            let _ = std::process::Command::new("xdg-open").arg(parent).spawn();
        }
    }
}
