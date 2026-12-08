//! Robustness tests: `run()` takes untrusted text, so no input may panic, hang or overflow the stack.
//!
//! No external fuzzing crate is used (module size and dependencies are a goal), so these are
//! deterministic pseudo-random tests. Scale them with environment variables:
//!   FSL_FUZZ_SEED   start seed (default 1)
//!   FSL_FUZZ_ITERS  multiplier for the iteration counts (default 1)
//! A failure prints the offending input; paste it into a regression test.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::{Duration, Instant};

use fsl_wasm::services;
use fsl_wasm::{parser, run_flow};
use serde_json::{json, Map, Value};

// ----- helpers ------------------------------------------------------------------------------

/// Small deterministic generator (xorshift64*).
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

fn seed() -> u64 {
    std::env::var("FSL_FUZZ_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1)
}

fn iters(base: usize) -> usize {
    let k: usize = std::env::var("FSL_FUZZ_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    base * k.max(1)
}

thread_local! {
    static LAST_PANIC: RefCell<String> = const { RefCell::new(String::new()) };
    static CATCHING: Cell<bool> = const { Cell::new(false) };
}

/// Replaces the panic hook once so that a panic inside `guarded` records "message @ file:line"
/// and does not print a backtrace for every failing input. Other panics (failed assertions) still
/// go to the original hook.
fn quiet_panics() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if !CATCHING.with(Cell::get) {
                previous(info);
                return;
            }
            let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "panic".to_string()
            };
            let at = info
                .location()
                .map(|l| format!("{}:{}", l.file(), l.line()))
                .unwrap_or_default();
            LAST_PANIC.with(|p| *p.borrow_mut() = format!("{msg} @ {at}"));
        }));
    });
}

/// Collects distinct failures (keyed by panic location or failure kind) with the first input seen.
#[derive(Default)]
struct Findings {
    by_kind: BTreeMap<String, (usize, String)>,
}

impl Findings {
    fn add(&mut self, kind: String, input: &str) {
        let e = self
            .by_kind
            .entry(kind)
            .or_insert_with(|| (0, shorten(input, 600)));
        e.0 += 1;
    }

    fn assert_empty(&self, what: &str) {
        if self.by_kind.is_empty() {
            return;
        }
        let mut msg = format!("{what}: {} distinct failure(s)\n", self.by_kind.len());
        for (kind, (count, input)) in &self.by_kind {
            msg.push_str(&format!("- {kind} (x{count})\n  input: {input:?}\n"));
        }
        panic!("{msg}");
    }
}

fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let head: String = s.chars().take(max).collect();
        format!("{head}...[{} chars]", s.chars().count())
    }
}

/// Runs `f`; a panic or a run longer than `limit` becomes a finding.
fn guarded<T>(
    findings: &mut Findings,
    label: &str,
    input: &str,
    limit: Duration,
    f: impl FnOnce() -> T,
) -> Option<T> {
    quiet_panics();
    let start = Instant::now();
    CATCHING.with(|c| c.set(true));
    let result = panic::catch_unwind(AssertUnwindSafe(f));
    CATCHING.with(|c| c.set(false));
    let elapsed = start.elapsed();
    match result {
        Ok(v) => {
            if elapsed > limit {
                findings.add(
                    format!("{label}: slow ({elapsed:.1?} > {limit:.1?})"),
                    input,
                );
            }
            Some(v)
        }
        Err(_) => {
            let why = LAST_PANIC.with(|p| p.borrow().clone());
            findings.add(format!("{label}: panic: {why}"), input);
            None
        }
    }
}

// ----- corpus -------------------------------------------------------------------------------

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn collect(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, ext, out);
        } else if path.extension().is_some_and(|e| e == ext) {
            out.push(path);
        }
    }
}

/// Example flows, the generated flows in `output/`, and a few inline flows covering each construct.
fn corpus() -> Vec<String> {
    let mut files = Vec::new();
    collect(
        &root().join(".bob/skills/wm-integration-skills/skills/flow/examples"),
        "flow",
        &mut files,
    );
    collect(&root().join("output"), "flow", &mut files);
    let mut flows: Vec<String> = files
        .iter()
        .filter_map(|f| fs::read_to_string(f).ok())
        .collect();
    flows.extend(INLINE_FLOWS.iter().map(|s| s.to_string()));
    assert!(flows.len() >= 15, "corpus too small: {}", flows.len());
    flows
}

