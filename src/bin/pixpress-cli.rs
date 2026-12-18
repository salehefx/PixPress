use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::sync::Arc;

use pixpress::images::is_supported_image;
use pixpress::model::{
    FitMode, PageOrientation, PagePreset, Quality, Settings,
};
use pixpress::pdf::{spawn_export, ExportEvent, ExportInput};

const HELP: &str = "\
pixpress-cli — turn images into a PDF from the command line

USAGE:
    pixpress-cli [OPTIONS] <IMAGE|FOLDER>...

OPTIONS:
    -o, --output <FILE>        Output PDF (default: <first-image-name>.pdf or images.pdf)
        --page <NAME>          a4, a3, a5, letter, legal, tabloid, auto   [default: a4]
        --orientation <NAME>   auto, portrait, landscape                  [default: auto]
        --fit <NAME>           fit, fill, stretch                         [default: fit]
        --margin <MM>          Page margin in millimetres (0-40)          [default: 0]
        --quality <NAME>       original, high, balanced, small           [default: balanced]
        --no-optimize          Keep full resolution (no 300 DPI downscale)
    -h, --help                 Show this help
";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|arg| arg == "-h" || arg == "--help") {
        print!("{HELP}");
        return Ok(());
    }

    let mut settings = Settings::default();
    let mut output: Option<PathBuf> = None;
    let mut inputs: Vec<PathBuf> = Vec::new();
    let mut index = 0;

    while index < args.len() {
        let arg = args[index].as_str();
        let mut next_value = |name: &str| -> Result<String, String> {
            index += 1;
            args.get(index)
                .cloned()
                .ok_or_else(|| format!("missing value for {name}"))
        };
        match arg {
            "-o" | "--output" => output = Some(PathBuf::from(next_value(arg)?)),
            "--page" => {
                settings.page = match next_value(arg)?.to_ascii_lowercase().as_str() {
                    "a4" => PagePreset::A4,
                    "a3" => PagePreset::A3,
                    "a5" => PagePreset::A5,
                    "letter" => PagePreset::Letter,
                    "legal" => PagePreset::Legal,
                    "tabloid" => PagePreset::Tabloid,
                    "auto" => PagePreset::Auto,
                    other => return Err(format!("unknown page size '{other}'")),
                }
            }
            "--orientation" => {
                settings.orientation = match next_value(arg)?.to_ascii_lowercase().as_str() {
                    "auto" => PageOrientation::Auto,
                    "portrait" => PageOrientation::Portrait,
                    "landscape" => PageOrientation::Landscape,
                    other => return Err(format!("unknown orientation '{other}'")),
                }
            }
            "--fit" => {
                settings.fit = match next_value(arg)?.to_ascii_lowercase().as_str() {
                    "fit" => FitMode::Fit,
                    "fill" => FitMode::Fill,
                    "stretch" => FitMode::Stretch,
                    other => return Err(format!("unknown fit mode '{other}'")),
                }
            }
            "--margin" => {
                let value = next_value(arg)?
                    .parse::<f32>()
                    .map_err(|_| "margin must be a number".to_owned())?;
                if !value.is_finite() || !(0.0..=40.0).contains(&value) {
                    return Err("margin must be a finite number between 0 and 40 mm".to_owned());
                }
                settings.margin_mm = value;
            }
            "--quality" => {
                settings.quality = match next_value(arg)?.to_ascii_lowercase().as_str() {
                    "original" => Quality::Original,
                    "high" => Quality::High,
                    "balanced" => Quality::Balanced,
                    "small" => Quality::Small,
                    other => return Err(format!("unknown quality '{other}'")),
                }
            }
            "--no-optimize" => settings.optimize = false,
            other if other.starts_with('-') => return Err(format!("unknown option '{other}'")),
            path => inputs.push(PathBuf::from(path)),
        }
        index += 1;
    }

    if inputs.is_empty() {
        return Err("no input images given (try --help)".to_owned());
    }

    let mut files = Vec::new();
    for input in &inputs {
        if input.is_dir() {
            collect(input, &mut files, 0);
        } else {
            files.push(input.clone());
        }
    }
    if files.is_empty() {
        return Err("no supported images found".to_owned());
    }

    let output = output.unwrap_or_else(|| {
        let stem = if files.len() == 1 {
            files[0]
                .file_stem()
                .map(|stem| stem.to_string_lossy().to_string())
                .unwrap_or_else(|| "images".to_owned())
        } else {
            "images".to_owned()
        };
        PathBuf::from(format!("{stem}.pdf"))
    });
    let output = if output.extension().is_none() {
        output.with_extension("pdf")
    } else {
        output
    };

    let export_inputs: Vec<ExportInput> = files
        .iter()
        .map(|path| ExportInput {
            path: path.clone(),
            rotation: 0,
        })
        .collect();

    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let total = export_inputs.len();
    spawn_export(export_inputs, settings, output.clone(), tx, cancel);

    let mut last_done = 0usize;
    loop {
        match rx.recv() {
            Ok(ExportEvent::Progress { done, total, .. }) => {
                if done > last_done {
                    last_done = done;
                    println!("Converting {done}/{total}…");
                }
            }
            Ok(ExportEvent::Done {
                path,
                bytes,
                pages,
                skipped,
            }) => {
                for note in &skipped {
                    eprintln!("skipped: {note}");
                }
                println!(
                    "Saved {} ({} page{}, {} bytes, {} total)",
                    path.display(),
                    pages,
                    if pages == 1 { "" } else { "s" },
                    bytes,
                    total
                );
                return Ok(());
            }
            Ok(ExportEvent::Failed(message)) => return Err(message),
            Ok(ExportEvent::Cancelled) => return Err("export cancelled".to_owned()),
            Err(_) => return Err("export thread stopped unexpectedly".to_owned()),
        }
    }
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort_by_key(|path| {
        path.file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    });
    for path in paths {
        if path.is_dir() {
            collect(&path, out, depth + 1);
        } else if is_supported_image(&path) {
            out.push(path);
        }
    }
}
