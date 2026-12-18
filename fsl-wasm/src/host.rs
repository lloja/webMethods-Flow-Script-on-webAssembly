//! Randomness, clock, HTTP, SMTP, FTP, LDAP and files, the things a pure interpreter cannot get on its own.
//!
//! In the WebAssembly build they come from the JavaScript host (`Math.random`, `Date.now`,
//! `performance.now`, `globalThis.__fslHttpRequest` for `pub.client:http` and
//! `globalThis.__fslSmtpRequest` for `pub.client:smtp`). Native builds (`cargo test`) use the
//! system clock and a small PRNG; they have no HTTP or SMTP client, only the hooks that tests
//! install with `set_http_hook` and `set_smtp_hook`.

#[cfg(target_arch = "wasm32")]
mod imp {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = Math, js_name = random)]
        fn js_random() -> f64;
        #[wasm_bindgen(js_namespace = Date, js_name = now)]
        fn js_now() -> f64;
        #[wasm_bindgen(js_namespace = performance, js_name = now)]
        fn js_perf_now() -> f64;
    }

    #[wasm_bindgen]
    extern "C" {
        /// Set by the host that allows `pub.client:http`; it must catch its own failures and
        /// answer with a JSON error. Calling it when it is not defined throws a `TypeError`.
        #[wasm_bindgen(js_namespace = globalThis, js_name = __fslHttpRequest, catch)]
        fn js_http(request: &str) -> Result<String, JsValue>;
    }

    /// Sends one HTTP request through the host (see `http.rs` for the JSON formats).
    pub fn http_request(request: &str) -> Result<String, String> {
        js_http(request).map_err(|e| {
            e.as_string()
                .unwrap_or_else(|| "this host has no HTTP client".to_string())
        })
    }

    #[wasm_bindgen]
    extern "C" {
        /// Set by the host that allows `pub.client:smtp`; it must catch its own failures and
        /// answer with a JSON error. Calling it when it is not defined throws a `TypeError`.
        #[wasm_bindgen(js_namespace = globalThis, js_name = __fslSmtpRequest, catch)]
        fn js_smtp(request: &str) -> Result<String, JsValue>;
    }

    /// Asks the host for something SMTP needs (see `smtp.rs` for the JSON formats).
    pub fn smtp_request(request: &str) -> Result<String, String> {
        js_smtp(request).map_err(|e| {
            e.as_string()
                .unwrap_or_else(|| "this host has no SMTP client".to_string())
        })
    }

    #[wasm_bindgen]
    extern "C" {
        /// Set by the host that allows `pub.client:ftp` and `pub.client.ftp:*`; it must catch its
        /// own failures and answer with a JSON error. Calling it when not defined throws `TypeError`.
        #[wasm_bindgen(js_namespace = globalThis, js_name = __fslFtpRequest, catch)]
        fn js_ftp(request: &str) -> Result<String, JsValue>;
    }

    /// Asks the host for something FTP needs (see `ftp.rs` for the JSON formats).
    pub fn ftp_request(request: &str) -> Result<String, String> {
        js_ftp(request).map_err(|e| {
            e.as_string()
                .unwrap_or_else(|| "this host has no FTP client".to_string())
        })
    }

    #[wasm_bindgen]
    extern "C" {
        /// Set by the host that allows `pub.client.ldap:*`; it must catch its own failures and
        /// answer with a JSON error. Calling it when not defined throws a `TypeError`.
        #[wasm_bindgen(js_namespace = globalThis, js_name = __fslLdapRequest, catch)]
        fn js_ldap(request: &str) -> Result<String, JsValue>;
    }

    /// Asks the host for something LDAP needs (see `ldap.rs` for the JSON formats).
    pub fn ldap_request(request: &str) -> Result<String, String> {
        js_ldap(request).map_err(|e| {
            e.as_string()
                .unwrap_or_else(|| "this host has no LDAP client".to_string())
        })
    }

    #[wasm_bindgen]
    extern "C" {
        /// Set by the host that allows `pub.file:*`; it must catch its own failures and answer
        /// with a JSON error. Calling it when not defined throws a `TypeError`.
        #[wasm_bindgen(js_namespace = globalThis, js_name = __fslFileRequest, catch)]
        fn js_file(request: &str) -> Result<String, JsValue>;
    }

    /// Asks the host for something `pub.file` needs (see `file.rs` for the JSON formats).
    pub fn file_request(request: &str) -> Result<String, String> {
        js_file(request).map_err(|e| {
            e.as_string()
                .unwrap_or_else(|| "this host has no file access".to_string())
        })
    }

    /// A number in `[0, 1)`.
    pub fn random_f64() -> f64 {
        js_random()
    }

    /// Milliseconds since the Unix epoch.
    pub fn now_millis() -> i64 {
        js_now() as i64
    }

    /// A monotonic clock in nanoseconds with an arbitrary origin, like `System.nanoTime()`.
    pub fn nano_time() -> i64 {
        (js_perf_now() * 1_000_000.0) as i64
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use std::cell::{Cell, RefCell};
    use std::sync::OnceLock;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    /// What a test installs to answer `pub.client:http` requests.
    pub type HttpHook = Box<dyn Fn(&str) -> Result<String, String>>;

    /// What a test installs to answer `pub.client:smtp` requests.
    pub type SmtpHook = Box<dyn Fn(&str) -> Result<String, String>>;

    /// What a test installs to answer `pub.client:ftp` and `pub.client.ftp:*` requests.
    pub type FtpHook = Box<dyn Fn(&str) -> Result<String, String>>;

    /// What a test installs to answer `pub.client.ldap:*` requests.
    pub type LdapHook = Box<dyn Fn(&str) -> Result<String, String>>;

    /// What a test installs to answer `pub.file:*` requests.
    pub type FileHook = Box<dyn Fn(&str) -> Result<String, String>>;

    thread_local! {
        static STATE: Cell<u64> = const { Cell::new(0) };
        static HTTP_HOOK: RefCell<Option<HttpHook>> = const { RefCell::new(None) };
        static SMTP_HOOK: RefCell<Option<SmtpHook>> = const { RefCell::new(None) };
        static FTP_HOOK: RefCell<Option<FtpHook>> = const { RefCell::new(None) };
        static LDAP_HOOK: RefCell<Option<LdapHook>> = const { RefCell::new(None) };
        static FILE_HOOK: RefCell<Option<FileHook>> = const { RefCell::new(None) };
    }

    /// Installs (or removes) the function that answers file requests on this thread.
    pub fn set_file_hook(hook: Option<FileHook>) {
        FILE_HOOK.with(|h| *h.borrow_mut() = hook);
    }

    /// Sends one file request through the test hook.
    pub fn file_request(request: &str) -> Result<String, String> {
        FILE_HOOK.with(|h| match h.borrow().as_ref() {
            Some(hook) => hook(request),
            None => Err("this host has no file access".to_string()),
        })
    }

    /// Installs (or removes) the function that answers LDAP requests on this thread.
    pub fn set_ldap_hook(hook: Option<LdapHook>) {
        LDAP_HOOK.with(|h| *h.borrow_mut() = hook);
    }

    /// Sends one LDAP request through the test hook.
    pub fn ldap_request(request: &str) -> Result<String, String> {
        LDAP_HOOK.with(|h| match h.borrow().as_ref() {
            Some(hook) => hook(request),
            None => Err("this host has no LDAP client".to_string()),
        })
    }

    /// Installs (or removes) the function that answers FTP requests on this thread.
    pub fn set_ftp_hook(hook: Option<FtpHook>) {
        FTP_HOOK.with(|h| *h.borrow_mut() = hook);
    }

    /// Sends one FTP request through the test hook.
    pub fn ftp_request(request: &str) -> Result<String, String> {
        FTP_HOOK.with(|h| match h.borrow().as_ref() {
            Some(hook) => hook(request),
            None => Err("this host has no FTP client".to_string()),
        })
    }

    /// Installs (or removes) the function that answers SMTP requests on this thread.
    pub fn set_smtp_hook(hook: Option<SmtpHook>) {
        SMTP_HOOK.with(|h| *h.borrow_mut() = hook);
    }

    /// Sends one SMTP request through the test hook.
    pub fn smtp_request(request: &str) -> Result<String, String> {
        SMTP_HOOK.with(|h| match h.borrow().as_ref() {
            Some(hook) => hook(request),
            None => Err("this host has no SMTP client".to_string()),
        })
    }

    /// Installs (or removes) the function that answers HTTP requests on this thread.
    pub fn set_http_hook(hook: Option<HttpHook>) {
        HTTP_HOOK.with(|h| *h.borrow_mut() = hook);
    }

    /// Sends one HTTP request through the test hook.
    pub fn http_request(request: &str) -> Result<String, String> {
        HTTP_HOOK.with(|h| match h.borrow().as_ref() {
            Some(hook) => hook(request),
            None => Err("this host has no HTTP client".to_string()),
        })
    }

    /// A number in `[0, 1)` from a splitmix64 generator seeded with the clock.
    pub fn random_f64() -> f64 {
        STATE.with(|st| {
            if st.get() == 0 {
                let nanos = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(0x9E37_79B9_7F4A_7C15);
                st.set(nanos | 1);
            }
            let mut z = st.get().wrapping_add(0x9E37_79B9_7F4A_7C15);
            st.set(z);
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            (z >> 11) as f64 / (1u64 << 53) as f64
        })
    }

    pub fn now_millis() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    /// A monotonic clock in nanoseconds, counted from the first call.
    pub fn nano_time() -> i64 {
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_nanos() as i64
    }
}

pub use imp::{
    file_request, ftp_request, http_request, ldap_request, nano_time, now_millis, random_f64,
    smtp_request,
};
#[cfg(not(target_arch = "wasm32"))]
pub use imp::{
    set_file_hook, set_ftp_hook, set_http_hook, set_ldap_hook, set_smtp_hook, FileHook, FtpHook,
    HttpHook, LdapHook, SmtpHook,
};

/// `n` random bytes (32 bits are taken from each draw of the host generator).
pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        let word = (random_f64() * 4_294_967_296.0) as u32;
        out.extend_from_slice(&word.to_le_bytes());
    }
    out.truncate(n);
    out
}