const INLINE_FLOWS: &[&str] = &[
    r#"interface Common
service s (input { String a; String b; } output { String r; }) {
    MAP {
        mapSource { String a; String b; }
        mapTarget { String r; }
        r = a + "-" + b;
    }
}"#,
    r#"interface Common
service s (input { String n; } output { String r; }) {
    DO {
        WHILE n < 10 {
            MAP { mapSource { String n; } mapTarget { String n; } n = n + 1; }
            IF n == 5 { CONTINUE; }
            IF n == 8 { BREAK; }
        }
    }
}"#,
    r#"interface Common
service s (input { String[] xs; } output { String r; }) {
    LOOP xs { MAP { mapSource { String x; } mapTarget { String r; } copy x -> r; } }
    TRY { INVOKE pub.math:addInts { input { mapSource { String a; } mapTarget { String num1; } copy a -> num1; } output { } } }
    CATCH { EXIT { exitFrom: "$parent"; signal: FAILURE; } }
    FINALLY { }
}"#,
];

// ----- parser -------------------------------------------------------------------------------

const TOKENS: &[&str] = &[
    "interface",
    "service",
    "input",
    "output",
    "MAP",
    "mapSource",
    "mapTarget",
    "copy",
    "->",
    "drop",
    "INVOKE",
    "BRANCH",
    "SWITCH",
    "LOOP",
    "REPEAT",
    "WHILE",
    "DO",
    "UNTIL",
    "TRY",
    "CATCH",
    "FINALLY",
    "EXIT",
    "BREAK",
    "CONTINUE",
    "MAPFOREACH",
    "IF",
    "ELSE",
    "SEQUENCE",
    "TRANSFORM",
    "String",
    "Document",
    "Object",
    "{",
    "}",
    "(",
    ")",
    "[",
    "]",
    ";",
    ",",
    "=",
    "==",
    "!=",
    "<>",
    "<",
    ">",
    "<=",
    ">=",
    "&&",
    "||",
    "!",
    "+",
    "-",
    "*",
    "/",
    "%",
    ".",
    ":",
    "::",
    "`",
    "\"",
    "'",
    "$iterationCount",
    "$retries",
    "pub.string:concat",
    "0",
    "1",
    "3.14",
    "99999999999999999999",
    "true",
    "false",
    "null",
    "\n",
    "\t",
    " ",
    "// c\n",
    "/* c */",
    "\\",
    "é",
    "\u{1F600}",
    "\0",
    "/*",
    "\"abc",
    "'x",
    "`abc",
];

fn random_source(rng: &mut Rng) -> String {
    let mut s = String::new();
    let n = 1 + rng.below(60);
    for _ in 0..n {
        match rng.below(10) {
            0 => s.push(char::from_u32(rng.below(0x3000) as u32).unwrap_or('?')),
            1 => s.push(*rng.pick(&['{', '}', '"', '\'', '`', '\\', '/', '*', '\n', '\0'])),
            _ => s.push_str(rng.pick(TOKENS)),
        }
        if rng.chance(70) {
            s.push(' ');
        }
    }
    s
}

fn mutate(rng: &mut Rng, src: &str) -> String {
    let mut c: Vec<char> = src.chars().collect();
    for _ in 0..1 + rng.below(4) {
        let len = c.len();
        match rng.below(8) {
            0 if len > 0 => {
                // delete a range
                let a = rng.below(len);
                let b = (a + 1 + rng.below(40)).min(len);
                c.drain(a..b);
            }
            1 if len > 0 => {
                // duplicate a range
                let a = rng.below(len);
                let b = (a + 1 + rng.below(80)).min(len);
                let piece: Vec<char> = c[a..b].to_vec();
                let at = rng.below(len + 1);
                c.splice(at..at, piece);
            }
            2 => {
                // insert a token
                let at = rng.below(len + 1);
                let t: Vec<char> = rng.pick(TOKENS).chars().collect();
                c.splice(at..at, t);
            }
            3 if len > 0 => {
                // replace a character
                let at = rng.below(len);
                c[at] = char::from_u32(rng.below(0x250) as u32).unwrap_or('?');
            }
            4 if len > 0 => {
                // truncate
                c.truncate(rng.below(len));
            }
            5 if len > 1 => {
                // swap two characters
                let (a, b) = (rng.below(len), rng.below(len));
                c.swap(a, b);
            }
            6 if len > 0 => {
                // replace a token-like word with another token
                let at = rng.below(len);
                let mut end = at;
                while end < len && (c[end].is_alphanumeric() || c[end] == '_') {
                    end += 1;
                }
                let t: Vec<char> = rng.pick(TOKENS).chars().collect();
                c.splice(at..end, t);
            }
            _ if len > 0 => {
                // move a range
                let a = rng.below(len);
                let b = (a + 1 + rng.below(60)).min(len);
                let piece: Vec<char> = c.drain(a..b).collect();
                let at = rng.below(c.len() + 1);
                c.splice(at..at, piece);
            }
            _ => {}
        }
    }
    c.into_iter().collect()
}

