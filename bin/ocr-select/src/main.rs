//! `ocr-select`: blazing-fast X11 fullscreen Live-Text OCR overlay.
//!
//! Freezes the screen in place via an `override_redirect` X11 overlay, runs pure-ONNX OCR
//! (`PP-OCRv6` DBNet++ detection + `VieSVTR v7` Vietnamese/English recognition by default)
//! in the background, and lets you click-drag directly over text on screen (or box-select)
//! to copy to clipboard.

mod layout;
mod ocr;
mod render;
mod x11_app;

use std::env;
use std::path::PathBuf;
use std::process;
use std::time::Instant;

use x11_overlay::clipboard::{CLIPBOARD_DAEMON_ARG, run_clipboard_daemon};

use crate::layout::{OcrDocument, Selection};
use crate::ocr::{OcrEngine, OcrModel, bundled_viesvtr_sizes, ensure_model_files};
use crate::x11_app::{AppOptions, run_headless_bench, run_overlay};

const HELP: &str = "\
ocr-select - instant X11 fullscreen OCR overlay with on-screen text selection

USAGE:
    ocr-select [OPTIONS]

OPTIONS:
    -m, --model <MODEL>   OCR model: viesvtr (PP-OCRv6 det + VieSVTR v7 vi+en, bundled, default),
                          tiny (~6.2MB), small (~30MB), or medium (~138MB)
        --model-dir <DIR> Custom directory for cached/override ONNX models
        --download-models Pre-download optional ONNX model files and exit
        --image <PATH>    Run OCR headlessly on an image file (PNG/JPEG) and print text
        --bench           Benchmark OCR timing and print stats (with X11 or --image)
    -fn, --font <SPEC>    Fontconfig font spec (default: from dwm's src/config.rs)
        --min-conf <N>    Minimum word confidence 0..100 (default: 40)
        --stdout          Also print copied text to stdout
        --notify          Show desktop notification via notify-send on copy
        --no-primary      Copy to CLIPBOARD only (skip PRIMARY selection)
    -h, --help            Print this help message

CONTROLS:
    Drag on text          Select characters/words directly on screen (I-beam cursor)
    Double / Triple click Select whole word / whole line
    Drag empty / Shift    Box-select region (auto 2x-OCR if needed)
    R                     Re-scan selected box at 2x resolution
    Tab / Right-click     Toggle showing all detected word boxes
    Ctrl+A                Select all detected text
    Enter / Ctrl+C        Copy selected text to clipboard and exit
    Esc / Q               Cancel and exit
";

enum CliCommand {
    Help,
    ClipboardDaemon,
    DownloadModels(AppOptions),
    Bench(AppOptions),
    Image {
        path: PathBuf,
        opts: AppOptions,
        bench: bool,
    },
    Run(AppOptions),
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<CliCommand, String> {
    let mut opts = AppOptions::default();
    let mut download_only = false;
    let mut bench_only = false;
    let mut image_path: Option<PathBuf> = None;
    let mut it = args.into_iter().skip(1);

    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(CliCommand::Help),
            CLIPBOARD_DAEMON_ARG => return Ok(CliCommand::ClipboardDaemon),
            "-m" | "--model" => {
                let val = it.next().ok_or_else(|| {
                    format!("{arg} requires a model (viesvtr, tiny, small, medium)")
                })?;
                opts.ocr.model = OcrModel::parse(&val)?;
            }
            "--model-dir" => {
                let val = it
                    .next()
                    .ok_or_else(|| "--model-dir requires a directory path".to_string())?;
                opts.ocr.model_dir = Some(PathBuf::from(val));
            }
            "--image" => {
                let val = it
                    .next()
                    .ok_or_else(|| "--image requires a file path".to_string())?;
                image_path = Some(PathBuf::from(val));
            }
            "--download-models" => download_only = true,
            "--bench" => bench_only = true,
            "-fn" | "--font" => {
                let val = it
                    .next()
                    .ok_or_else(|| format!("{arg} requires a font spec"))?;
                opts.font = val;
            }
            "--min-conf" => {
                let val = it
                    .next()
                    .ok_or_else(|| "--min-conf requires a number".to_string())?;
                opts.ocr.min_conf = val
                    .parse::<f32>()
                    .map_err(|_| format!("invalid --min-conf value: '{val}'"))?;
            }
            "--stdout" => opts.print_stdout = true,
            "--notify" => opts.notify = true,
            "--no-primary" => opts.copy_primary = false,
            other => return Err(format!("unknown option: '{other}' (try --help)")),
        }
    }
    if download_only {
        Ok(CliCommand::DownloadModels(opts))
    } else if let Some(path) = image_path {
        Ok(CliCommand::Image {
            path,
            opts,
            bench: bench_only,
        })
    } else if bench_only {
        Ok(CliCommand::Bench(opts))
    } else {
        Ok(CliCommand::Run(opts))
    }
}

