use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use numbat::module_importer::{BuiltinModuleImporter, ModuleImporter};
use numbat::resolver::{CodeSource, ModulePath};
use numbat::value::Value;
use numbat::{
    Context, FormatOptions, InterpreterResult, InterpreterSettings, NumbatError, TypeCheckError,
};

use crate::core::config::{default_cache_dir, replace_file};

const JSDELIVR_EUR_URL: &str =
    "https://cdn.jsdelivr.net/npm/@fawazahmed0/currency-api@latest/v1/currencies/eur.json";
const OPEN_ER_API_EUR_URL: &str = "https://open.er-api.com/v6/latest/EUR";
const ECB_XML_URL: &str = "https://www.ecb.europa.eu/stats/eurofxref/eurofxref-daily.xml";
const RATES_CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);

const CUSTOM_PRELUDE_NBT: &str = "let k = 1000\n";

const EXTRA_CURRENCIES_NBT: &str = r#"
@name("Vietnamese dong")
@aliases(vietnamese_dongs, dong, VND: short, vnd, ₫)
unit vietnamese_dong: Money = EUR / exchange_rate("VND")
"#;

static CURRENCY_IDENTIFIERS: OnceLock<HashSet<String>> = OnceLock::new();
static EXCHANGE_RATES_LOADED_AT: Mutex<Option<Instant>> = Mutex::new(None);

fn exchange_rates_are_fresh() -> bool {
    let guard = EXCHANGE_RATES_LOADED_AT
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard.is_some_and(|loaded_at| loaded_at.elapsed() < RATES_CACHE_TTL)
}

/// Platform-agnostic callback invoked from the background worker thread when async exchange
/// rates finish loading, waking the platform event loop.
pub type WakeCallback = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvalOutcome {
    Value(String),
    Loading,
    None,
}

enum CurrencyState {
    Idle,
    Loading { rx: Receiver<Option<String>> },
    Ready,
}

type FetchFn = Box<dyn FnOnce(Option<PathBuf>) -> Option<String> + Send>;