#[test]
fn parser_survives_random_token_soup() {
    let mut rng = Rng::new(seed());
    let mut findings = Findings::default();
    for _ in 0..iters(20_000) {
        let src = random_source(&mut rng);
        guarded(
            &mut findings,
            "parse(random)",
            &src,
            Duration::from_secs(2),
            || parser::parse(&src),
        );
        guarded(
            &mut findings,
            "parse_expression(random)",
            &src,
            Duration::from_secs(2),
            || parser::parse_expression(&src),
        );
    }
    findings.assert_empty("random token soup");
}

#[test]
fn parser_survives_mutated_flows() {
    let corpus = corpus();
    let mut rng = Rng::new(seed() + 1);
    let mut findings = Findings::default();
    for _ in 0..iters(20_000) {
        let base = rng.pick(&corpus).clone();
        let src = mutate(&mut rng, &base);
        guarded(
            &mut findings,
            "parse(mutant)",
            &src,
            Duration::from_secs(2),
            || parser::parse(&src),
        );
    }
    findings.assert_empty("mutated flows (parse)");
}

#[test]
fn parser_survives_every_prefix_of_every_flow() {
    // Truncation at each character is the cheapest way to hit every "unexpected end" path.
    // Long flows (the cost is quadratic) are cut at about 5,000 points instead of every character.
    let mut findings = Findings::default();
    for flow in corpus() {
        let chars: Vec<char> = flow.chars().collect();
        for end in (0..chars.len()).step_by((chars.len() / 5_000).max(1)) {
            let src: String = chars[..end].iter().collect();
            guarded(
                &mut findings,
                "parse(prefix)",
                &src,
                Duration::from_secs(2),
                || parser::parse(&src),
            );
        }
    }
    findings.assert_empty("prefixes");
}

#[test]
fn mutated_flows_run_without_panic_or_hang() {
    let corpus = corpus();
    let mut rng = Rng::new(seed() + 2);
    let mut findings = Findings::default();
    let inputs = [
        json!({}),
        json!({"a": "1", "b": "x", "n": "0", "xs": ["a", "b"], "xml": "<a><b>1</b></a>"}),
        json!({"a": null, "n": "-5", "xs": [], "items": [{"k": "v"}], "xml": ""}),
    ];
    let mut parsed = 0usize;
    for _ in 0..iters(4_000) {
        let base = rng.pick(&corpus).clone();
        let src = mutate(&mut rng, &base);
        if parser::parse(&src).is_err() {
            continue;
        }
        parsed += 1;
        for input in &inputs {
            let input = input.clone();
            // The step limit (5M) is the designed bound; 60 s catches anything that ignores it.
            guarded(
                &mut findings,
                "run(mutant)",
                &src,
                Duration::from_secs(60),
                || run_flow(&src, input),
            );
        }
    }
    assert!(
        parsed > 50,
        "only {parsed} mutants parsed; mutator too destructive"
    );
    findings.assert_empty("mutated flows (run)");
}

// ----- nesting depth ------------------------------------------------------------------------

/// WebAssembly's default stack is 1 MiB, so deep nesting is checked on a 1 MiB thread. A stack
/// overflow aborts the process instead of failing a test, so a regression shows up as a crash.
fn on_small_stack<F: FnOnce() + Send + 'static>(f: F) {
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

fn wrap_service(body: &str) -> String {
    format!(
        "interface Common\nservice s (input {{ String a; }} output {{ String r; }}) {{\n{body}\n}}"
    )
}

