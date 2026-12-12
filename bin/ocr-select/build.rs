//! Build script that ensures the default `VieSVTR v7` OCR ONNX models
//! (`pp-ocrv6_small_det.onnx` and `viesvtr_v7.onnx`) are downloaded once into a
//! persistent cache directory (or `$OUT_DIR`) and generates `$OUT_DIR/bundled_models.rs`
//! so they are embedded directly into the `ocr-select` binary at compile time.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const MODELS: &[(&str, &str, u64)] = &[
    ("BUNDLED_VIESVTR_DET", "pp-ocrv6_small_det.onnx", 1_000_000),
    ("BUNDLED_VIESVTR_REC", "viesvtr_v7.onnx", 1_000_000),
];

fn model_url(filename: &str) -> &'static str {
    match filename {
        "pp-ocrv6_small_det.onnx" => {
            "https://huggingface.co/42ailab/PaddleOCR-ONNX/resolve/main/pp-ocrv6_small_det.onnx"
        }
        "viesvtr_v7.onnx" => {
            "https://huggingface.co/ngocthua830/viesvtr/resolve/main/weights/viesvtr_v7.onnx"
        }
        _ => unreachable!("unknown bundled model"),
    }
}

fn cache_dir(out_dir: &Path) -> PathBuf {
    if let Some(override_dir) = env::var_os("OCR_SELECT_MODEL_DIR")
        && !override_dir.is_empty()
    {
        return PathBuf::from(override_dir);
    }
    if let Some(xdg) = env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("ocr-select").join("models");
    }
    if let Some(home) = env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("ocr-select")
            .join("models");
    }
    out_dir.join("models")
}

fn download_file(url: &str, dest: &Path, min_bytes: u64) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let tmp = dest.with_extension("part");
    let output = Command::new("curl")
        .args(["-fSL", "--retry", "2", "-o"])
        .arg(&tmp)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("failed to launch curl for {url}: {e}"))?;
    if !output.status.success() {
        let _ = fs::remove_file(&tmp);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("curl failed for {url}: {}", stderr.trim()));
    }
    let len = fs::metadata(&tmp)
        .map_err(|e| format!("failed to stat {}: {e}", tmp.display()))?
        .len();
    if len < min_bytes {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "downloaded {} is unexpectedly small ({len} bytes < {min_bytes})",
            dest.display()
        ));
    }
    fs::rename(&tmp, dest).map_err(|e| format!("failed to finalize {}: {e}", dest.display()))?;
    Ok(())
}

fn ensure_model(primary_dir: &Path, out_dir: &Path, filename: &str, min_bytes: u64) -> PathBuf {
    let primary = primary_dir.join(filename);
    if fs::metadata(&primary).is_ok_and(|m| m.len() >= min_bytes) {
        return primary;
    }

    let url = model_url(filename);
    if download_file(url, &primary, min_bytes).is_ok() {
        return primary;
    }

    // Fall back to `$OUT_DIR/models` if the user cache directory isn't writable (e.g. sandbox).
    let fallback = out_dir.join("models").join(filename);
    if fs::metadata(&fallback).is_ok_and(|m| m.len() >= min_bytes) {
        return fallback;
    }
    download_file(url, &fallback, min_bytes)
        .unwrap_or_else(|e| panic!("failed to fetch build-time OCR model {filename}: {e}"));
    fallback
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=OCR_SELECT_MODEL_DIR");
    println!("cargo:rerun-if-env-changed=XDG_DATA_HOME");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR must be set"));
    let primary_dir = cache_dir(&out_dir);

    let mut generated = String::new();
    for &(const_name, filename, min_bytes) in MODELS {
        let path = ensure_model(&primary_dir, &out_dir, filename, min_bytes);
        println!("cargo:rerun-if-changed={}", path.display());
        generated.push_str(&format!(
            "pub const {const_name}: &[u8] = include_bytes!({:?});\n",
            path.to_str()
                .expect("model path must be valid UTF-8 for include_bytes!"),
        ));
    }

    let dest = out_dir.join("bundled_models.rs");
    let unchanged = fs::read_to_string(&dest).is_ok_and(|existing| existing == generated);
    if !unchanged {
        fs::write(&dest, generated)
            .unwrap_or_else(|e| panic!("failed to write {}: {e}", dest.display()));
    }
}
