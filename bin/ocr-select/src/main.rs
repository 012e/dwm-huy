//! `ocr-select`: blazing-fast X11 fullscreen Live-Text OCR overlay.
//!
//! Freezes the screen in place via an `override_redirect` X11 overlay, runs dual-pass
//! (light + dark UI) Tesseract OCR in the background, and lets you click-drag directly
//! over text on screen (or box-select) to copy to clipboard.

mod layout;
mod ocr;
mod render;
mod x11_app;

use std::env;
use std::path::PathBuf;
use std::process;

use crate::ocr::{OcrModel, ensure_model_files};
use crate::x11_app::{AppOptions, run_headless_bench, run_overlay};

const HELP: &str = "\
ocr-select - instant X11 fullscreen OCR overlay with on-screen text selection

USAGE:
    ocr-select [OPTIONS]

OPTIONS:
    -m, --model <MODEL>   OCR model: hybrid (PP-OCRv6 det + Tesseract vie+eng, default),
                          tiny (~6.2MB), small (~30MB), medium (~138MB), or tesseract
        --model-dir <DIR> Custom directory for cached ONNX models
        --download-models Download the selected ONNX model files and exit
        --bench           Capture screen headlessly, benchmark OCR, and print stats
    -fn, --font <SPEC>    Fontconfig font spec (default: from dwm's src/config.rs)
        --min-conf <N>    Minimum word confidence 0..100 (default: 40)
    -l, --lang <LANG>     Tesseract language(s) for hybrid/tesseract (default: auto vie+eng)
        --psm <N>         Tesseract page segmentation mode (default: 11)
        --no-invert       Tesseract only: disable dark-mode inverted pass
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
    DownloadModels(AppOptions),
    Bench(AppOptions),
    Run(AppOptions),
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<CliCommand, String> {
    let mut opts = AppOptions::default();
    let mut download_only = false;
    let mut bench_only = false;
    let mut it = args.into_iter().skip(1);

    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(CliCommand::Help),
            "-m" | "--model" => {
                let val = it.next().ok_or_else(|| {
                    format!("{arg} requires a model (hybrid, tiny, small, medium, tesseract)")
                })?;
                opts.ocr.model = OcrModel::parse(&val)?;
            }
            "--model-dir" => {
                let val = it
                    .next()
                    .ok_or_else(|| "--model-dir requires a directory path".to_string())?;
                opts.ocr.model_dir = Some(PathBuf::from(val));
            }
            "--download-models" => download_only = true,
            "--bench" => bench_only = true,
            "-l" | "--lang" => {
                let val = it
                    .next()
                    .ok_or_else(|| format!("{arg} requires a language value"))?;
                opts.ocr.lang = Some(val);
            }
            "-fn" | "--font" => {
                let val = it
                    .next()
                    .ok_or_else(|| format!("{arg} requires a font spec"))?;
                opts.font = val;
            }
            "--psm" => {
                let val = it
                    .next()
                    .ok_or_else(|| "--psm requires an integer value".to_string())?;
                opts.ocr.psm = val
                    .parse::<u32>()
                    .map_err(|_| format!("invalid --psm value: '{val}'"))?;
            }
            "--min-conf" => {
                let val = it
                    .next()
                    .ok_or_else(|| "--min-conf requires a number".to_string())?;
                opts.ocr.min_conf = val
                    .parse::<f32>()
                    .map_err(|_| format!("invalid --min-conf value: '{val}'"))?;
            }
            "--no-invert" => opts.ocr.dual_pass = false,
            "--stdout" => opts.print_stdout = true,
            "--notify" => opts.notify = true,
            "--no-primary" => opts.copy_primary = false,
            other => return Err(format!("unknown option: '{other}' (try --help)")),
        }
    }
    if download_only {
        Ok(CliCommand::DownloadModels(opts))
    } else if bench_only {
        Ok(CliCommand::Bench(opts))
    } else {
        Ok(CliCommand::Run(opts))
    }
}