#[test]
fn deeply_nested_blocks_do_not_overflow_the_stack() {
    on_small_stack(|| {
        // Ten levels is a deep real flow; the limit is MAX_STEP_DEPTH. Deeper input must be a
        // parse error, not a crash.
        for depth in [10usize, 30, 100, 1_000, 10_000, 50_000] {
            let cases = [
                (
                    "SEQUENCE",
                    format!("{}{}", "SEQUENCE { ".repeat(depth), "} ".repeat(depth)),
                ),
                (
                    "IF",
                    format!("{}{}", "IF (a == 1) { ".repeat(depth), "} ".repeat(depth)),
                ),
                (
                    "TRY",
                    format!("{}{}", "TRY { ".repeat(depth), "} CATCH { } ".repeat(depth)),
                ),
                (
                    "WHILE",
                    format!(
                        "{}{}",
                        "WHILE (a == 2) { ".repeat(depth),
                        "} ".repeat(depth)
                    ),
                ),
                (
                    "DO",
                    format!(
                        "{}{}",
                        "DO { ".repeat(depth),
                        "} UNTIL (a == 1) ".repeat(depth)
                    ),
                ),
                (
                    "LOOP",
                    format!("{}{}", "LOOP { ".repeat(depth), "} ".repeat(depth)),
                ),
                ("unclosed", "SEQUENCE { ".repeat(depth)),
                ("{", "{".repeat(depth)),
            ];
            for (name, body) in cases {
                let src = wrap_service(&body);
                let parsed = parser::parse(&src);
                match parsed {
                    Ok(svc) => {
                        assert!(
                            depth <= parser::MAX_STEP_DEPTH,
                            "{name} x{depth} parsed beyond the limit"
                        );
                        let _ = fsl_wasm::interp::run(&svc, json!({"a": "1"}));
                    }
                    Err(e) => {
                        assert!(
                            name == "unclosed" || name == "{" || depth > parser::MAX_STEP_DEPTH,
                            "{name} x{depth} should parse: {e}"
                        );
                    }
                }
            }
        }
    });
}

#[test]
fn deeply_nested_expressions_do_not_overflow_the_stack() {
    on_small_stack(|| {
        for depth in [100usize, 1_000, 10_000, 100_000] {
            let cases = [
                format!("{}1{}", "(".repeat(depth), ")".repeat(depth)),
                format!("{}a", "!".repeat(depth)),
                format!("{}a", "-".repeat(depth)),
                format!("a{}", " + 1".repeat(depth)),
                format!("a{}", " && a".repeat(depth)),
                "(".repeat(depth),
            ];
            for expr in cases {
                let _ = parser::parse_expression(&expr);
                let body = format!(
                    "MAP {{ mapSource {{ String a; }} mapTarget {{ String r; }} r = {expr}; }}"
                );
                let _ = parser::parse(&wrap_service(&body));
            }
        }
    });
}
#[test]
fn expressions_at_the_depth_limit_run_on_a_small_stack() {
    on_small_stack(|| {
        // A long chain (`a == 1 && a == 1 && ...`) is a left-deep tree: parse, evaluate and drop
        // it on a 1 MiB stack at the largest size the parser accepts.
        let n = parser::MAX_EXPR_DEPTH - 3;
        let chain = format!("a == 1{}", " && a == 1".repeat(n));
        let src = wrap_service(&format!("IF ({chain}) {{ }}"));
        let svc = parser::parse(&src).expect("a chain at the limit should parse");
        fsl_wasm::interp::run(&svc, json!({"a": "1"})).expect("and run");
        let depth = parser::MAX_EXPR_DEPTH - 3;
        let parens = format!("{}a == 1{}", "(".repeat(depth), ")".repeat(depth));
        let svc = parser::parse(&wrap_service(&format!("IF ({parens}) {{ }}")))
            .expect("parentheses at the limit should parse");
        fsl_wasm::interp::run(&svc, json!({"a": "1"})).expect("and run");
        // One past the limit is an error, not a crash.
        let too_long = format!("a == 1{}", " && a == 1".repeat(parser::MAX_EXPR_DEPTH + 1));
        assert!(parser::parse(&wrap_service(&format!("IF ({too_long}) {{ }}"))).is_err());
    });
}

#[test]
fn deeply_nested_input_json_does_not_overflow_the_stack() {
    on_small_stack(|| {
        // The same building blocks `run()` uses: serde_json (recursion limit) then the pipeline.
        for depth in [100usize, 10_000, 1_000_000] {
            let text = format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
            let parsed = serde_json::from_str::<Value>(&text);
            if let Ok(v) = parsed {
                let _ = run_flow(&wrap_service(""), json!({ "a": v }));
            }
        }
    });
}