pub struct NumbatEvaluator {
    base_ctx: Option<Context>,
    currency_state: CurrencyState,
    rates_cache_path: Option<PathBuf>,
    custom_fetcher: Option<FetchFn>,
    wake_callback: Option<WakeCallback>,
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
            wake_callback: None,
            last_input: None,
            last_outcome: EvalOutcome::None,
        }
    }

    /// Attach a wakeup callback called when background currency fetching completes.
    pub fn set_wake_callback(&mut self, cb: WakeCallback) {
        self.wake_callback = Some(cb);
    }

    #[cfg(test)]
    fn with_custom_fetcher<F>(
        rates_cache_path: Option<PathBuf>,
        wake: Option<WakeCallback>,
        fetcher: F,
    ) -> Self
    where
        F: FnOnce(Option<PathBuf>) -> Option<String> + Send + 'static,
    {
        Self {
            base_ctx: None,
            currency_state: CurrencyState::Idle,
            rates_cache_path,
            custom_fetcher: Some(Box::new(fetcher)),
            wake_callback: wake,
            last_input: None,
            last_outcome: EvalOutcome::None,
        }
    }

    pub fn is_loading(&self) -> bool {
        matches!(self.currency_state, CurrencyState::Loading { .. })
    }

    /// Check if an in-flight background currency fetch has completed, installing rates into the
    /// context without blocking. Returns `true` if state transitioned and the UI should redraw.
    pub fn poll_rates_ready(&mut self) -> bool {
        let fetched = match &self.currency_state {
            CurrencyState::Loading { rx } => match rx.try_recv() {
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
        self.last_input = None;
        self.last_outcome = EvalOutcome::None;
        true
    }

    /// Evaluate `input` as a Numbat expression without blocking on network I/O.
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
            let _ = ctx.interpret_with_settings(
                &mut settings,
                CUSTOM_PRELUDE_NBT,
                CodeSource::Internal,
            );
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
                        if self.custom_fetcher.is_none() {
                            if let Some(xml) = self.read_fresh_cached_xml() {
                                let ok = self.install_rates_xml(&xml);
                                self.currency_state = CurrencyState::Ready;
                                if ok {
                                    return self.eval_after_currencies_loaded(input);
                                }
                                return EvalOutcome::None;
                            }
                            if exchange_rates_are_fresh() {
                                let ok = self.load_currency_modules_into_ctx();
                                self.currency_state = CurrencyState::Ready;
                                if ok {
                                    return self.eval_after_currencies_loaded(input);
                                }
                                return EvalOutcome::None;
                            }
                        }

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
        {
            let mut guard = EXCHANGE_RATES_LOADED_AT
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            // `numbat::Context::set_exchange_rates` backs onto a process-global `OnceLock::set().unwrap()`
            // and panics if called more than once per process. Only call it on the first install;
            // subsequent TTL refreshes still update the on-disk cache and timestamp.
            if guard.is_none() {
                Context::set_exchange_rates(xml);
            }
            *guard = Some(Instant::now());
        }
        self.base_ctx = None;
        self.load_currency_modules_into_ctx()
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
        let _ =
            ctx.interpret_with_settings(&mut settings, EXTRA_CURRENCIES_NBT, CodeSource::Internal);
        true
    }

    fn start_background_rates_fetch(&mut self) {
        let (tx, rx) = mpsc::channel();
        let cache_path = self.rates_cache_path.clone();
        let custom_fetcher = self.custom_fetcher.take();
        let wake = self.wake_callback.clone();

        thread::spawn(move || {
            let xml = match custom_fetcher {
                Some(f) => f(cache_path),
                None => fetch_and_cache_or_stale_xml(cache_path.as_deref()),
            };
            let _ = tx.send(xml);
            if let Some(cb) = wake {
                cb();
            }
        });

        self.currency_state = CurrencyState::Loading { rx };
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
    default_cache_dir().map(|dir| dir.join("exchange-rates.xml"))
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
    if fs::write(&tmp_path, xml.as_bytes()).is_err() || replace_file(&tmp_path, path).is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
}

fn json_rates_to_ecb_xml(json: &str, section_key: &str) -> Option<String> {
    let needle = format!("\"{}\"", section_key);
    let key_pos = json.find(&needle)?;
    let after_key = &json[key_pos + needle.len()..];
    let brace_start = after_key.find('{')?;
    let body = &after_key[brace_start + 1..];
    let brace_end = body.find('}')?;
    let object_body = &body[..brace_end];

    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Cube>\n");
    let mut count = 0usize;
    let bytes = object_body.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] != b'"' {
            i += 1;
            continue;
        }
        let key_start = i + 1;
        if key_start + 4 > bytes.len()
            || !bytes[key_start].is_ascii_alphabetic()
            || !bytes[key_start + 1].is_ascii_alphabetic()
            || !bytes[key_start + 2].is_ascii_alphabetic()
            || bytes[key_start + 3] != b'"'
        {
            i += 1;
            continue;
        }
        let code = object_body[key_start..key_start + 3].to_ascii_uppercase();
        i = key_start + 4;

        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b':' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }

        let num_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == num_start {
            continue;
        }
        if i < bytes.len() && bytes[i] == b'.' {
            let dot = i;
            i += 1;
            let frac_start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == frac_start {
                i = dot;
            }
        }
        if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
            let exp_mark = i;
            i += 1;
            if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
                i += 1;
            }
            let exp_digits_start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == exp_digits_start {
                i = exp_mark;
            }
        }

        let rate_str = &object_body[num_start..i];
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
        Value::FunctionReference(_) => return None,
        Value::FormatSpecifiers(None) => return None,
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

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
        assert_eq!(eval.eval("k"), val("1000"));
        assert_eq!(eval.eval("10k"), val("10000"));
        assert_eq!(eval.eval("1.5k"), val("1500"));
        assert_eq!(eval.eval("10k + 5k"), val("15000"));
        assert_eq!(eval.eval("10k * 2"), val("20000"));
    }

    #[test]
    fn evaluates_units_and_conversions() {
        let mut eval = NumbatEvaluator::new();
        assert_eq!(eval.eval("100 cm to m"), val("1 m"));
        assert_eq!(eval.eval("10 km to m"), val("10000 m"));
        assert_eq!(eval.eval("10km to m"), val("10000 m"));
        assert_eq!(eval.eval("2 kg to g"), val("2000 g"));
        assert_eq!(eval.eval("10 kB to B"), val("10000 B"));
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
        assert_eq!(eval.eval("50k vnd to chf"), val("2 CHF"));
        assert_eq!(eval.eval("50000 VND to CHF"), val("2 CHF"));
        assert_eq!(eval.eval("25000 ₫ to EUR"), val("1 €"));

        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn nonblocking_loading_then_wakes_and_evaluates() {
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (wake_tx, wake_rx) = mpsc::channel::<()>();
        let wake_cb: WakeCallback = Arc::new(move || {
            let _ = wake_tx.send(());
        });

        let mut eval = NumbatEvaluator::with_custom_fetcher(None, Some(wake_cb), move |_| {
            let _ = release_rx.recv();
            Some(SAMPLE_RATES_XML.to_owned())
        });

        assert_eq!(eval.eval("2 CHF to VND"), EvalOutcome::Loading);
        assert!(eval.is_loading());

        assert_eq!(eval.eval("2 + 2"), val("4"));
        assert_eq!(eval.eval("50000 vnd to chf"), EvalOutcome::Loading);

        release_tx.send(()).unwrap();
        wake_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("wake callback should fire when fetch completes");
        assert!(eval.poll_rates_ready());
        assert!(!eval.is_loading());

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

        let (wake_tx, wake_rx) = mpsc::channel::<()>();
        let mut eval = NumbatEvaluator::with_rates_cache(Some(tmp.clone()));
        eval.set_wake_callback(Arc::new(move || {
            let _ = wake_tx.send(());
        }));

        assert_eq!(eval.eval("3 USD to EUR"), EvalOutcome::Loading);
        wake_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("timed out waiting for live rates fetch");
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
        assert!(
            tmp.exists(),
            "expected exchange-rates cache file to be created"
        );

        let _ = fs::remove_file(&tmp);
    }
}
