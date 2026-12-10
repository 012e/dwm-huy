use std::collections::HashSet;
use std::env;
use std::fmt;
use std::fs;
use std::io::Write;
use std::os::unix::io::RawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, SystemTime};

use numbat::module_importer::{BuiltinModuleImporter, ModuleImporter};
use numbat::resolver::{CodeSource, ModulePath};
use numbat::value::Value;
use numbat::{
    Context, FormatOptions, InterpreterResult, InterpreterSettings, NumbatError, TypeCheckError,
};
use regex::Regex;

const JSDELIVR_EUR_URL: &str =
    "https://cdn.jsdelivr.net/npm/@fawazahmed0/currency-api@latest/v1/currencies/eur.json";
const OPEN_ER_API_EUR_URL: &str = "https://open.er-api.com/v6/latest/EUR";
const ECB_XML_URL: &str = "https://www.ecb.europa.eu/stats/eurofxref/eurofxref-daily.xml";
const RATES_CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);

const EXTRA_CURRENCIES_NBT: &str = r#"
@name("Vietnamese dong")
@aliases(vietnamese_dongs, dong, VND: short, vnd, ₫)
unit vietnamese_dong: Money = EUR / exchange_rate("VND")
"#;

static CURRENCY_IDENTIFIERS: OnceLock<HashSet<String>> = OnceLock::new();
static EXCHANGE_RATES_READY: OnceLock<bool> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvalOutcome {
    Value(String),
    Loading,
    None,
}

struct WakeReadFd(RawFd);

impl Drop for WakeReadFd {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.0);
        }
    }
}

struct WakeWriteFd(RawFd);

impl WakeWriteFd {
    fn signal(&self) {
        let byte: u8 = 1;
        unsafe {
            let _ = libc::write(self.0, &byte as *const u8 as *const libc::c_void, 1);
        }
    }
}

impl Drop for WakeWriteFd {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.0);
        }
    }
}

fn create_wake_pipe() -> Option<(WakeReadFd, WakeWriteFd)> {
    let mut fds = [0 as libc::c_int; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return None;
    }
    for &fd in &fds {
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
            let fd_flags = libc::fcntl(fd, libc::F_GETFD);
            if fd_flags >= 0 {
                libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC);
            }
        }
    }
    Some((WakeReadFd(fds[0]), WakeWriteFd(fds[1])))
}

enum CurrencyState {
    Idle,
    Loading {
        rx: Receiver<Option<String>>,
        wake_read: Option<WakeReadFd>,
    },
    Ready,
}

type FetchFn = Box<dyn FnOnce(Option<PathBuf>) -> Option<String> + Send>;

pub struct NumbatEvaluator {
    base_ctx: Option<Context>,
    currency_state: CurrencyState,
    rates_cache_path: Option<PathBuf>,
    custom_fetcher: Option<FetchFn>,
    last_input: Option<String>,
    last_outcome: EvalOutcome,
}

impl Default for NumbatEvaluator {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for NumbatEvaluator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NumbatEvaluator")
            .field("initialized", &self.base_ctx.is_some())
            .field("loading", &self.is_loading())
            .finish()
    }
}

impl NumbatEvaluator {
    pub fn new() -> Self {
        Self::with_rates_cache(default_rates_cache_path())
    }

    pub fn with_rates_cache(rates_cache_path: Option<PathBuf>) -> Self {
        Self {
            base_ctx: None,
            currency_state: CurrencyState::Idle,
            rates_cache_path,
            custom_fetcher: None,
            last_input: None,
            last_outcome: EvalOutcome::None,
        }
    }

    #[cfg(test)]
    fn with_custom_fetcher<F>(rates_cache_path: Option<PathBuf>, fetcher: F) -> Self
    where
        F: FnOnce(Option<PathBuf>) -> Option<String> + Send + 'static,
    {
        Self {
            base_ctx: None,
            currency_state: CurrencyState::Idle,
            rates_cache_path,
            custom_fetcher: Some(Box::new(fetcher)),
            last_input: None,
            last_outcome: EvalOutcome::None,
        }
    }