#[test]
fn xml_at_the_depth_limit_converts_on_a_small_stack() {
    on_small_stack(|| {
        let flow = fs::read_to_string(root().join("output/convertXML/flow.flow")).unwrap();
        let nested = |depth: usize| format!("{}x{}", "<a>".repeat(depth), "</a>".repeat(depth));
        // XML to document to JSON: the deepest accepted input must not overflow the stack.
        let ok = run_flow(
            &flow,
            json!({ "xml": nested(fsl_wasm::xml::MAX_XML_DEPTH) }),
        );
        assert!(ok.is_ok(), "{:?}", ok.err());
        let too_deep = run_flow(
            &flow,
            json!({ "xml": nested(fsl_wasm::xml::MAX_XML_DEPTH + 1) }),
        );
        assert!(too_deep.is_err(), "XML beyond the limit was accepted");
    });
}

// ----- services -----------------------------------------------------------------------------

/// Per-service input parameter names, read from the YAML service catalog.
fn catalog_params() -> BTreeMap<String, Vec<String>> {
    let dir = root().join(
        ".bob/skills/wm-integration-skills/skills/common/service-catalogs/wm-service-catalog",
    );
    let mut files = Vec::new();
    collect(&dir, "yaml", &mut files);
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for f in files {
        let Ok(text) = fs::read_to_string(&f) else {
            continue;
        };
        let mut service: Option<String> = None;
        let mut in_inputs = false;
        for line in text.lines() {
            let indent = line.len() - line.trim_start().len();
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            if indent == 2 && t.starts_with("pub.") && t.ends_with(':') {
                service = Some(t.trim_end_matches(':').to_string());
                in_inputs = false;
            } else if indent == 4 {
                in_inputs = t == "in:";
            } else if indent == 6 && in_inputs {
                if let (Some(svc), Some((name, _))) = (&service, t.split_once(':')) {
                    out.entry(svc.clone()).or_default().push(name.to_string());
                }
            }
        }
    }
    out
}

const NASTY_STRINGS: &[&str] = &[
    "",
    " ",
    "0",
    "1",
    "-1",
    "3.14",
    "-0",
    "1e400",
    "NaN",
    "Infinity",
    "9223372036854775807",
    "9223372036854775808",
    "-9223372036854775808",
    "99999999999",
    "4294967296",
    "2147483647",
    "abc",
    "é😀ü",
    "日本語テキスト",
    "\0",
    "\u{FFFD}",
    "%",
    "%%",
    "{0}",
    "{",
    "{99999999}",
    "{-1}",
    "$",
    "\\",
    "\\u12",
    "(",
    "[",
    "a|b|c",
    ",",
    "yyyy-MM-dd",
    "yyyy-MM-dd'T'HH:mm:ss.SSSZ",
    "'",
    "'abc",
    "#,##0.00",
    "#.#",
    "0.0000000000000000000000000000000001",
    "2024-02-30",
    "2024-13-45",
    "0000-00-00",
    "9999-12-31",
    "-0001-01-01",
    "12:61:61",
    "<a/>",
    "<a><b></a>",
    "<!DOCTYPE a [<!ENTITY x \"y\">]><a>&x;</a>",
    "<![CDATA[",
    "<a b='1' b='2'/>",
    "&#xFFFFFFFF;",
    "&#0;",
    "&;",
    "{\"a\":",
    "{\"a\":[1,2,{\"b\":null}]}",
    "[[[[",
    "\"\\ud800\"",
    "=?UTF-8?B?",
    "%zz",
    "%E3%81",
    "&amp",
    "&#",
    "&#99999999999;",
    "====",
    "AA==",
    "!!!",
];

