//! Bundled model bytes, runtime model cache discovery, PID-unique downloads, and SHA-256 checks.

use std::env;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};

use super::OcrModel;

const HF_PPOCRV6_BASE: &str = "https://huggingface.co/42ailab/PaddleOCR-ONNX/resolve/main";
const MS_OAR_BASE: &str = "https://www.modelscope.cn/models/greatv/oar-ocr/resolve/master";
const HF_VIESVTR_BASE: &str = "https://huggingface.co/ngocthua830/viesvtr/resolve/main/weights";

const VIESVTR_DET_FILE: &str = "pp-ocrv6_small_det.onnx";
const VIESVTR_REC_FILE: &str = "viesvtr_v7.onnx";

pub(crate) mod bundled {
    include!(concat!(env!("OUT_DIR"), "/bundled_models.rs"));
}

/// Byte sizes `(det_bytes, rec_bytes)` of the VieSVTR v7 ONNX models embedded at build time.
pub fn bundled_viesvtr_sizes() -> (usize, usize) {
    (
        bundled::BUNDLED_VIESVTR_DET.len(),
        bundled::BUNDLED_VIESVTR_REC.len(),
    )
}

/// Pinned SHA-256 digests for known ONNX model and dictionary artifacts.
fn expected_sha256(filename: &str) -> Option<&'static str> {
    match filename {
        "pp-ocrv6_small_det.onnx" => {
            Some("d73e0058b7a8086bbd57f3d10b8bcd4ff95363f67e06e2762b5e814fe9c9410e")
        }
        "pp-ocrv6_small_rec.onnx" => {
            Some("5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634")
        }
        "pp-ocrv6_tiny_det.onnx" => {
            Some("193bab7a04fca699a6c82e6abb5b81bdb28177f0abd4062552b04908dafb19f8")
        }
        "pp-ocrv6_tiny_rec.onnx" => {
            Some("9ef676d6ed3c88256a2d92c640c44f25b0c40947e111b14b8be8f594091563e6")
        }
        "ppocrv6_dict.txt" => {
            Some("b5f2bfe2bdd9448429e3e82b51c789775d9b42f2403d082b00662eb77e401c5d")
        }
        "ppocrv6_tiny_dict.txt" => {
            Some("c5cbe34ef40c29c4df07ed012bf96569cb69a2d2a01a07027e9f13cb832bd9cd")
        }
        "viesvtr_v7.onnx" => {
            Some("da8dc9cac938472d97373e7eb88768e7e4e98300c4c4687c3766fbcb29d36b5e")
        }
        _ => None,
    }
}

fn ppocrv6_files(
    model: OcrModel,
) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
    match model {
        OcrModel::VieSvtr => None,
        OcrModel::PpOcrV6Tiny => Some((
            MS_OAR_BASE,
            "pp-ocrv6_tiny_det.onnx",
            "pp-ocrv6_tiny_rec.onnx",
            "ppocrv6_tiny_dict.txt",
        )),
        OcrModel::PpOcrV6Small => Some((
            HF_PPOCRV6_BASE,
            "pp-ocrv6_small_det.onnx",
            "pp-ocrv6_small_rec.onnx",
            "ppocrv6_dict.txt",
        )),
        OcrModel::PpOcrV6Medium => Some((
            HF_PPOCRV6_BASE,
            "pp-ocrv6_medium_det.onnx",
            "pp-ocrv6_medium_rec.onnx",
            "ppocrv6_dict.txt",
        )),
    }
}

/// Default local cache directory for downloaded ONNX models (`$XDG_DATA_HOME/ocr-select/models`).
pub fn default_model_dir() -> PathBuf {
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
    PathBuf::from(".ocr-select-models")
}

fn temp_part_path(dest: &Path) -> PathBuf {
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "model".to_string());
    dest.with_file_name(format!("{name}.{}.part", process::id()))
}