    pub fn is_loading(&self) -> bool {
        matches!(self.currency_state, CurrencyState::Loading { .. })
    }

    /// File descriptor that becomes readable when an in-flight background rate fetch completes.
    pub fn wake_fd(&self) -> Option<RawFd> {
        match &self.currency_state {
            CurrencyState::Loading { wake_read, .. } => wake_read.as_ref().map(|w| w.0),
            _ => None,
        }
    }

    /// Check if an in-flight background currency fetch has completed, installing rates into the
    /// context without blocking. Returns `true` if state transitioned and the UI should redraw.
    pub fn poll_rates_ready(&mut self) -> bool {
        let fetched = match &self.currency_state {
            CurrencyState::Loading { rx, .. } => match rx.try_recv() {
                Ok(xml) => Some(xml),
                Err(TryRecvError::Disconnected) => Some(None),
                Err(TryRecvError::Empty) => None,
            },
            _ => None,
        };

        let xml_opt = match fetched {
            Some(v) => v,
            None => return false,
        };

        let _ = xml_opt.map(|xml| self.install_rates_xml(&xml));
        self.currency_state = CurrencyState::Ready;
        // Invalidate cached input so the next draw re-evaluates with loaded currencies.
        self.last_input = None;
        self.last_outcome = EvalOutcome::None;
        true
    }

    /// Evaluate `input` as a Numbat expression without blocking on network I/O.
    ///
    /// Lazily initializes the Numbat prelude on first non-empty call, loads cached currency
    /// rates synchronously when fresh on disk, or spawns a background fetch returning
    /// `EvalOutcome::Loading` when rates must be fetched over the network.
    pub fn eval(&mut self, input: &str) -> EvalOutcome {
        self.poll_rates_ready();

        let trimmed = input.trim();
        if trimmed.is_empty() {
            return EvalOutcome::None;
        }

        if let Some(last) = &self.last_input {
            if last == trimmed {
                return self.last_outcome.clone();
            }
        }

        let outcome = self.eval_uncached(trimmed);
        self.last_input = Some(trimmed.to_owned());
        self.last_outcome = outcome.clone();
        outcome
    }

    fn ensure_context(&mut self) -> &mut Context {
        self.base_ctx.get_or_insert_with(|| {
            let mut ctx = Context::new(BuiltinModuleImporter::default());
            let mut settings = silent_settings();
            let _ = ctx.interpret_with_settings(&mut settings, "use prelude", CodeSource::Internal);
            ctx
        })
    }

    fn eval_uncached(&mut self, input: &str) -> EvalOutcome {
        let mut ctx = self.ensure_context().clone();
        let mut settings = silent_settings();

        match ctx.interpret_with_settings(&mut settings, input, CodeSource::Text) {
            Ok((_, result)) => match format_result(&result) {
                Some(s) => EvalOutcome::Value(s),
                None => EvalOutcome::None,
            },
            Err(err) => {
                if !is_unknown_currency_error(&err) {
                    return EvalOutcome::None;
                }

                match &self.currency_state {
                    CurrencyState::Idle => {
                        // Fast non-blocking path: fresh disk cache or rates already set in process.
                        if self.custom_fetcher.is_none() {
                            if let Some(xml) = self.read_fresh_cached_xml() {
                                let ok = self.install_rates_xml(&xml);
                                self.currency_state = CurrencyState::Ready;
                                if ok {
                                    return self.eval_after_currencies_loaded(input);
                                }
                                return EvalOutcome::None;
                            }
                            if let Some(&already_ready) = EXCHANGE_RATES_READY.get() {
                                let ok = already_ready && self.load_currency_modules_into_ctx();
                                self.currency_state = CurrencyState::Ready;
                                if ok {
                                    return self.eval_after_currencies_loaded(input);
                                }
                                return EvalOutcome::None;
                            }
                        }

                        // Cold / stale cache: fetch in background thread so UI never blocks.
                        self.start_background_rates_fetch();
                        EvalOutcome::Loading
                    }
                    CurrencyState::Loading { .. } => EvalOutcome::Loading,
                    CurrencyState::Ready => EvalOutcome::None,
                }
            }
        }
    }

