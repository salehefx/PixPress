use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader};

pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "jfif", "webp", "bmp", "gif", "tif", "tiff", "ico",
];

pub fn is_supported_image(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            let ext = ext.to_ascii_lowercase();
            SUPPORTED_EXTENSIONS.contains(&ext.as_str())
        })
        .unwrap_or(false)
}

/// Decode an image, applying its EXIF orientation and handing back plain pixels.
pub fn decode_image(path: &Path) -> Result<DynamicImage, String> {
    let bytes = std::fs::read(path).map_err(|err| err.to_string())?;
    decode_image_bytes(&bytes)
}

pub fn decode_image_bytes(bytes: &[u8]) -> Result<DynamicImage, String> {
    let reader = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|err| err.to_string())?;
    let mut decoder = reader.into_decoder().map_err(|err| err.to_string())?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(|err| err.to_string())?;
    img.apply_orientation(orientation);
    Ok(img)
}

/// Rotate clockwise by 0/90/180/270 degrees.
pub fn rotate_cw(img: DynamicImage, degrees: u16) -> DynamicImage {
    match degrees % 360 {
        90 => img.rotate270(),
        180 => img.rotate180(),
        270 => img.rotate90(),
        _ => img,
    }
}

pub struct ImageItem {
    pub id: u64,
    pub path: PathBuf,
    pub name: String,
    pub rotation: u16,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    pub thumb: ThumbState,
    pub thumb_gen: u64,
}

impl ImageItem {
    pub fn new(id: u64, path: PathBuf) -> Self {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| path.to_string_lossy().to_string());
        let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        Self {
            id,
            path,
            name,
            rotation: 0,
            width: 0,
            height: 0,
            bytes,
            thumb: ThumbState::Empty,
            thumb_gen: 0,
        }
    }

    pub fn texture(&self) -> Option<&TextureHandle> {
        match &self.thumb {
            ThumbState::Ready { texture, .. } => Some(texture),
            _ => None,
        }
    }

    pub fn aspect(&self) -> f32 {
        if self.width == 0 || self.height == 0 {
            1.0
        } else {
            self.width as f32 / self.height as f32
        }
    }
}

pub enum ThumbState {
    Empty,
    Loading,
    Ready {
        texture: TextureHandle,
        size: [usize; 2],
    },
    Failed(String),
}

pub struct ThumbRequest {
    pub id: u64,
    pub gen: u64,
    pub path: PathBuf,
    pub rotation: u16,
    pub max: u32,
}

pub struct ThumbData {
    pub image: ColorImage,
    pub thumb_size: [usize; 2],
    pub full_size: [u32; 2],
}

pub struct ThumbResponse {
    pub id: u64,
    pub gen: u64,
    pub result: Result<ThumbData, String>,
}

/// Small pool of worker threads that decode and downscale previews off the UI thread.
pub fn spawn_thumbnail_workers(
    ctx: egui::Context,
    count: usize,
) -> (Sender<ThumbRequest>, Receiver<ThumbResponse>) {
    let (req_tx, req_rx) = mpsc::channel::<ThumbRequest>();
    let (res_tx, res_rx) = mpsc::channel::<ThumbResponse>();
    let req_rx = Arc::new(Mutex::new(req_rx));

    for _ in 0..count.max(1) {
        let req_rx = Arc::clone(&req_rx);
        let res_tx = res_tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || loop {
            let request = {
                let guard = req_rx.lock().unwrap();
                guard.recv()
            };
            let Ok(request) = request else { break };

            let result = make_thumb(&request.path, request.rotation, request.max);
            if res_tx
                .send(ThumbResponse {
                    id: request.id,
                    gen: request.gen,
                    result,
                })
                .is_err()
            {
                break;
            }
            ctx.request_repaint();
        });
    }

    (req_tx, res_rx)
}

fn make_thumb(path: &Path, rotation: u16, max: u32) -> Result<ThumbData, String> {
    let img = decode_image(path)?;
    let img = rotate_cw(img, rotation);
    let full_size = [img.width(), img.height()];
    let thumb = img.thumbnail(max, max);
    let (w, h) = (thumb.width() as usize, thumb.height() as usize);
    if w == 0 || h == 0 {
        return Err("Image has no pixels".to_owned());
    }
    let rgba = thumb.to_rgba8();
    let image = ColorImage::from_rgba_unmultiplied([w, h], rgba.as_raw());
    Ok(ThumbData {
        image,
        thumb_size: [w, h],
        full_size,
    })
}

pub fn load_texture(ctx: &egui::Context, id: u64, gen: u64, data: ThumbData) -> TextureHandle {
    ctx.load_texture(
        format!("thumb-{id}-{gen}"),
        data.image,
        TextureOptions::LINEAR,
    )
}
