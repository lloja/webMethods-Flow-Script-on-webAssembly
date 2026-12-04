//! Randomness and clock, the only two things a pure interpreter cannot get on its own.
//!
//! In the WebAssembly build they come from the JavaScript host (`Math.random`, `Date.now`,
//! `performance.now`). Native builds (`cargo test`) use the system clock and a small PRNG.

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
    use std::cell::Cell;
    use std::sync::OnceLock;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    thread_local! {
        static STATE: Cell<u64> = const { Cell::new(0) };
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

pub use imp::{nano_time, now_millis, random_f64};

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