fn nasty_value(rng: &mut Rng, depth: usize) -> Value {
    match rng.below(if depth > 2 { 7 } else { 10 }) {
        0..=3 => json!(*rng.pick(NASTY_STRINGS)),
        4 => json!(rng.next() as i64),
        5 => json!(((rng.next() as f64) / 1e7) - 1e12),
        6 => rng.pick(&[Value::Null, json!(true), json!(false)]).clone(),
        7 => Value::Array(
            (0..rng.below(4))
                .map(|_| nasty_value(rng, depth + 1))
                .collect(),
        ),
        8 => {
            let mut m = Map::new();
            for _ in 0..rng.below(4) {
                m.insert(
                    rng.pick(&["a", "b", "key", "k", "@id", "*body", ""])
                        .to_string(),
                    nasty_value(rng, depth + 1),
                );
            }
            Value::Object(m)
        }
        _ => Value::Array(
            (0..1 + rng.below(3))
                .map(|_| {
                    json!({
                        "k": *rng.pick(NASTY_STRINGS),
                        "v": nasty_value(rng, depth + 2)
                    })
                })
                .collect(),
        ),
    }
}

#[test]
fn services_survive_hostile_parameters() {
    let params = catalog_params();
    assert!(
        params.len() > 50,
        "catalog not found or empty: {}",
        params.len()
    );
    let common: Vec<&str> = vec![
        "inString",
        "inString1",
        "inString2",
        "value",
        "num1",
        "num2",
        "list",
        "document",
        "documents",
        "key",
        "fromList",
        "toList",
        "item",
        "index",
        "length",
        "pattern",
        "format",
        "xmldata",
        "jsonString",
        "node",
        "object",
        "string",
        "separator",
        "padString",
    ];
    let mut rng = Rng::new(seed() + 3);
    let mut findings = Findings::default();
    let rounds = iters(400);
    for name in services::SUPPORTED {
        // An allocation failure aborts the process, so the last name printed is the culprit.
        eprintln!("fuzzing {name}");
        let own: Vec<String> = params.get(*name).cloned().unwrap_or_default();
        for _ in 0..rounds {
            let mut pipe = Map::new();
            for p in &own {
                if rng.chance(85) {
                    pipe.insert(p.clone(), nasty_value(&mut rng, 0));
                }
            }
            for _ in 0..rng.below(4) {
                pipe.insert(rng.pick(&common).to_string(), nasty_value(&mut rng, 0));
            }
            let pipe = Value::Object(pipe);
            let shown = format!("{name} with {pipe}");
            let mut work = pipe;
            let mut logs = Vec::new();
            guarded(&mut findings, name, &shown, Duration::from_secs(5), || {
                services::call(name, &mut work, None, &mut logs)
            });
        }
    }
    findings.assert_empty("services with hostile parameters");
}

