//! Build script that locates or downloads the default `VieSVTR v7` OCR ONNX models
//! (`pp-ocrv6_small_det.onnx` and `viesvtr_v7.onnx`) and generates `$OUT_DIR/bundled_models.rs`
//! so they are embedded directly into the `ocr-select` binary at compile time.
//!
//! Policy:
//! - Never writes into `$HOME` or `$XDG_DATA_HOME` during `cargo build`.
//! - Reuses an existing cached model from `$OCR_SELECT_MODEL_DIR`, `$XDG_DATA_HOME`, or `$HOME`
//!   if present and its SHA-256 digest matches the pinned digest.
//! - Otherwise downloads into `$OUT_DIR/models/` using a PID-unique `.part` file and verifies
//!   the SHA-256 digest before atomically renaming into place.

use std::env;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};

struct BundledModel {
    const_name: &'static str,
    filename: &'static str,
    url: &'static str,
    sha256: &'static str,
}

const MODELS: &[BundledModel] = &[
    BundledModel {
        const_name: "BUNDLED_VIESVTR_DET",
        filename: "pp-ocrv6_small_det.onnx",
        url: "https://huggingface.co/42ailab/PaddleOCR-ONNX/resolve/main/pp-ocrv6_small_det.onnx",
        sha256: "d73e0058b7a8086bbd57f3d10b8bcd4ff95363f67e06e2762b5e814fe9c9410e",
    },
    BundledModel {
        const_name: "BUNDLED_VIESVTR_REC",
        filename: "viesvtr_v7.onnx",
        url: "https://huggingface.co/ngocthua830/viesvtr/resolve/main/weights/viesvtr_v7.onnx",
        sha256: "da8dc9cac938472d97373e7eb88768e7e4e98300c4c4687c3766fbcb29d36b5e",
    },
];

fn readonly_cache_dir() -> Option<PathBuf> {
    if let Some(override_dir) = env::var_os("OCR_SELECT_MODEL_DIR")
        && !override_dir.is_empty()
    {
        return Some(PathBuf::from(override_dir));
    }
    if let Some(xdg) = env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("ocr-select").join("models"));
    }
    if let Some(home) = env::var_os("HOME")
        && !home.is_empty()
    {
        return Some(
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("ocr-select")
                .join("models"),
        );
    }
    None
}

fn temp_part_path(dest: &Path) -> PathBuf {
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "model".to_string());
    dest.with_file_name(format!("{name}.{}.part", process::id()))
}

fn download_verified(url: &str, dest: &Path, expected_sha256: &str) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let tmp = temp_part_path(dest);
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
    let actual =
        sha256_file_hex(&tmp).map_err(|e| format!("failed to hash {}: {e}", tmp.display()))?;
    if actual != expected_sha256 {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "SHA-256 mismatch for {}: expected {expected_sha256}, got {actual}",
            dest.display()
        ));
    }
    fs::rename(&tmp, dest).map_err(|e| format!("failed to finalize {}: {e}", dest.display()))?;
    Ok(())
}

fn file_matches_sha256(path: &Path, expected_sha256: &str) -> bool {
    sha256_file_hex(path).is_ok_and(|digest| digest == expected_sha256)
}

fn ensure_model(readonly_cache: Option<&Path>, out_dir: &Path, model: &BundledModel) -> PathBuf {
    // 1. Reuse existing user cache read-only if present and hash-verified.
    if let Some(cache_dir) = readonly_cache {
        let cached = cache_dir.join(model.filename);
        if file_matches_sha256(&cached, model.sha256) {
            return cached;
        }
    }

    // 2. Otherwise store/download strictly inside `$OUT_DIR/models/`.
    let out_path = out_dir.join("models").join(model.filename);
    if file_matches_sha256(&out_path, model.sha256) {
        return out_path;
    }

    download_verified(model.url, &out_path, model.sha256).unwrap_or_else(|e| {
        panic!(
            "failed to fetch build-time OCR model {}: {e}",
            model.filename
        )
    });
    out_path
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=OCR_SELECT_MODEL_DIR");
    println!("cargo:rerun-if-env-changed=XDG_DATA_HOME");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR must be set"));
    let readonly_cache = readonly_cache_dir();

    let mut generated = String::new();
    for model in MODELS {
        let path = ensure_model(readonly_cache.as_deref(), &out_dir, model);
        println!("cargo:rerun-if-changed={}", path.display());
        generated.push_str(&format!(
            "pub const {}: &[u8] = include_bytes!({:?});\n",
            model.const_name,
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

// --- Pure-Rust FIPS 180-4 SHA-256 (zero external build-dependencies) ---

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len += data.len() as u64;
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            let take = need.min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let block: &[u8; 64] = data[..64].try_into().expect("64 bytes");
            self.compress(block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_len * 8;
        self.update(&[0x80]);
        if self.buf_len > 56 {
            let pad = [0u8; 64];
            self.update(&pad[..64 - self.buf_len]);
        }
        let pad = [0u8; 56];
        self.update(&pad[..56 - self.buf_len]);
        self.update(&bit_len.to_be_bytes());

        let mut hex = String::with_capacity(64);
        for word in self.state {
            use std::fmt::Write;
            let _ = write!(&mut hex, "{word:08x}");
        }
        hex
    }
}

fn sha256_file_hex(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65_536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}