fn main() {
    match parse_args(env::args()) {
        Ok(CliCommand::Help) => print!("{HELP}"),
        Ok(CliCommand::DownloadModels(opts)) => {
            match ensure_model_files(opts.ocr.model, opts.ocr.model_dir.as_deref()) {
                Ok(Some((det, rec, dict))) => {
                    println!(
                        "Ready ({}):\n  det:  {}",
                        opts.ocr.model.label(),
                        det.display()
                    );
                    if let Some(rec) = rec {
                        println!("  rec:  {}", rec.display());
                    }
                    if let Some(dict) = dict {
                        println!("  dict: {}", dict.display());
                    }
                }
                Ok(None) => println!(
                    "{} uses system binaries (no model download needed).",
                    opts.ocr.model.label()
                ),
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
    use super::*;
    use crate::layout::{Granularity, OcrDocument, Selection, TextPos};
    use crate::ocr::{
        OcrConfig, OcrEngine, OcrModel, Rect, WordBox, bgra_to_pgm, merge_dual_pass,
        normalize_line_crop, pack_strip_pgm, parse_strip_tsv, parse_tesseract_tsv,
    };
    use crate::render::{OverlayCanvas, RenderParams};

    #[test]
    fn cli_parses_all_flags() {
        let CliCommand::Run(opts) = parse_args([
            "ocr-select".into(),
            "-m".into(),
            "medium".into(),
            "-l".into(),
            "vie+eng".into(),
            "--psm".into(),
            "6".into(),
            "--min-conf".into(),
            "50".into(),
            "--no-invert".into(),
            "--stdout".into(),
            "--notify".into(),
            "--no-primary".into(),
        ])
        .unwrap() else {
            panic!("expected Run");
        };
        assert_eq!(opts.ocr.model, OcrModel::PpOcrV6Medium);
        assert_eq!(opts.ocr.lang.as_deref(), Some("vie+eng"));
        assert_eq!(opts.ocr.psm, 6);
        assert_eq!(opts.ocr.min_conf, 50.0);
        assert!(!opts.ocr.dual_pass);
        assert!(opts.print_stdout);
        assert!(opts.notify);
        assert!(!opts.copy_primary);
    }

    #[test]
    fn pgm_conversion_light_dark_and_2x() {
        // 2x2 BGRA image: top-left white, top-right black, bottom-left red, bottom-right green
        let bgra = vec![
            255, 255, 255, 255, 0, 0, 0, 255, // row 0
            0, 0, 255, 255, 0, 255, 0, 255, // row 1
        ];
        let p1 = bgra_to_pgm(&bgra, 2, 2, Rect::new(0, 0, 2, 2), false, 1);
        assert!(p1.starts_with(b"P5\n2 2\n255\n"));
        let pixels = &p1[b"P5\n2 2\n255\n".len()..];
        assert_eq!(pixels.len(), 4);
        assert!(pixels[0] >= 250); // white
        assert_eq!(pixels[1], 0); // black

        let p1_inv = bgra_to_pgm(&bgra, 2, 2, Rect::new(0, 0, 2, 2), true, 1);
        let inv_px = &p1_inv[b"P5\n2 2\n255\n".len()..];
        assert!(inv_px[0] <= 5);
        assert_eq!(inv_px[1], 255);

        let p2 = bgra_to_pgm(&bgra, 2, 2, Rect::new(0, 0, 2, 2), false, 2);
        assert!(p2.starts_with(b"P5\n4 4\n255\n"));
        assert_eq!(p2.len(), b"P5\n4 4\n255\n".len() + 16);
    }

    #[test]
    fn tsv_parser_handles_utf8_vietnamese_scale_and_conf_filter() {
        let tsv = "\
level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext
4\t1\t1\t1\t1\t0\t10\t20\t200\t30\t-1\t
5\t1\t1\t1\t1\t1\t20\t40\t100\t30\t92.5\tXin
5\t1\t1\t1\t1\t2\t130\t40\t120\t30\t88.0\tchào
5\t1\t1\t1\t1\t3\t260\t40\t40\t30\t12.0\tnoise
";
        let words = parse_tesseract_tsv(tsv, 100, 50, 2, 35.0);
        assert_eq!(words.len(), 2);
        assert_eq!(words[0].text, "Xin");
        assert_eq!(words[0].rect, Rect::new(110, 70, 50, 15));
        assert_eq!(words[1].text, "chào");
        assert_eq!(words[1].char_count, 4);
        assert_eq!(words[1].slice_chars(1, 3), "hà");
    }

    #[test]
    fn dual_pass_merge_dedups_overlaps_and_keeps_both_themes() {
        let light = vec![
            WordBox::new(Rect::new(10, 10, 60, 20), "Hello".into(), 95.0),
            WordBox::new(Rect::new(100, 10, 60, 20), "garb".into(), 40.0),
        ];
        let dark = vec![
            WordBox::new(Rect::new(11, 10, 58, 20), "Hel1o".into(), 60.0),
            WordBox::new(Rect::new(100, 10, 60, 20), "World".into(), 92.0),
            WordBox::new(Rect::new(10, 50, 80, 20), "DarkOnly".into(), 91.0),
        ];
        let merged = merge_dual_pass(light, dark);
        let texts: Vec<&str> = merged.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(merged.len(), 3);
        assert!(texts.contains(&"Hello"));
        assert!(texts.contains(&"World"));
        assert!(texts.contains(&"DarkOnly"));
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

        // Smoke test software compositor on a small BGRA canvas (using dwm::config font & theme).
        let font = crate::render::HudFont::load(crate::render::default_dwm_font());
        assert!(font.is_some(), "should resolve dwm's font via fc-match");
        let theme = crate::render::Theme::from_dwm_config();
        assert_eq!(
            theme.hud_bg,
            crate::render::parse_hex_rgb(dwm::config::COL_GRAY1).unwrap()
        );
        assert_eq!(
            theme.hud_fg,
            crate::render::parse_hex_rgb(dwm::config::COL_GRAY4).unwrap()
        );
        assert_eq!(
            theme.hud_border,
            crate::render::parse_hex_rgb(dwm::config::COL_BORDER).unwrap()
        );
        let mut canvas = OverlayCanvas::new(420, 120, vec![40u8; 420 * 120 * 4], font, theme);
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
    fn live_tesseract_runs_on_synthetic_image() {
        // Verify tesseract pipeline executes end-to-end without temp files.
        let bgra = vec![255u8; 200 * 80 * 4];
        let engine = OcrEngine::new(OcrConfig {
            model: OcrModel::Tesseract,
            model_dir: None,
            lang: Some("eng".into()),
            psm: 11,
            min_conf: 35.0,
            dual_pass: false,
        });
        let res = engine.run(&bgra, 200, 80, Rect::new(0, 0, 200, 80));
        assert!(res.is_ok(), "tesseract should run cleanly: {res:?}");
    }

    #[test]
    fn default_model_is_hybrid_and_parses_all_variants() {
        assert_eq!(OcrConfig::default().model, OcrModel::Hybrid);
        assert_eq!(OcrModel::parse("hybrid").unwrap(), OcrModel::Hybrid);
        assert_eq!(OcrModel::parse("auto").unwrap(), OcrModel::Hybrid);
        assert_eq!(OcrModel::parse("vi").unwrap(), OcrModel::Hybrid);
        assert_eq!(OcrModel::parse("tiny").unwrap(), OcrModel::PpOcrV6Tiny);
        assert_eq!(OcrModel::parse("small").unwrap(), OcrModel::PpOcrV6Small);
        assert_eq!(OcrModel::parse("medium").unwrap(), OcrModel::PpOcrV6Medium);
        assert_eq!(OcrModel::parse("tesseract").unwrap(), OcrModel::Tesseract);
    }

    #[test]
    fn normalize_line_crop_handles_light_dark_and_midgray_polarity() {
        // 40x20 image with white text (245) on a medium-grey pill (180) -> must invert to dark ink on white bg.
        let (w, h) = (40usize, 20usize);
        let mut bgra = vec![180u8; w * h * 4];
        for y in 6..14 {
            for x in 10..30 {
                let idx = (y * w + x) * 4;
                bgra[idx] = 245;
                bgra[idx + 1] = 245;
                bgra[idx + 2] = 245;
                bgra[idx + 3] = 255;
            }
        }
        let norm = normalize_line_crop(&bgra, w, h, Rect::new(0, 0, w as i32, h as i32));
        // Upscaled from 20px into Tesseract's target band (40px).
        assert_eq!(norm.h, 40);
        assert_eq!(norm.w, 80);
        // Corner background must normalize to pure white (255), center glyph stroke to dark (<= 10).
        assert_eq!(norm.pixels[0], 255);
        assert!(norm.pixels[(norm.h / 2) * norm.w + (norm.w / 2)] <= 10);
    }

    #[test]
    fn strip_packing_and_tsv_roundtrip_preserves_vietnamese_and_coords() {
        let bgra = vec![255u8; 400 * 200 * 4];
        let line1 = normalize_line_crop(&bgra, 400, 200, Rect::new(50, 30, 120, 20));
        let line2 = normalize_line_crop(&bgra, 400, 200, Rect::new(50, 70, 160, 20));
        let (pgm, bands) = pack_strip_pgm(&[line1, line2]);
        assert!(pgm.starts_with(b"P5\n"));
        assert_eq!(bands.len(), 2);

        // Simulate Tesseract TSV hits in each band with full Vietnamese diacritics.
        let tsv = format!(
            "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
             5\t1\t1\t1\t1\t1\t20\t{}\t100\t30\t93.0\tĐỒNG\n\
             5\t1\t1\t1\t2\t1\t40\t{}\t120\t30\t91.5\tĐiện\n",
            bands[0].strip_y + 4,
            bands[1].strip_y + 4,
        );
        let words = parse_strip_tsv(&tsv, &bands, 40.0);
        assert_eq!(words.len(), 2);
        assert_eq!(words[0].text, "ĐỒNG");
        assert_eq!(words[0].rect.x, 50);
        assert_eq!(words[0].rect.y, 32);
        assert_eq!(words[1].text, "Điện");
        assert_eq!(words[1].rect.x, 60);
        assert_eq!(words[1].rect.y, 72);
    }
}