fn download_file(url: &str, dest: &Path, filename: &str) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let tmp = temp_part_path(dest);
    let status = Command::new("curl")
        .args(["-fSL", "--retry", "2", "-o"])
        .arg(&tmp)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("failed to run curl: {e}"))?;
    if !status.status.success() {
        let _ = fs::remove_file(&tmp);
        let stderr = String::from_utf8_lossy(&status.stderr);
        return Err(format!("download failed for {url}: {}", stderr.trim()));
    }
    let len = fs::metadata(&tmp)
        .map_err(|e| format!("failed to stat {}: {e}", tmp.display()))?
        .len();
    if len == 0 {
        let _ = fs::remove_file(&tmp);
        return Err(format!("downloaded {} is empty", dest.display()));
    }
    if let Some(expected) = expected_sha256(filename) {
        let actual =
            sha256_file_hex(&tmp).map_err(|e| format!("failed to hash {}: {e}", tmp.display()))?;
        if actual != expected {
            let _ = fs::remove_file(&tmp);
            return Err(format!(
                "SHA-256 mismatch for {filename}: expected {expected}, got {actual}"
            ));
        }
    }
    fs::rename(&tmp, dest).map_err(|e| format!("failed to finalize {}: {e}", dest.display()))?;
    Ok(())
}

fn ensure_cached_file(url: &str, dest: &Path, filename: &str) -> Result<(), String> {
    let exists_nonempty = fs::metadata(dest).is_ok_and(|m| m.len() > 0);
    if exists_nonempty {
        if let Some(expected) = expected_sha256(filename) {
            if sha256_file_hex(dest).is_ok_and(|actual| actual == expected) {
                return Ok(());
            }
        } else {
            return Ok(());
        }
    }
    download_file(url, dest, filename)
}

/// Ensure all required ONNX files for `model` exist on disk, downloading them once if absent.
/// Returns `(det_path, rec_path, optional_dict_path)`.
pub fn ensure_model_files(
    model: OcrModel,
    model_dir: Option<&Path>,
) -> Result<(PathBuf, PathBuf, Option<PathBuf>), String> {
    let dir = model_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(default_model_dir);

    if model == OcrModel::VieSvtr {
        let det = dir.join(VIESVTR_DET_FILE);
        let rec = dir.join(VIESVTR_REC_FILE);
        ensure_cached_file(
            &format!("{HF_PPOCRV6_BASE}/{VIESVTR_DET_FILE}"),
            &det,
            VIESVTR_DET_FILE,
        )?;
        ensure_cached_file(
            &format!("{HF_VIESVTR_BASE}/{VIESVTR_REC_FILE}"),
            &rec,
            VIESVTR_REC_FILE,
        )?;
        return Ok((det, rec, None));
    }

    let (base_url, det_name, rec_name, dict_name) =
        ppocrv6_files(model).ok_or_else(|| "missing ONNX model spec".to_string())?;
    let det = dir.join(det_name);
    let rec = dir.join(rec_name);
    let dict = dir.join(dict_name);

    for (name, path) in [(det_name, &det), (rec_name, &rec), (dict_name, &dict)] {
        ensure_cached_file(&format!("{base_url}/{name}"), path, name)?;
    }

    Ok((det, rec, Some(dict)))
}

// --- Pure-Rust FIPS 180-4 SHA-256 ---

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

pub(crate) fn sha256_file_hex(path: &Path) -> io::Result<String> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_standard_test_vectors() {
        let mut h = Sha256::new();
        h.update(b"abc");
        assert_eq!(
            h.finalize_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        let h_empty = Sha256::new();
        assert_eq!(
            h_empty.finalize_hex(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn bundled_models_match_pinned_sha256() {
        let mut h_det = Sha256::new();
        h_det.update(bundled::BUNDLED_VIESVTR_DET);
        assert_eq!(
            h_det.finalize_hex(),
            expected_sha256(VIESVTR_DET_FILE).unwrap()
        );

        let mut h_rec = Sha256::new();
        h_rec.update(bundled::BUNDLED_VIESVTR_REC);
        assert_eq!(
            h_rec.finalize_hex(),
            expected_sha256(VIESVTR_REC_FILE).unwrap()
        );
    }
}
