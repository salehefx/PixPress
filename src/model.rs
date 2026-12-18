use serde::{Deserialize, Serialize};

/// Points per millimetre (PDF units are 1/72 inch).
pub const PT_PER_MM: f32 = 72.0 / 25.4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PagePreset {
    A4,
    A3,
    A5,
    Letter,
    Legal,
    Tabloid,
    Auto,
}

impl Default for PagePreset {
    fn default() -> Self {
        Self::A4
    }
}

impl PagePreset {
    pub fn all() -> [Self; 7] {
        [
            Self::A4,
            Self::A3,
            Self::A5,
            Self::Letter,
            Self::Legal,
            Self::Tabloid,
            Self::Auto,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::A4 => "A4",
            Self::A3 => "A3",
            Self::A5 => "A5",
            Self::Letter => "US Letter",
            Self::Legal => "US Legal",
            Self::Tabloid => "Tabloid",
            Self::Auto => "Fit to image",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Auto => "Each page is sized to its image",
            _ => "Fixed page size",
        }
    }

    /// Width and height in millimetres for a portrait page.
    pub fn portrait_mm(self) -> Option<(f32, f32)> {
        match self {
            Self::A4 => Some((210.0, 297.0)),
            Self::A3 => Some((297.0, 420.0)),
            Self::A5 => Some((148.0, 210.0)),
            Self::Letter => Some((215.9, 279.4)),
            Self::Legal => Some((215.9, 355.6)),
            Self::Tabloid => Some((279.4, 431.8)),
            Self::Auto => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PageOrientation {
    Auto,
    Portrait,
    Landscape,
}

impl Default for PageOrientation {
    fn default() -> Self {
        Self::Auto
    }
}

impl PageOrientation {
    pub fn all() -> [Self; 3] {
        [Self::Auto, Self::Portrait, Self::Landscape]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Portrait => "Portrait",
            Self::Landscape => "Landscape",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FitMode {
    Fit,
    Fill,
    Stretch,
}

impl Default for FitMode {
    fn default() -> Self {
        Self::Fit
    }
}

impl FitMode {
    pub fn all() -> [Self; 3] {
        [Self::Fit, Self::Fill, Self::Stretch]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Fit => "Fit",
            Self::Fill => "Fill",
            Self::Stretch => "Stretch",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Fit => "Show the whole image, centered.",
            Self::Fill => "Fill the page and crop the edges.",
            Self::Stretch => "Stretch the image to the margins.",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quality {
    Original,
    High,
    Balanced,
    Small,
}

impl Default for Quality {
    fn default() -> Self {
        Self::Balanced
    }
}

impl Quality {
    pub fn all() -> [Self; 4] {
        [Self::Original, Self::High, Self::Balanced, Self::Small]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Original => "Original",
            Self::High => "High",
            Self::Balanced => "Balanced",
            Self::Small => "Small file",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Original => "Reuse JPEG data untouched when possible.",
            Self::High => "Great quality, larger files.",
            Self::Balanced => "Sharp, with a sensible file size.",
            Self::Small => "Compact files for sharing.",
        }
    }

    pub fn jpeg_quality(self) -> u8 {
        match self {
            Self::Original => 92,
            Self::High => 88,
            Self::Balanced => 80,
            Self::Small => 65,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub page: PagePreset,
    pub orientation: PageOrientation,
    pub fit: FitMode,
    pub margin_mm: f32,
    pub quality: Quality,
    /// Downscale images so they never exceed 300 DPI in the output.
    pub optimize: bool,
    pub output_dir: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            page: PagePreset::default(),
            orientation: PageOrientation::default(),
            fit: FitMode::default(),
            margin_mm: 0.0,
            quality: Quality::default(),
            optimize: true,
            output_dir: None,
        }
    }
}

impl Settings {
    /// Keep persisted or externally supplied values inside safe ranges.
    pub fn sanitize(&mut self) {
        if !self.margin_mm.is_finite() {
            self.margin_mm = 0.0;
        }
        self.margin_mm = self.margin_mm.clamp(0.0, 40.0);
    }
}

/// Geometry of one output page, in PDF points.
/// `x`/`y` are measured from the bottom-left corner.
#[derive(Debug, Clone, Copy)]
pub struct PagePlan {
    pub width: f32,
    pub height: f32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl PagePlan {
    pub fn aspect(&self) -> f32 {
        self.width / self.height.max(1.0)
    }
}

pub fn plan_page(img_w: u32, img_h: u32, settings: &Settings) -> PagePlan {
    let iw = img_w.max(1) as f32;
    let ih = img_h.max(1) as f32;
    let raw_margin = if settings.margin_mm.is_finite() {
        settings.margin_mm
    } else {
        0.0
    };
    let margin = raw_margin.clamp(0.0, 40.0) * PT_PER_MM;

    let (mut pw, mut ph) = match settings.page.portrait_mm() {
        Some((w, h)) => (w * PT_PER_MM, h * PT_PER_MM),
        // Auto page size: image at 96 DPI plus the requested margin.
        None => (iw * 0.75 + margin * 2.0, ih * 0.75 + margin * 2.0),
    };

    if settings.page != PagePreset::Auto {
        match settings.orientation {
            PageOrientation::Portrait => {
                if pw > ph {
                    std::mem::swap(&mut pw, &mut ph);
                }
            }
            PageOrientation::Landscape => {
                if pw < ph {
                    std::mem::swap(&mut pw, &mut ph);
                }
            }
            PageOrientation::Auto => {
                if iw > ih * 1.02 && pw < ph {
                    std::mem::swap(&mut pw, &mut ph);
                } else if ih > iw * 1.02 && pw > ph {
                    std::mem::swap(&mut pw, &mut ph);
                }
            }
        }
    }

    // Never let the margin swallow the page.
    let max_margin = (pw.min(ph) / 2.0 - 6.0).max(0.0);
    let margin = margin.min(max_margin);
    let avail_w = (pw - margin * 2.0).max(1.0);
    let avail_h = (ph - margin * 2.0).max(1.0);

    let (w, h) = match settings.fit {
        FitMode::Fit => {
            let scale = (avail_w / iw).min(avail_h / ih);
            (iw * scale, ih * scale)
        }
        FitMode::Fill => {
            let scale = (avail_w / iw).max(avail_h / ih);
            (iw * scale, ih * scale)
        }
        FitMode::Stretch => (avail_w, avail_h),
    };

    PagePlan {
        width: pw,
        height: ph,
        x: (pw - w) / 2.0,
        y: (ph - h) / 2.0,
        w,
        h,
    }
}
