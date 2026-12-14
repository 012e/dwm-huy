//! Regression tests: real screenshots (styled / dotted QR codes) must be detected.
//! Uses the crate's `qr` module directly since `capture-menu` is a binary crate.

#[path = "../src/qr.rs"]
#[allow(dead_code)]
mod qr;

fn scan(path: &str) -> Vec<String> {
    let im = image::open(path).expect("fixture").to_rgba8();
    let (w, h) = (im.width() as usize, im.height() as usize);
    let mut bgra = im.into_raw();
    for px in bgra.as_chunks_mut::<4>().0.iter_mut() {
        px.swap(0, 2);
    }
    qr::scan_bgra_qr(&bgra, w, h)
        .into_iter()
        .map(|m| m.text)
        .collect()
}

#[test]
fn styled_dot_qr_with_logo_is_detected() {
    let found = scan(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/zalo_styled_qr.jpg"
    ));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("https://dfasdf"), "{found:?}");
}

#[test]
fn google_results_page_detects_styled_and_small_codes() {
    let found = scan(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/google_qr_results.jpg"
    ));
    for want in [
        "http://en.m.wikipedia.org",
        "https://freeqrscanner.page.link/naxz",
        "https://demo.qrplanet.com/vdipuh",
        "https://www.the-qrcode-generator.com/",
    ] {
        assert!(found.iter().any(|t| t == want), "missing {want}: {found:?}");
    }
}