    fn eval_after_currencies_loaded(&mut self, input: &str) -> EvalOutcome {
        let mut retry_ctx = self.ensure_context().clone();
        let mut retry_settings = silent_settings();
        match retry_ctx.interpret_with_settings(&mut retry_settings, input, CodeSource::Text) {
            Ok((_, result)) => match format_result(&result) {
                Some(s) => EvalOutcome::Value(s),
                None => EvalOutcome::None,
            },
            Err(_) => EvalOutcome::None,
        }
    }

    fn read_fresh_cached_xml(&self) -> Option<String> {
        let path = self.rates_cache_path.as_deref()?;
        if is_cache_fresh(path) {
            read_cached_xml(path)
        } else {
            None
        }
    }

    fn install_rates_xml(&mut self, xml: &str) -> bool {
        let ready = *EXCHANGE_RATES_READY.get_or_init(|| {
            Context::set_exchange_rates(xml);
            true
        });
        ready && self.load_currency_modules_into_ctx()
    }

    fn load_currency_modules_into_ctx(&mut self) -> bool {
        let ctx = self.ensure_context();
        let mut settings = silent_settings();
        if ctx
            .interpret_with_settings(&mut settings, "use units::currencies", CodeSource::Internal)
            .is_err()
        {
            return false;
        }
        let _ = ctx.interpret_with_settings(
            &mut settings,
            EXTRA_CURRENCIES_NBT,
            CodeSource::Internal,
        );
        true
    }

    fn start_background_rates_fetch(&mut self) {
        let (tx, rx) = mpsc::channel();
        let (wake_read, wake_write) = match create_wake_pipe() {
            Some((r, w)) => (Some(r), Some(w)),
            None => (None, None),
        };
        let cache_path = self.rates_cache_path.clone();
        let custom_fetcher = self.custom_fetcher.take();

        thread::spawn(move || {
            let xml = match custom_fetcher {
                Some(f) => f(cache_path),
                None => fetch_and_cache_or_stale_xml(cache_path.as_deref()),
            };
            let _ = tx.send(xml);
            if let Some(writer) = wake_write {
                writer.signal();
            }
        });

        self.currency_state = CurrencyState::Loading { rx, wake_read };
    }
}

fn is_unknown_currency_error(err: &NumbatError) -> bool {
    match err {
        NumbatError::TypeCheckError(TypeCheckError::UnknownIdentifier(_, ident, _)) => {
            currency_identifiers().contains(ident.as_str())
        }
        _ => false,
    }
}

fn extract_unit_identifiers(source: &str, out: &mut HashSet<String>) {
    for line in source.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("@aliases(") {
            if let Some(inner) = rest.split(')').next() {
                for alias in inner.split(',') {
                    if let Some(name) = alias.split(':').next() {
                        let name = name.trim();
                        if !name.is_empty() {
                            out.insert(name.to_owned());
                        }
                    }
                }
            }
        } else if let Some(rest) = line.strip_prefix("unit ") {
            if let Some(name) = rest.split(':').next() {
                let name = name.trim();
                if !name.is_empty() {
                    out.insert(name.to_owned());
                }
            }
        }
    }
}

fn currency_identifiers() -> &'static HashSet<String> {
    CURRENCY_IDENTIFIERS.get_or_init(|| {
        let mut names = HashSet::new();
        let module_path = ModulePath(vec!["units".into(), "currencies".into()]);
        if let Some((source, _)) = BuiltinModuleImporter::default().import(&module_path) {
            extract_unit_identifiers(&source, &mut names);
        }
        extract_unit_identifiers(EXTRA_CURRENCIES_NBT, &mut names);
        names
    })
}

pub fn default_rates_cache_path() -> Option<PathBuf> {
    if let Ok(xdg) = env::var("XDG_CACHE_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("dmenu").join("exchange-rates.xml"));
        }
    }
    if let Ok(home) = env::var("HOME") {
        if !home.is_empty() {
            return Some(
                PathBuf::from(home)
                    .join(".cache")
                    .join("dmenu")
                    .join("exchange-rates.xml"),
            );
        }
    }
    None
}