#[test]
fn services_survive_huge_sizes_and_long_input() {
    // Memory and time bombs: huge lengths, counts and repeated patterns must fail cleanly.
    let long_a = "a".repeat(200_000);
    let long_xml = format!("{}{}", "<a>".repeat(20_000), "</a>".repeat(20_000));
    let long_json = format!("{}{}", "[".repeat(20_000), "]".repeat(20_000));
    let cases = [
        (
            "pub.string:padLeft",
            json!({"inString": "x", "padString": "ab", "length": "2147483647"}),
        ),
        (
            "pub.string:padRight",
            json!({"inString": "x", "padString": "ab", "length": "99999999999"}),
        ),
        (
            "pub.string:padLeft",
            json!({"inString": "x", "padString": "", "length": "100"}),
        ),
        (
            "pub.string:padRight",
            json!({"inString": "x", "padString": "", "length": "100"}),
        ),
        (
            "pub.string:padLeft",
            json!({"inString": "x", "padString": "é", "length": "-5"}),
        ),
        (
            "pub.string:substring",
            json!({"inString": "é😀", "beginIndex": "1", "endIndex": "2"}),
        ),
        (
            "pub.string:substring",
            json!({"inString": "abc", "beginIndex": "-1", "endIndex": "99999999999"}),
        ),
        (
            "pub.string:substring",
            json!({"inString": "abc", "beginIndex": "3", "endIndex": "1"}),
        ),
        (
            "pub.string:indexOf",
            json!({"inString": "abc", "value": "", "fromIndex": "-1"}),
        ),
        (
            "pub.string:indexOf",
            json!({"inString": "abc", "value": "c", "fromIndex": "99999999999"}),
        ),
        (
            "pub.string:replace",
            json!({"inString": long_a.clone(), "searchString": "", "replaceString": "bb"}),
        ),
        (
            "pub.string:replace",
            json!({"inString": long_a.clone(), "searchString": "a", "replaceString": long_a.clone()}),
        ),
        (
            "pub.string:tokenize",
            json!({"inString": long_a.clone(), "delim": ""}),
        ),
        (
            "pub.string:tokenize",
            json!({"inString": long_a.clone(), "delim": "a"}),
        ),
        (
            "pub.string:makeString",
            json!({"elementList": [long_a.clone(), long_a.clone()], "separator": long_a.clone()}),
        ),
        (
            "pub.string:messageFormat",
            json!({"pattern": "{99999999}", "argumentList": ["x"]}),
        ),
        (
            "pub.string:numericFormat",
            json!({"num": "1e400", "pattern": "#,##0.00"}),
        ),
        (
            "pub.string:numericFormat",
            json!({"num": "1", "pattern": "0".repeat(100_000)}),
        ),
        ("pub.string:base64Decode", json!({"string": "====="})),
        (
            "pub.string:URLDecode",
            json!({"urlString": "%".repeat(100_001)}),
        ),
        (
            "pub.string:HTMLDecode",
            json!({"inString": "&#99999999999;&#xFFFFFFFFFFFF;"}),
        ),
        (
            "pub.math:roundNumber",
            json!({"num": "1", "numDecimalPlaces": "99999999999", "roundingMode": "ROUND_HALF_UP"}),
        ),
        (
            "pub.math:roundNumber",
            json!({"num": "1e400", "numDecimalPlaces": "2147483647"}),
        ),
        (
            "pub.math:roundNumber",
            json!({"num": "1", "numDecimalPlaces": "-99999999999"}),
        ),
        (
            "pub.math:divideInts",
            json!({"num1": "-9223372036854775808", "num2": "-1"}),
        ),
        (
            "pub.math:absoluteValue",
            json!({"num": "-9223372036854775808"}),
        ),
        (
            "pub.math:addInts",
            json!({"num1": "9223372036854775807", "num2": "1"}),
        ),
        (
            "pub.math:multiplyInts",
            json!({"num1": "9223372036854775807", "num2": "9223372036854775807"}),
        ),
        ("pub.math:divideFloats", json!({"num1": "1", "num2": "0"})),
        (
            "pub.date:incrementDate",
            json!({"startDate": "2024-01-01", "inFormat": "yyyy-MM-dd", "years": "99999999999", "months": "0", "days": "0"}),
        ),
        (
            "pub.date:incrementDate",
            json!({"startDate": "2024-01-01", "inFormat": "yyyy-MM-dd", "days": "-9223372036854775808"}),
        ),
        (
            "pub.date:getWorkingDays",
            json!({"startDate": "0001-01-01", "endDate": "9999-12-31", "inFormat": "yyyy-MM-dd"}),
        ),
        (
            "pub.date:calculateDateDifference",
            json!({"startDate": "0001-01-01", "endDate": "9999-12-31", "inFormat": "yyyy-MM-dd"}),
        ),
        (
            "pub.date:formatDate",
            json!({"date": "2024-01-01", "inPattern": "yyyy-MM-dd", "outPattern": "y".repeat(100_000)}),
        ),
        (
            "pub.xml:xmlStringToXMLNode",
            json!({"xmldata": long_xml.clone()}),
        ),
        (
            "pub.xml:xmlStringToEnhancedXMLNode",
            json!({"xmldata": long_xml}),
        ),
        (
            "pub.json:jsonStringToDocument",
            json!({"jsonString": long_json}),
        ),
        (
            "pub.list:addToList",
            json!({"list": [], "item": "x", "index": "99999999999"}),
        ),
        ("pub.list:sizeOfList", json!({"fromList": "not a list"})),
        (
            "pub.document:sortDocuments",
            json!({"documents": [{"a": "1"}, {"a": null}, "x", 3], "key": "a"}),
        ),
        (
            "pub.hashtable:put",
            json!({"hashtable": "x", "key": "k", "value": "v"}),
        ),
        ("pub.utils:generateUUID", json!({})),
    ];
    let mut findings = Findings::default();
    for (name, pipe) in cases {
        let shown = shorten(&format!("{name} with {pipe}"), 300);
        // A stack overflow or allocation failure aborts the process; the last line names the case.
        eprintln!("case {shown}");
        let mut work = pipe;
        let mut logs = Vec::new();
        guarded(&mut findings, name, &shown, Duration::from_secs(5), || {
            services::call(name, &mut work, None, &mut logs)
        });
    }
    findings.assert_empty("huge sizes and long input");
}