fn main() {
    match parse_args(env::args()) {
        Ok(CliCommand::Help) => print!("{HELP}"),
        Ok(CliCommand::ClipboardDaemon) => {
            if let Err(e) = run_clipboard_daemon() {
                eprintln!("ocr-select: {e}");
                process::exit(1);
            }
        }
        Ok(CliCommand::DownloadModels(opts)) => {
            if opts.ocr.model == OcrModel::VieSvtr && opts.ocr.model_dir.is_none() {
                let (det_bytes, rec_bytes) = bundled_viesvtr_sizes();
                println!(
                    "Ready ({} — embedded at build time):\n  det:  {:.2} MB\n  rec:  {:.2} MB",
                    opts.ocr.model.label(),
                    det_bytes as f64 / (1024.0 * 1024.0),
                    rec_bytes as f64 / (1024.0 * 1024.0),
                );
            } else {
                match ensure_model_files(opts.ocr.model, opts.ocr.model_dir.as_deref()) {
                    Ok((det, rec, dict)) => {
                        println!(
                            "Ready ({}):\n  det:  {}\n  rec:  {}",
                            opts.ocr.model.label(),
                            det.display(),
                            rec.display(),
                        );
                        if let Some(dict) = dict {
                            println!("  dict: {}", dict.display());
                        }
                    }
                    Err(e) => {
                        eprintln!("ocr-select: {e}");
                        process::exit(1);
                    }
                }
            }
        }
        Ok(CliCommand::Image { path, opts, bench }) => {
            let label = opts.ocr.model.label();
            let engine = OcrEngine::new(opts.ocr);
            let t0 = Instant::now();
            match engine.run_image_file(&path) {
                Ok((w, h, words)) => {
                    let elapsed = t0.elapsed().as_millis();
                    let doc = OcrDocument::from_words(words);
                    let text = doc.selected_text(&Selection::All);
                    if bench {
                        eprintln!(
                            "{label} ({w}x{h}): ocr={elapsed}ms, words={}, lines={}, blocks={}",
                            doc.words.len(),
                            doc.lines.len(),
                            doc.blocks.len()
                        );
                    }
                    if !text.is_empty() {
                        println!("{text}");
                    }
                }
                Err(e) => {
                    eprintln!("ocr-select: {e}");
                    process::exit(1);
                }
            }
        }
        Ok(CliCommand::Bench(opts)) => {
            let label = opts.ocr.model.label();
            match run_headless_bench(opts) {
                Ok((cap_ms, ocr_ms, words)) => {
                    println!(
                        "{label}: capture={cap_ms}ms, ocr={ocr_ms}ms, words={}",
                        words.len()
                    );
                }
                Err(e) => {
                    eprintln!("ocr-select: {e}");
                    process::exit(1);
                }
            }
        }
        Ok(CliCommand::Run(opts)) => {
            if let Err(e) = run_overlay(opts) {
                eprintln!("ocr-select: {e}");
                process::exit(1);
            }
        }
        Err(e) => {
            eprintln!("ocr-select: {e}");
            process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::layout::{Granularity, OcrDocument, Selection, TextPos};
    use crate::ocr::{
        OcrConfig, OcrModel, WordBox, decode_viesvtr_words, is_dark_rgb_crop, viesvtr_target_width,
    };
    use crate::render::{OverlayCanvas, RenderParams};
    use image::{Rgb, RgbImage};
    use x11_overlay::font::OverlayFont;
    use x11_overlay::geom::Rect;
    use x11_overlay::theme::{Theme, default_dwm_font, parse_hex_rgb};

    #[test]
    fn cli_parses_all_flags() {
        let CliCommand::Run(opts) = parse_args([
            "ocr-select".into(),
            "-m".into(),
            "medium".into(),
            "--min-conf".into(),
            "50".into(),
            "--stdout".into(),
            "--notify".into(),
            "--no-primary".into(),
        ])
        .unwrap() else {
            panic!("expected Run");
        };
        assert_eq!(opts.ocr.model, OcrModel::PpOcrV6Medium);
        assert_eq!(opts.ocr.min_conf, 50.0);
        assert!(opts.print_stdout);
        assert!(opts.notify);
        assert!(!opts.copy_primary);

        let CliCommand::Image { path, opts, bench } = parse_args([
            "ocr-select".into(),
            "--image".into(),
            "/tmp/sample.jpg".into(),
            "--bench".into(),
        ])
        .unwrap() else {
            panic!("expected Image");
        };
        assert_eq!(path, PathBuf::from("/tmp/sample.jpg"));
        assert_eq!(opts.ocr.model, OcrModel::VieSvtr);
        assert!(bench);
    }

    #[test]
    fn bundled_viesvtr_models_are_embedded_nonempty() {
        let (det_bytes, rec_bytes) = bundled_viesvtr_sizes();
        assert!(det_bytes > 1_000_000, "det model too small: {det_bytes}");
        assert!(rec_bytes > 1_000_000, "rec model too small: {rec_bytes}");
    }

    #[test]
    fn default_model_is_viesvtr_and_parses_all_variants() {
        assert_eq!(OcrConfig::default().model, OcrModel::VieSvtr);
        assert_eq!(OcrModel::parse("viesvtr").unwrap(), OcrModel::VieSvtr);
        assert_eq!(OcrModel::parse("auto").unwrap(), OcrModel::VieSvtr);
        assert_eq!(OcrModel::parse("vi").unwrap(), OcrModel::VieSvtr);
        assert_eq!(OcrModel::parse("vie").unwrap(), OcrModel::VieSvtr);
        assert_eq!(OcrModel::parse("hybrid").unwrap(), OcrModel::VieSvtr);
        assert_eq!(OcrModel::parse("tiny").unwrap(), OcrModel::PpOcrV6Tiny);
        assert_eq!(OcrModel::parse("small").unwrap(), OcrModel::PpOcrV6Small);
        assert_eq!(OcrModel::parse("medium").unwrap(), OcrModel::PpOcrV6Medium);
        assert!(OcrModel::parse("tesseract").is_err());
    }

    #[test]
    fn viesvtr_target_width_aligns_and_clamps() {
        assert_eq!(viesvtr_target_width(10, 64), 32); // clamped to min 32
        assert_eq!(viesvtr_target_width(100, 50), 128); // 64*2 = 128, already multiple of 4
        assert_eq!(viesvtr_target_width(101, 64), 104); // ceil to multiple of 4
        assert_eq!(viesvtr_target_width(10_000, 32), 1600); // clamped to max 1600
    }

    #[test]
    fn dark_rgb_crop_detector_distinguishes_dark_and_light_themes() {
        // Dark terminal (#1e1e2e background with #cdd6f4 light text strokes) -> true.
        let mut dark = RgbImage::from_pixel(60, 20, Rgb([30, 30, 46]));
        for y in 6..14 {
            for x in 10..50 {
                dark.put_pixel(x, y, Rgb([205, 214, 244]));
            }
        }
        assert!(is_dark_rgb_crop(&dark));

        // Light paper (#f0e8dc background with dark ink) -> false.
        let mut light = RgbImage::from_pixel(60, 20, Rgb([240, 232, 220]));
        for y in 6..14 {
            for x in 10..50 {
                light.put_pixel(x, y, Rgb([35, 35, 35]));
            }
        }
        assert!(!is_dark_rgb_crop(&light));
    }

    #[test]
    fn viesvtr_ctc_decode_splits_vietnamese_words_and_projects_boxes() {
        // Build synthetic [T=10, C=230] logits emitting "ĐỒNG 08" with CTC repeats + blanks.
        let n_cls = 230usize;
        let steps = 10usize;
        let mut logits = vec![-10.0f32; steps * n_cls];
        let set_step = |buf: &mut [f32], t: usize, class_id: usize, score: f32| {
            buf[t * n_cls + class_id] = score;
        };

        // Lookup class ids (1-based) from expected chars via known positions in VIETOCR_VOCAB:
        // 'Đ'=41, 'Ồ'=118, 'N'=96, 'G'=72, ' '=229, '0'=187, '8'=195 — verify dynamically via
        // decode output using actual vocab positions instead of hardcoding offsets.
        let vocab_str = concat!(
            "aAàÀảẢãÃáÁạẠăĂằẰẳẲẵẴắẮặẶâÂầẦẩẨẫẪấẤậẬbBcCdDđĐeEèÈẻẺẽẼéÉẹẸêÊềỀểỂễỄếẾệỆ",
            "fFgGhHiIìÌỉỈĩĨíÍịỊjJkKlLmMnNoOòÒỏỎõÕóÓọỌôÔồỒổỔỗỖốỐộỘơƠờỜởỞỡỠớỚợỢpPqQrR",
            "sStTuUùÙủỦũŨúÚụỤưƯừỪửỬữỮứỨựỰvVwWxXyYỳỲỷỶỹỸýÝỵỴzZ0123456789",
            "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~ "
        );
        let id_of = |c: char| vocab_str.chars().position(|v| v == c).unwrap() + 1;

        set_step(&mut logits, 0, id_of('Đ'), 10.0);
        set_step(&mut logits, 1, id_of('Đ'), 10.0); // repeated -> collapsed into t=0..=1
        set_step(&mut logits, 2, id_of('Ồ'), 10.0);
        set_step(&mut logits, 3, id_of('N'), 10.0);
        set_step(&mut logits, 4, id_of('G'), 10.0);
        set_step(&mut logits, 5, id_of(' '), 10.0);
        set_step(&mut logits, 6, 0, 10.0); // blank
        set_step(&mut logits, 7, id_of('0'), 10.0);
        set_step(&mut logits, 8, id_of('8'), 10.0);
        set_step(&mut logits, 9, 0, 10.0);

        let src = Rect::new(100, 50, 200, 30);
        let mut words = Vec::new();
        decode_viesvtr_words(&logits, steps, n_cls, src, 40.0, &mut words);

        assert_eq!(words.len(), 2);
        assert_eq!(words[0].text, "ĐỒNG");
        assert_eq!(words[0].rect, Rect::new(100, 50, 100, 30)); // t=0..5 -> 0..50% of 200px
        assert_eq!(words[1].text, "08");
        assert_eq!(words[1].rect, Rect::new(240, 50, 40, 30)); // t=7..9 -> 70%..90% of 200px
        assert!(words[0].conf > 99.0);
    }

    #[test]
    fn multi_column_dwm_layout_keeps_tiled_windows_separate() {
        // Simulate two tiled dwm windows side-by-side: left window x=20..300, right window x=980..1260
        let words = vec![
            WordBox::new(Rect::new(20, 40, 50, 18), "Left1".into(), 95.0),
            WordBox::new(Rect::new(80, 40, 50, 18), "A".into(), 95.0),
            WordBox::new(Rect::new(20, 66, 50, 18), "Left2".into(), 95.0),
            WordBox::new(Rect::new(80, 66, 50, 18), "B".into(), 95.0),
            WordBox::new(Rect::new(980, 40, 60, 18), "Right1".into(), 95.0),
            WordBox::new(Rect::new(980, 66, 60, 18), "Right2".into(), 95.0),
        ];
        let doc = OcrDocument::from_words(words);
        assert_eq!(doc.blocks.len(), 2);

        // Dragging from the start of Left1 down to end of B should NOT pull in Right1!
        let (p0, b0) = doc.text_pos_at(21, 48, None).unwrap();
        let (p1, _) = doc.text_pos_at(129, 74, Some(b0)).unwrap();
        let sel = Selection::Stream {
            anchor: p0,
            focus: p1,
            anchor_block: b0,
            granularity: Granularity::Char,
        };
        let text = doc.selected_text(&sel);
        assert_eq!(text, "Left1 A\nLeft2 B");

        // Sub-word character drag inside Left1 (starting past first char 'L').
        let (sub0, _) = doc.text_pos_at(28, 48, None).unwrap();
        let (sub1, _) = doc.text_pos_at(69, 48, Some(b0)).unwrap();
        let sub_sel = Selection::Stream {
            anchor: sub0,
            focus: sub1,
            anchor_block: b0,
            granularity: Granularity::Char,
        };
        assert_eq!(doc.selected_text(&sub_sel), "eft1");

        // Box selection over only right window selects Right1\nRight2.
        let box_sel = Selection::Box(Rect::new(960, 30, 120, 70));
        assert_eq!(doc.selected_text(&box_sel), "Right1\nRight2");
    }

    #[test]
    fn word_and_line_granularity_and_renderer_smoke() {
        let words = vec![
            WordBox::new(Rect::new(10, 20, 60, 20), "hello".into(), 95.0),
            WordBox::new(Rect::new(80, 20, 60, 20), "world".into(), 95.0),
            WordBox::new(Rect::new(10, 48, 60, 20), "second".into(), 95.0),
        ];
        let doc = OcrDocument::from_words(words);
        let word_sel = Selection::Stream {
            anchor: TextPos::new(0, 2),
            focus: TextPos::new(0, 2),
            anchor_block: 0,
            granularity: Granularity::Word,
        };
        assert_eq!(doc.selected_text(&word_sel), "hello");

        let line_sel = Selection::Stream {
            anchor: TextPos::new(0, 2),
            focus: TextPos::new(0, 2),
            anchor_block: 0,
            granularity: Granularity::Line,
        };
        assert_eq!(doc.selected_text(&line_sel), "hello world");

        // Smoke test software compositor on a small BGRA canvas (using dwm_theme font & theme).
        let font = OverlayFont::load(default_dwm_font());
        assert!(font.is_some(), "should resolve dwm's font via fc-match");
        let theme = Theme::from_dwm_config();
        assert_eq!(theme.bg, parse_hex_rgb(dwm_theme::COL_GRAY1).unwrap());
        assert_eq!(theme.sel_fg, parse_hex_rgb(dwm_theme::COL_GRAY4).unwrap());
        assert_eq!(theme.border, parse_hex_rgb(dwm_theme::COL_BORDER).unwrap());
        let mon = Rect::new(0, 0, 420, 120);
        let mut canvas = OverlayCanvas::new(
            420,
            120,
            Arc::new(vec![40u8; 420 * 120 * 4]),
            mon,
            font,
            theme,
        );
        let dirty = canvas.composite_region(
            Rect::new(0, 0, 420, 120),
            &RenderParams {
                doc: &doc,
                selection: &line_sel,
                hover_word: Some(1),
                show_all_boxes: true,
                status_text: "2w 11c · Enter / Ctrl+C copy",
            },
        );
        assert_eq!(dirty, Rect::new(0, 0, 420, 120));
    }

    #[test]
    fn out_of_bounds_stream_selection_is_clamped_safely() {
        let doc = OcrDocument::from_words(vec![WordBox::new(
            Rect::new(10, 10, 50, 18),
            "only".into(),
            95.0,
        )]);
        for granularity in [Granularity::Char, Granularity::Word, Granularity::Line] {
            let stale = Selection::Stream {
                anchor: TextPos::new(99, 50),
                focus: TextPos::new(120, 80),
                anchor_block: 5,
                granularity,
            };
            let _ = doc.selected_rects(&stale);
            let _ = doc.selected_text(&stale);
        }
    }

    #[test]
    fn hud_pill_centers_on_active_monitor_not_virtual_bezel() {
        let mon_right = Rect::new(1920, 0, 1920, 1080);
        let mut canvas = OverlayCanvas::new(
            3840,
            1080,
            Arc::new(vec![0u8; 3840 * 1080 * 4]),
            mon_right,
            None,
            Theme::from_dwm_config(),
        );
        let hud = canvas.hud_rect("Scanning...");
        assert!(hud.x >= mon_right.x && hud.right() <= mon_right.right());
    }
}