fn looks_like_ecb_xml(xml: &str) -> bool {
    xml.contains("<Cube") && xml.contains("currency=") && xml.contains("rate=")
}

fn is_cache_fresh(path: &Path) -> bool {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(_) => return false,
    };
    let modified = match meta.modified() {
        Ok(t) => t,
        Err(_) => return false,
    };
    match SystemTime::now().duration_since(modified) {
        Ok(age) => age < RATES_CACHE_TTL,
        // File timestamp slightly in the future (clock skew): treat as fresh.
        Err(_) => true,
    }
}

fn read_cached_xml(path: &Path) -> Option<String> {
    let xml = fs::read_to_string(path).ok()?;
    if looks_like_ecb_xml(&xml) {
        Some(xml)
    } else {
        None
    }
}

fn write_cached_xml(path: &Path, xml: &str) {
    if let Some(parent) = path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    let tmp_name = format!(
        "{}.tmp.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("exchange-rates.xml"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);
    if fs::write(&tmp_path, xml.as_bytes()).is_ok() {
        let _ = fs::rename(&tmp_path, path);
    }
}

/// Convert a EUR-based JSON rate object (under `section_key`, e.g. `"eur"` or `"rates"`)
/// into the `<Cube currency="XXX" rate="YYY"/>` XML format expected by `Context::set_exchange_rates`.
fn json_rates_to_ecb_xml(json: &str, section_key: &str) -> Option<String> {
    let needle = format!("\"{}\"", section_key);
    let key_pos = json.find(&needle)?;
    let after_key = &json[key_pos + needle.len()..];
    let brace_start = after_key.find('{')?;
    let body = &after_key[brace_start + 1..];
    let brace_end = body.find('}')?;
    let object_body = &body[..brace_end];

    let entry_re =
        Regex::new(r#""([A-Za-z]{3})"\s*:\s*([0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?)"#).ok()?;

    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Cube>\n");
    let mut count = 0usize;
    for caps in entry_re.captures_iter(object_body) {
        let code = caps[1].to_ascii_uppercase();
        let rate_str = &caps[2];
        if let Ok(rate) = rate_str.parse::<f64>() {
            if rate.is_finite() && rate > 0.0 {
                xml.push_str(&format!(
                    "  <Cube currency=\"{}\" rate=\"{}\"/>\n",
                    code, rate_str
                ));
                count += 1;
            }
        }
    }
    xml.push_str("</Cube>\n");

    if count >= 10 {
        Some(xml)
    } else {
        None
    }
}

fn fetch_url_text(url: &str) -> Option<String> {
    let resp = attohttpc::get(url).timeout(HTTP_TIMEOUT).send().ok()?;
    if !resp.is_success() {
        return None;
    }
    resp.text().ok()
}

fn fetch_exchange_rates_xml() -> Option<String> {
    if let Some(json) = fetch_url_text(JSDELIVR_EUR_URL) {
        if let Some(xml) = json_rates_to_ecb_xml(&json, "eur") {
            return Some(xml);
        }
    }
    if let Some(json) = fetch_url_text(OPEN_ER_API_EUR_URL) {
        if let Some(xml) = json_rates_to_ecb_xml(&json, "rates") {
            return Some(xml);
        }
    }
    if let Some(xml) = fetch_url_text(ECB_XML_URL) {
        if looks_like_ecb_xml(&xml) {
            return Some(xml);
        }
    }
    None
}

fn fetch_and_cache_or_stale_xml(cache_path: Option<&Path>) -> Option<String> {
    if let Some(xml) = fetch_exchange_rates_xml() {
        if let Some(path) = cache_path {
            write_cached_xml(path, &xml);
        }
        return Some(xml);
    }

    // Offline fallback: reuse stale cached rates if available.
    cache_path.and_then(read_cached_xml)
}

fn silent_settings() -> InterpreterSettings {
    InterpreterSettings {
        print_fn: Box::new(|_| {}),
    }
}

fn format_options() -> FormatOptions {
    FormatOptions {
        digit_separator: String::new(),
        ..FormatOptions::default()
    }
}

fn format_result(result: &InterpreterResult) -> Option<String> {
    let value = match result {
        InterpreterResult::Value(v) => v,
        InterpreterResult::Continue => return None,
    };

    let formatted = match value {
        // Bare function names (e.g. "sin", "now", "hex") are not useful calculation results.
        Value::FunctionReference(_) => return None,
        Value::FormatSpecifiers(None) => return None,
        // Unquoted raw strings so e.g. `hex(255)` copies as `0xff`, not `"0xff"`.
        Value::String(s) => s.to_string(),
        other => other.pretty_print_with(&format_options()).to_string(),
    };

    let trimmed = formatted.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Copy `text` to the system clipboard using an external clipboard tool that persists
/// ownership after dmenu exits. Stdout and stderr are explicitly redirected to null so
/// backgrounded clipboard daemons (like `xclip`) never keep `dmenu_run`'s stdout pipe open.
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let candidates: &[(&str, &[&str])] = &[
        ("xclip", &["-in", "-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
        ("wl-copy", &[]),
    ];

    let mut last_err = None;
    for (prog, args) in candidates {
        match try_copy_with(prog, args, text) {
            Ok(()) => return Ok(()),
            Err(err) => last_err = Some(format!("{}: {}", prog, err)),
        }
    }

    Err(last_err
        .unwrap_or_else(|| "no clipboard utility found (tried xclip, xsel, wl-copy)".to_owned()))
}

fn try_copy_with(prog: &str, args: &[&str], text: &str) -> Result<(), String> {
    let mut child = Command::new(prog)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;

    if let Some(mut stdin) = child.stdin.take() {
        if let Err(e) = stdin.write_all(text.as_bytes()) {
            let _ = child.wait();
            return Err(e.to_string());
        }
    }

    let status = child.wait().map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("exited with status {}", status))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_RATES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Cube>
  <Cube currency="USD" rate="1.2"/>
  <Cube currency="JPY" rate="150.0"/>
  <Cube currency="GBP" rate="0.8"/>
  <Cube currency="CNY" rate="7.5"/>
  <Cube currency="AUD" rate="1.6"/>
  <Cube currency="CAD" rate="1.5"/>
  <Cube currency="CHF" rate="1.0"/>
  <Cube currency="VND" rate="25000.0"/>
  <Cube currency="BGN" rate="1.9558"/>
  <Cube currency="CZK" rate="25.0"/>
  <Cube currency="HUF" rate="400.0"/>
  <Cube currency="PLN" rate="4.3"/>
  <Cube currency="RON" rate="4.97"/>
  <Cube currency="TRY" rate="35.0"/>
  <Cube currency="BRL" rate="6.0"/>
  <Cube currency="HKD" rate="9.0"/>
  <Cube currency="IDR" rate="18000.0"/>
  <Cube currency="INR" rate="100.0"/>
  <Cube currency="KRW" rate="1500.0"/>
  <Cube currency="MYR" rate="5.0"/>
  <Cube currency="NZD" rate="1.8"/>
  <Cube currency="PHP" rate="65.0"/>
  <Cube currency="SGD" rate="1.5"/>
  <Cube currency="THB" rate="38.0"/>
  <Cube currency="DKK" rate="7.45"/>
  <Cube currency="SEK" rate="11.5"/>
  <Cube currency="ISK" rate="150.0"/>
  <Cube currency="NOK" rate="11.8"/>
  <Cube currency="ILS" rate="4.0"/>
  <Cube currency="ZAR" rate="20.0"/>
</Cube>"#;

    fn val(s: &str) -> EvalOutcome {
        EvalOutcome::Value(s.to_owned())
    }

    #[test]
    fn evaluates_basic_arithmetic() {
        let mut eval = NumbatEvaluator::new();
        assert_eq!(eval.eval("2 + 2"), val("4"));
        assert_eq!(eval.eval("(10 + 5) * 3"), val("45"));
        assert_eq!(eval.eval("2^10"), val("1024"));
        assert_eq!(eval.eval("1000 * 1000"), val("1000000"));
    }

    #[test]
    fn evaluates_units_and_conversions() {
        let mut eval = NumbatEvaluator::new();
        assert_eq!(eval.eval("100 cm to m"), val("1 m"));
        assert_eq!(eval.eval("1 hour to s"), val("3600 s"));
        assert_eq!(eval.eval("1024 MiB to GiB"), val("1 GiB"));
    }

    #[test]
    fn evaluates_functions_and_base_conversions() {
        let mut eval = NumbatEvaluator::new();
        assert_eq!(eval.eval("sin(pi / 2)"), val("1"));
        assert_eq!(eval.eval("hex(255)"), val("0xff"));
        assert_eq!(eval.eval("bin(10)"), val("0b1010"));
    }

    #[test]
    fn returns_none_for_unparsable_or_non_value_inputs() {
        let mut eval = NumbatEvaluator::new();
        assert_eq!(eval.eval(""), EvalOutcome::None);
        assert_eq!(eval.eval("   "), EvalOutcome::None);
        assert_eq!(eval.eval("firefox"), EvalOutcome::None);
        assert!(!eval.is_loading());
        assert_eq!(eval.eval("2 +"), EvalOutcome::None);
        assert_eq!(eval.eval("1 / 0"), EvalOutcome::None);
        assert_eq!(eval.eval("# comment"), EvalOutcome::None);
        assert_eq!(eval.eval("let x = 5"), EvalOutcome::None);
        assert_eq!(eval.eval("sin"), EvalOutcome::None);
        assert_eq!(eval.eval("now"), EvalOutcome::None);
    }

    #[test]
    fn stateless_across_keystrokes() {
        let mut eval = NumbatEvaluator::new();
        assert_eq!(eval.eval("let x = 5"), EvalOutcome::None);
        // `x` must not leak into subsequent evaluations
        assert_eq!(eval.eval("x + 1"), EvalOutcome::None);
        assert_eq!(eval.eval("let x = 5\nx * 2"), val("10"));
    }

    #[test]
    fn caches_repeated_identical_inputs() {
        let mut eval = NumbatEvaluator::new();
        assert_eq!(eval.eval("6 * 7"), val("42"));
        assert_eq!(eval.eval("  6 * 7  "), val("42"));
        assert_eq!(eval.eval("6 * 8"), val("48"));
    }

    #[test]
    fn currency_identifiers_include_builtin_chf_and_custom_vnd() {
        let ids = currency_identifiers();
        for code in [
            "USD", "$", "CHF", "chf", "VND", "vnd", "₫", "dong", "JPY", "GBP",
        ] {
            assert!(ids.contains(code), "missing currency identifier: {}", code);
        }
        assert!(!ids.contains("firefox"));
    }

    #[test]
    fn parses_json_feeds_into_ecb_xml() {
        let jsdelivr = r#"{
            "date": "2026-12-10",
            "eur": {
                "aud": 1.6, "cad": 1.5, "chf": 0.93, "cny": 7.5, "eur": 1,
                "gbp": 0.83, "hkd": 9.0, "jpy": 175.0, "sgd": 1.5, "usd": 1.08,
                "vnd": 28200.5
            }
        }"#;
        let xml = json_rates_to_ecb_xml(jsdelivr, "eur").expect("jsdelivr xml");
        assert!(xml.contains(r#"<Cube currency="CHF" rate="0.93"/>"#));
        assert!(xml.contains(r#"<Cube currency="VND" rate="28200.5"/>"#));
        assert!(xml.contains(r#"<Cube currency="USD" rate="1.08"/>"#));

        let open_er = r#"{
            "result": "success",
            "rates": {
                "AUD": 1.6, "CAD": 1.5, "CHF": 0.9296, "CNY": 7.5, "EUR": 1,
                "GBP": 0.834, "HKD": 9.0, "JPY": 175.3, "SGD": 1.5, "USD": 1.088,
                "VND": 28242.84
            }
        }"#;
        let xml2 = json_rates_to_ecb_xml(open_er, "rates").expect("open.er-api xml");
        assert!(xml2.contains(r#"<Cube currency="CHF" rate="0.9296"/>"#));
        assert!(xml2.contains(r#"<Cube currency="VND" rate="28242.84"/>"#));
    }

    #[test]
    fn evaluates_currency_conversions_including_vnd_and_chf() {
        let tmp = env::temp_dir().join(format!(
            "dmenu-numbat-rates-test-{}.xml",
            std::process::id()
        ));
        fs::write(&tmp, SAMPLE_RATES_XML).unwrap();

        let mut eval = NumbatEvaluator::with_rates_cache(Some(tmp.clone()));
        assert_eq!(eval.eval("3 USD to EUR"), val("2.5 €"));
        assert_eq!(eval.eval("100 EUR to USD"), val("120 $"));
        assert_eq!(eval.eval("3 USD to GBP"), val("2 £"));
        assert_eq!(eval.eval("2 CHF to VND"), val("50000 VND"));
        assert_eq!(eval.eval("2 chf to vnd"), val("50000 VND"));
        assert_eq!(eval.eval("50000 vnd to chf"), val("2 CHF"));
        assert_eq!(eval.eval("50000 VND to CHF"), val("2 CHF"));
        assert_eq!(eval.eval("25000 ₫ to EUR"), val("1 €"));

        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn nonblocking_loading_then_wakes_and_evaluates() {
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let mut eval = NumbatEvaluator::with_custom_fetcher(None, move |_| {
            let _ = release_rx.recv();
            Some(SAMPLE_RATES_XML.to_owned())
        });

        // Must immediately return Loading without blocking.
        assert_eq!(eval.eval("2 CHF to VND"), EvalOutcome::Loading);
        assert!(eval.is_loading());
        let wake_fd = eval.wake_fd().expect("expected wake pipe fd while loading");

        // Non-currency expressions still evaluate immediately while rates load.
        assert_eq!(eval.eval("2 + 2"), val("4"));
        assert_eq!(eval.eval("50000 vnd to chf"), EvalOutcome::Loading);

        // Release background fetcher and wait on wake_fd via poll(2).
        release_tx.send(()).unwrap();
        let mut pfd = libc::pollfd {
            fd: wake_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let polled = unsafe { libc::poll(&mut pfd, 1, 2000) };
        assert_eq!(polled, 1, "wake_fd should become readable when fetch completes");
        assert!(eval.poll_rates_ready());
        assert!(!eval.is_loading());
        assert!(eval.wake_fd().is_none());

        assert_eq!(eval.eval("50000 vnd to chf"), val("2 CHF"));
        assert_eq!(eval.eval("2 CHF to VND"), val("50000 VND"));
    }

    #[test]
    #[ignore]
    fn live_rates_fetch_and_vnd_chf_conversion() {
        let tmp = env::temp_dir().join(format!(
            "dmenu-numbat-live-rates-{}.xml",
            std::process::id()
        ));
        let _ = fs::remove_file(&tmp);

        let mut eval = NumbatEvaluator::with_rates_cache(Some(tmp.clone()));
        assert_eq!(eval.eval("3 USD to EUR"), EvalOutcome::Loading);
        let wake_fd = eval.wake_fd().expect("expected wake_fd");
        let mut pfd = libc::pollfd {
            fd: wake_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let polled = unsafe { libc::poll(&mut pfd, 1, 10_000) };
        assert_eq!(polled, 1, "timed out waiting for live rates fetch");
        assert!(eval.poll_rates_ready());

        match eval.eval("3 USD to EUR") {
            EvalOutcome::Value(s) => assert!(s.ends_with('€'), "unexpected: {}", s),
            other => panic!("unexpected USD->EUR outcome: {:?}", other),
        }
        match eval.eval("50 chf to vnd") {
            EvalOutcome::Value(s) => assert!(s.ends_with("VND"), "unexpected: {}", s),
            other => panic!("unexpected CHF->VND outcome: {:?}", other),
        }
        match eval.eval("100000 VND to CHF") {
            EvalOutcome::Value(s) => assert!(s.ends_with("CHF"), "unexpected: {}", s),
            other => panic!("unexpected VND->CHF outcome: {:?}", other),
        }
        assert!(tmp.exists(), "expected exchange-rates cache file to be created");

        let _ = fs::remove_file(&tmp);
    }
}
