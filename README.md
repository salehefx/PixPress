# PixPress — images to PDF

A fast, native desktop app written in Rust that turns a pile of images into one polished PDF.

Created by **Salehefx** · MIT License

![made with Rust + egui](https://img.shields.io/badge/Rust-egui-ff8e54)

## Features

- **Drag & drop** images or whole folders anywhere in the window (or use `Ctrl + O`).
- **Visual page grid** — reorder by dragging cards, rotate or remove from hover buttons, double-click for a true-to-output page preview.
- **Page setup** — A4, A3, A5, US Letter, Legal, Tabloid, or *Fit to image* (page matches each image).
- **Orientation** — Auto (per-image portrait/landscape), Portrait, Landscape.
- **Image fit** — Fit (whole image, centered), Fill (cover + crop), Stretch.
- **Margin** slider (0–30 mm).
- **Quality presets** — Original (re-uses JPEG data untouched when possible), High, Balanced, Small file.
- **300 DPI cap** keeps huge photos from bloating the PDF.
- **EXIF orientation** respected; transparent PNG/WebP pixels are flattened onto white paper.
- **Background export** with live progress and cancel; the UI stays responsive.
- **Undo** for accidental removals, toasts with *Open PDF* / *Show folder* afterwards.
- Light & dark themes, plus a small **About** panel with version and credits.
- Settings remembered between runs, and a proper app icon in Explorer, the taskbar and the title bar.
- Keyboard: `Ctrl+O` add, `Ctrl+E` export, `Ctrl+A` select all, `Del` remove selected, `Esc` close preview.

Supported inputs: PNG, JPG/JPEG/JFIF, WebP, GIF, BMP, TIFF, ICO.

## Run

```powershell
cargo run --release
```

The binary is `target\release\pixpress.exe` — a single self-contained executable.

### Portable

PixPress needs no installer and no external runtime. Copy `pixpress.exe` anywhere
(USB stick, network share, a plain folder) and run it.

- Preferences are saved to `pixpress-settings.ron` **next to the executable** when
  that folder is writable, so a portable copy carries its setup with it.
- If the folder is read-only (for example `C:\Program Files`), it falls back to the
  normal per-user config location instead of failing.
- No registry keys are written.

## Command line

There is also a small CLI that shares the same PDF engine:

```powershell
cargo run --release --bin pixpress-cli -- -o album.pdf --page a4 --fit fit --quality high photos\
pixpress-cli --help
```

## How it works

| Layer | Crate |
| --- | --- |
| GUI | `eframe` / `egui` (immediate-mode, GPU accelerated) |
| Decoding / resizing | `image` |
| PDF writing | `pdf-writer` (JPEG pages embedded directly as `DCTDecode` XObjects) |
| Native file dialogs | `rfd` |

Layout math lives in `src/model.rs`, background export in `src/pdf.rs`, thumbnail workers in `src/images.rs`, and the UI in `src/app.rs`. The executable icon and version metadata are embedded by `build.rs` from `assets/icon.ico`.

## License

Released under the [MIT License](LICENSE).

---

Created by **Salehefx**.
