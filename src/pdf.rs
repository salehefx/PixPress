use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread;

use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use image::{ExtendedColorType, ImageDecoder, ImageFormat, ImageReader};
use pdf_writer::{Content, Filter, Name, Pdf, Rect, Ref};

use crate::images::{decode_image_bytes, rotate_cw};
use crate::model::{plan_page, Quality, Settings};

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

        match prepare_image(&input.path, input.rotation, &settings) {
            Ok(prepared) => {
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
                    img.width(prepared.width as i32);
                    img.height(prepared.height as i32);
                    img.color_space().device_rgb();
                    img.bits_per_component(8);
                    img.interpolate(true);
                    img.filter(Filter::DctDecode);
                }

                kids.push(page_ref);
            }
            Err(err) => skipped.push(format!("{label} — {err}")),
        }

        let _ = events.send(ExportEvent::Progress {
            done: index + 1,
            total,
            label,
        });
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
    pdf.pages(pages_id)
        .kids(kids.iter().copied())
        .count(kids.len() as i32);

    let bytes = pdf.finish();
    fs::write(&out, &bytes).map_err(|err| format!("Could not save the PDF: {err}"))?;

    let _ = events.send(ExportEvent::Done {
        path: out,
        bytes: bytes.len() as u64,
        pages: kids.len(),
        skipped,
    });
    Ok(())
}

struct Prepared {
    data: Vec<u8>,
    width: u32,
    height: u32,
}

fn prepare_image(path: &Path, rotation: u16, settings: &Settings) -> Result<Prepared, String> {
    let raw = fs::read(path).map_err(|err| err.to_string())?;
    let is_jpeg = image::guess_format(&raw)
        .map(|format| format == ImageFormat::Jpeg)
        .unwrap_or(false);

    // Best quality and size: embed original JPEG bytes when nothing has to change.
    if is_jpeg && rotation % 360 == 0 && settings.quality == Quality::Original {
        let dimensions = {
            let reader = ImageReader::new(Cursor::new(&raw))
                .with_guessed_format()
                .map_err(|err| err.to_string())?;
            let mut result = None;
            if let Ok(mut decoder) = reader.into_decoder() {
                if decoder.orientation().unwrap_or(Orientation::NoTransforms)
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
            return Ok(Prepared {
                data: raw,
                width,
                height,
            });
        }
    }

    let mut img = decode_image_bytes(&raw)?;
    img = rotate_cw(img, rotation);

    if settings.optimize {
        let plan = plan_page(img.width(), img.height(), settings);
        let target_w = (plan.w / 72.0 * 300.0).round().max(1.0) as u32;
        let target_h = (plan.h / 72.0 * 300.0).round().max(1.0) as u32;
        if img.width() > target_w || img.height() > target_h {
            img = img.thumbnail(target_w, target_h);
        }
    }

    let (width, height) = (img.width(), img.height());
    if width == 0 || height == 0 {
        return Err("image has no pixels".to_owned());
    }

    let rgba = img.to_rgba8();
    let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for pixel in rgba.pixels() {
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

    let mut data = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut data, settings.quality.jpeg_quality());
    encoder
        .encode(&rgb, width, height, ExtendedColorType::Rgb8)
        .map_err(|err| err.to_string())?;

    Ok(Prepared {
        data,
        width,
        height,
    })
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
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", ""])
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
