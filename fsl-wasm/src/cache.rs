//! `pub.cache:*`, `pub.cache.admin:*`, `pub.cache.atomic:*`, `pub.cache.bulk:*` and
//! `pub.cache.lock:*`: named in-memory caches.
//!
//! Source: the "Cache Folder" page of the IBM webMethods Integration Server 10.5.0 Built-In
//! Services Reference (the 12.1.0 page needs an IBM entitlement and was not read). Nothing here
//! has been compared with a running server yet; the texts of the messages are guesses and are
//! marked as such in `docs/supported-subset.md`.
//!
//! Differences from Integration Server that follow from running inside a flow runtime:
//!
//! * A cache manager and its caches are created in Integration Server Administrator. Here the
//!   host declares them with [`configure`] (`configureCaches` in JavaScript). A service that names
//!   a cache manager or cache that was not declared fails with a ServiceException, as on the server.
//! * The contents live as long as the WebAssembly instance, not just one `run`, so a later run (or
//!   HTTP request) sees what an earlier one stored. [`reset`] empties every cache and keeps the
//!   declarations; [`configure`] replaces the declarations and empties everything.
//! * Locks belong to one run: they are dropped when the next run starts (on the server they belong
//!   to a thread).
//! * No expiry, eviction, loaders, writers, distribution or search: those are cache settings or Java
//!   objects. `useLoader` or `useWriter` set to `true` is therefore always an error (no loader or
//!   writer is configured), `evictExpiredElements` removes nothing, and a cache is always local.
//! * Keys are compared by JSON value: the String `"1"` and the number `1` are different keys. A
//!   document or a list cannot be a key (it does not override `equals()` in Java).

use std::cell::RefCell;
use std::collections::HashMap;

use serde_json::{json, Value};

use crate::error::FlowError;
use crate::services::{out, s, set, Res};

/// Cache managers that can be declared.
const MAX_MANAGERS: usize = 64;
/// Caches per cache manager.
const MAX_CACHES_PER_MANAGER: usize = 64;
/// Elements in one cache.
const MAX_ENTRIES_PER_CACHE: usize = 10_000;
/// Keys and values of all caches together, measured as JSON text.
const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;

struct Entry {
    key: Value,
    value: Value,
    size: usize,
}

#[derive(Default)]
struct Cache {
    /// By the JSON text of the key; `getKeys` sorts them so its order is fixed.
    entries: HashMap<String, Entry>,
    disabled: bool,
    /// JSON text of the key to (read locks, write locks) held by the current run.
    locks: HashMap<String, (u32, u32)>,
}

#[derive(Default)]
struct State {
    managers: HashMap<String, HashMap<String, Cache>>,
    bytes: usize,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

// ----- host API ---------------------------------------------------------------------------------

/// Declares the cache managers and caches: `{"<cacheManagerName>": ["<cacheName>", ...], ...}`.
/// Replaces every earlier declaration and empties all caches.
pub fn configure(config: &Value) -> Result<(), FlowError> {
    let Some(map) = config.as_object() else {
        return Err(bad_config(
            "must be an object that maps each cache manager name to a list of cache names",
        ));
    };
    if map.len() > MAX_MANAGERS {
        return Err(bad_config(&format!(
            "declares more than {MAX_MANAGERS} cache managers"
        )));
    }
    let mut managers = HashMap::new();
    for (manager, names) in map {
        if manager.trim().is_empty() {
            return Err(bad_config("has an empty cache manager name"));
        }
        let Some(names) = names.as_array() else {
            return Err(bad_config(&format!(
                "cache manager '{manager}' must map to a list of cache names"
            )));
        };
        if names.len() > MAX_CACHES_PER_MANAGER {
            return Err(bad_config(&format!(
                "cache manager '{manager}' declares more than {MAX_CACHES_PER_MANAGER} caches"
            )));
        }
        let mut caches = HashMap::new();
        for name in names {
            match name.as_str() {
                Some(n) if !n.trim().is_empty() => {
                    caches.insert(n.to_string(), Cache::default());
                }
                _ => {
                    return Err(bad_config(&format!(
                        "cache manager '{manager}' has a cache name that is not a non-empty String"
                    )))
                }
            }
        }
        managers.insert(manager.clone(), caches);
    }
    STATE.with(|cell| *cell.borrow_mut() = State { managers, bytes: 0 });
    Ok(())
}

fn bad_config(why: &str) -> FlowError {
    FlowError::flow(format!("the cache configuration {why}"))
}

/// Empties every cache, enables it again and drops its locks. The declarations stay.
pub fn reset() {
    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        st.bytes = 0;
        for cache in st.managers.values_mut().flat_map(HashMap::values_mut) {
            *cache = Cache::default();
        }
    });
}

/// Called when a run starts: locks belong to the run that took them.
pub(crate) fn start_run() {
    STATE.with(|cell| {
        for cache in cell
            .borrow_mut()
            .managers
            .values_mut()
            .flat_map(HashMap::values_mut)
        {
            cache.locks.clear();
        }
    });
}

// ----- dispatch ---------------------------------------------------------------------------------

/// Dispatches a `pub.cache*` service call.
pub fn call(name: &str, p: &mut Value) -> Res {
    match name {
        "pub.cache:containsKey" => {
            let (ks, _) = key_in(p, "key")?;
            let found = with_cache(p, |c, _| Ok(!c.disabled && c.entries.contains_key(&ks)))?;
            out(p, "found", truth(found))
        }
        "pub.cache:get" => {
            let (ks, _) = key_in(p, "key")?;
            let value = with_cache(p, |c, _| {
                if is_true(p, "useLoader") {
                    return Err(no_loader());
                }
                Ok(lookup(c, &ks).map_or(Value::Null, |e| e.value.clone()))
            })?;
            set(p, "value", value)
        }
        "pub.cache:getAll" => {
            let keys = keys_in(p, "keys")?.ok_or_else(|| missing("keys"))?;
            let elements = with_cache(p, |c, _| {
                if is_true(p, "useLoader") {
                    return Err(no_loader());
                }
                Ok(keys
                    .iter()
                    .map(|(ks, k)| {
                        let value = lookup(c, ks).map_or(Value::Null, |e| e.value.clone());
                        json!({ "key": k, "value": value })
                    })
                    .collect::<Vec<_>>())
            })?;
            set(p, "elements", Value::Array(elements))
        }
        "pub.cache:getKeys" => {
            let keys = with_cache(p, |c, _| {
                let mut found: Vec<(&String, &Entry)> = if c.disabled {
                    Vec::new()
                } else {
                    c.entries.iter().collect()
                };
                found.sort_unstable_by(|a, b| a.0.cmp(b.0));
                Ok(found.into_iter().map(|(_, e)| e.key.clone()).collect())
            })?;
            set(p, "keys", Value::Array(keys))
        }
        "pub.cache:put" => {
            let (ks, k) = key_in(p, "key")?;
            let v = value_in(p, "value")?;
            with_cache(p, |c, bytes| {
                if is_true(p, "useWriter") {
                    return Err(no_writer());
                }
                if c.disabled {
                    return Ok(());
                }
                insert(c, bytes, ks, k, v)
            })
        }
        "pub.cache:putAll" => {
            let Some(Value::Array(elements)) = p.get("elements") else {
                return Err(missing("elements"));
            };
            let mut parsed = Vec::with_capacity(elements.len());
            for e in elements {
                let (k, v) = (e.get("key"), e.get("value"));
                if k.is_none_or(Value::is_null) || v.is_none_or(Value::is_null) {
                    return Err(FlowError::service(
                        "java.lang.NullPointerException: every element needs a key and a value",
                    ));
                }
                let (ks, k) = key_value(k, "elements/key")?;
                parsed.push((ks, k, v.cloned().unwrap_or(Value::Null)));
            }
            with_cache(p, |c, bytes| {
                if c.disabled {
                    return Ok(());
                }
                for (ks, k, v) in parsed {
                    insert(c, bytes, ks, k, v)?;
                }
                Ok(())
            })
        }
        "pub.cache:remove" => {
            let (ks, _) = key_in(p, "key")?;
            let removed = with_cache(p, |c, bytes| {
                if is_true(p, "useWriter") {
                    return Err(no_writer());
                }
                Ok(!c.disabled && take(c, bytes, &ks).is_some())
            })?;
            out(p, "removed", truth(removed))
        }
        "pub.cache:removeAll" => {
            // A missing or null `keys` means every element; an empty list removes none.
            let keys = keys_in(p, "keys")?;
            with_cache(p, |c, bytes| {
                if c.disabled {
                    return Ok(());
                }
                match keys {
                    None => {
                        clear_entries(c, bytes);
                    }
                    Some(keys) => {
                        for (ks, _) in keys {
                            take(c, bytes, &ks);
                        }
                    }
                }
                Ok(())
            })
        }
        n if n.starts_with("pub.cache.admin:") => admin(n, p),
        "pub.cache.atomic:putIfAbsent" => {
            let (ks, k) = key_in(p, "key")?;
            let v = value_in(p, "value")?;
            let old = with_cache(p, |c, bytes| {
                if c.disabled {
                    return Ok(None);
                }
                if let Some(e) = lookup(c, &ks) {
                    return Ok(Some(e.value.clone()));
                }
                insert(c, bytes, ks, k, v)?;
                Ok(None)
            })?;
            exists_and_old(p, old)
        }
        "pub.cache.atomic:remove" => {
            let (ks, _) = key_in(p, "key")?;
            let v = value_in(p, "value")?;
            let removed = with_cache(p, |c, bytes| {
                let same = !c.disabled && lookup(c, &ks).is_some_and(|e| e.value == v);
                if same {
                    take(c, bytes, &ks);
                }
                Ok(same)
            })?;
            out(p, "removed", truth(removed))
        }
        "pub.cache.atomic:replace" => {
            let (ks, k) = key_in(p, "key")?;
            let old = value_in(p, "oldValue")?;
            let new = value_in(p, "newValue")?;
            let replaced = with_cache(p, |c, bytes| {
                let same = !c.disabled && lookup(c, &ks).is_some_and(|e| e.value == old);
                if same {
                    insert(c, bytes, ks, k, new)?;
                }
                Ok(same)
            })?;
            out(p, "replaced", truth(replaced))
        }
        "pub.cache.atomic:replaceIfKeyExists" => {
            let (ks, k) = key_in(p, "key")?;
            let v = value_in(p, "value")?;
            let old = with_cache(p, |c, bytes| {
                if c.disabled {
                    return Ok(None);
                }
                let Some(old) = lookup(c, &ks).map(|e| e.value.clone()) else {
                    return Ok(None);
                };
                insert(c, bytes, ks, k, v)?;
                Ok(Some(old))
            })?;
            exists_and_old(p, old)
        }
        // Bulk loading exists only for distributed caches; every cache here is local.
        "pub.cache.bulk:isClusterBulkLoadEnabled" | "pub.cache.bulk:isNodeBulkLoadEnabled" => {
            with_cache(p, |_, _| Ok(()))?;
            out(p, "enabled", truth(false))
        }
        "pub.cache.bulk:setNodeBulkLoadEnabled" => {
            let mode = s(p, "bulkMode");
            if !(mode.trim().is_empty()
                || mode.trim().eq_ignore_ascii_case("true")
                || mode.trim().eq_ignore_ascii_case("false"))
            {
                return Err(FlowError::service(format!(
                    "bulkMode must be true or false, got '{mode}'"
                )));
            }
            with_cache(p, |_, _| Ok(()))
        }
        "pub.cache.bulk:waitUntilClusterBulkLoadComplete" => with_cache(p, |_, _| Ok(())),
        "pub.cache.lock:acquireLock" => acquire_lock(p),
        "pub.cache.lock:isLockedByCurrentThread" => {
            let (ks, _) = key_in(p, "key")?;
            let kind = lock_type(p)?;
            // The documentation: on a local cache a read lock is never reported.
            let locked = with_cache(p, |c, _| {
                Ok(kind == LockType::Write && c.locks.get(&ks).is_some_and(|l| l.1 > 0))
            })?;
            out(p, "locked", truth(locked))
        }
        "pub.cache.lock:releaseLock" => release_lock(p),
        other => Err(FlowError::service(format!("{other} has no implementation"))),
    }
}

// ----- admin ------------------------------------------------------------------------------------

/// The admin services report a failure as `status` `Error` plus a `message`, not as an exception.
fn admin(name: &str, p: &mut Value) -> Res {
    let result: Result<String, FlowError> = match name {
        "pub.cache.admin:clearAllCaches" => clear_all(p),
        "pub.cache.admin:clearCache" => with_cache(p, |c, bytes| {
            if !c.locks.is_empty() {
                return Err(locked());
            }
            clear_entries(c, bytes);
            Ok("Cache cleared".to_string())
        }),
        "pub.cache.admin:disableCache" => with_cache(p, |c, _| {
            c.disabled = true;
            Ok("Cache disabled".to_string())
        }),
        "pub.cache.admin:enableCache" => with_cache(p, |c, _| {
            c.disabled = false;
            Ok("Cache enabled".to_string())
        }),
        // Elements never expire here, so there is nothing to evict.
        "pub.cache.admin:evictExpiredElements" => {
            with_cache(p, |_, _| Ok("Expired elements evicted".to_string()))
        }
        "pub.cache.admin:isCacheDisabled" => match with_cache(p, |c, _| Ok(c.disabled)) {
            Ok(disabled) => return out(p, "isDisabled", truth(disabled)),
            Err(e) => Err(e),
        },
        other => return Err(FlowError::service(format!("{other} has no implementation"))),
    };
    match result {
        Ok(message) => {
            out(p, "status", "Success".to_string())?;
            out(p, "message", message)
        }
        Err(e) => {
            out(p, "status", "Error".to_string())?;
            out(p, "message", e.message)
        }
    }
}

fn clear_all(p: &Value) -> Result<String, FlowError> {
    let manager = required_text(p, "cacheManagerName")?;
    let prefix = s(p, "cachePrefix");
    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        let State { managers, bytes } = &mut *st;
        let caches = managers
            .get_mut(&manager)
            .ok_or_else(|| no_manager(&manager))?;
        let chosen = || caches.iter().filter(|(name, _)| name.starts_with(&prefix));
        if chosen().any(|(_, c)| !c.locks.is_empty()) {
            return Err(locked());
        }
        let names: Vec<String> = chosen().map(|(n, _)| n.clone()).collect();
        for name in &names {
            if let Some(c) = caches.get_mut(name) {
                clear_entries(c, bytes);
            }
        }
        Ok(format!(
            "Cleared {} cache(s) of cache manager '{manager}'",
            names.len()
        ))
    })
}

// ----- locks ------------------------------------------------------------------------------------

#[derive(PartialEq, Clone, Copy)]
enum LockType {
    Read,
    Write,
}

fn lock_type(p: &Value) -> Result<LockType, FlowError> {
    let t = s(p, "lockType");
    match t.trim().to_ascii_lowercase().as_str() {
        "" | "read" => Ok(LockType::Read),
        "write" => Ok(LockType::Write),
        _ => Err(FlowError::service(format!(
            "lockType must be read or write, got '{t}'"
        ))),
    }
}

fn acquire_lock(p: &Value) -> Res {
    let (ks, _) = key_in(p, "key")?;
    let kind = lock_type(p)?;
    let wait = s(p, "lockWaitTime");
    let wait = if wait.trim().is_empty() {
        0
    } else {
        wait.trim().parse::<i64>().map_err(|_| {
            FlowError::service(format!("lockWaitTime must be an integer, got '{wait}'"))
        })?
    };
    with_cache(p, |c, _| {
        let held = c.locks.entry(ks.clone()).or_insert((0, 0));
        // The run is the only thread, so the one conflict is a write lock asked for while this
        // run holds a read lock (the server would wait for itself and time out).
        if kind == LockType::Write && held.0 > 0 && held.1 == 0 {
            if held == &(0, 0) {
                c.locks.remove(&ks);
            }
            return Err(FlowError::service(if wait < 0 {
                "unable to acquire the write lock: this run holds a read lock on the key and would wait for it forever"
            } else {
                "unable to acquire the write lock: this run holds a read lock on the key"
            }));
        }
        match kind {
            LockType::Read => held.0 += 1,
            LockType::Write => held.1 += 1,
        }
        Ok(())
    })
}

fn release_lock(p: &Value) -> Res {
    let (ks, _) = key_in(p, "key")?;
    let kind = lock_type(p)?;
    with_cache(p, |c, _| {
        let held = c.locks.entry(ks.clone()).or_insert((0, 0));
        let result = match kind {
            LockType::Read if held.0 > 0 => {
                held.0 -= 1;
                Ok(())
            }
            LockType::Write if held.1 > 0 => {
                held.1 -= 1;
                Ok(())
            }
            LockType::Read if held.1 > 0 => Err(FlowError::service(
                "unable to release a read lock: a write lock is set on the key",
            )),
            LockType::Write if held.0 > 0 => Err(FlowError::service(
                "unable to release a write lock: a read lock is set on the key",
            )),
            _ => Err(FlowError::service(
                "unable to release the lock: this run holds no lock on the key",
            )),
        };
        if held == &(0, 0) {
            c.locks.remove(&ks);
        }
        result
    })
}

// ----- helpers ----------------------------------------------------------------------------------

/// Runs `f` on the cache named by `cacheManagerName` and `cacheName`, and on the byte counter.
fn with_cache<R>(
    p: &Value,
    f: impl FnOnce(&mut Cache, &mut usize) -> Result<R, FlowError>,
) -> Result<R, FlowError> {
    // The lookup is not generic, so it is compiled once and not once per service.
    let (mut f, mut result) = (Some(f), None);
    with_cache_dyn(p, &mut |cache, bytes| {
        if let Some(f) = f.take() {
            result = Some(f(cache, bytes)?);
        }
        Ok(())
    })?;
    result.ok_or_else(|| FlowError::flow("the cache callback did not run"))
}

fn with_cache_dyn(p: &Value, f: &mut dyn FnMut(&mut Cache, &mut usize) -> Res) -> Res {
    let manager = required_text(p, "cacheManagerName")?;
    let name = required_text(p, "cacheName")?;
    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        let State { managers, bytes } = &mut *st;
        let caches = managers
            .get_mut(&manager)
            .ok_or_else(|| no_manager(&manager))?;
        let cache = caches.get_mut(&name).ok_or_else(|| {
            FlowError::service(format!(
                "Cache '{name}' does not exist in cache manager '{manager}'"
            ))
        })?;
        f(cache, bytes)
    })
}

fn no_manager(manager: &str) -> FlowError {
    FlowError::service(format!("Cache manager '{manager}' does not exist"))
}

fn no_loader() -> FlowError {
    FlowError::service("useLoader is true but no loader is configured for the cache")
}

fn no_writer() -> FlowError {
    FlowError::service("useWriter is true but no writer is configured for the cache")
}

fn locked() -> FlowError {
    FlowError::service(
        "a lock is held on an element of the cache; the server would wait for it indefinitely",
    )
}

fn missing(name: &str) -> FlowError {
    FlowError::service(format!("[ISS.0086.9249] Missing Parameter: {name}"))
}

fn required_text(p: &Value, name: &str) -> Result<String, FlowError> {
    let t = s(p, name);
    if t.trim().is_empty() {
        Err(missing(name))
    } else {
        Ok(t)
    }
}

/// A key as (its JSON text, itself). A document or a list does not override `equals()` in Java, so
/// it cannot be a key.
fn key_value(v: Option<&Value>, name: &str) -> Result<(String, Value), FlowError> {
    match v {
        None | Some(Value::Null) => Err(missing(name)),
        Some(Value::Object(_) | Value::Array(_)) => Err(FlowError::service(format!(
            "'{name}' cannot be a document or a list: it does not override equals(), so it cannot be a cache key"
        ))),
        Some(k) => Ok((k.to_string(), k.clone())),
    }
}

fn key_in(p: &Value, name: &str) -> Result<(String, Value), FlowError> {
    key_value(p.get(name), name)
}

/// A list of keys; `None` when the input is missing or null.
fn keys_in(p: &Value, name: &str) -> Result<Option<Vec<(String, Value)>>, FlowError> {
    match p.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(a)) => a
            .iter()
            .map(|k| key_value(Some(k), name))
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        Some(_) => Err(FlowError::service(format!("'{name}' must be a list"))),
    }
}

fn value_in(p: &Value, name: &str) -> Result<Value, FlowError> {
    match p.get(name) {
        None | Some(Value::Null) => Err(missing(name)),
        Some(v) => Ok(v.clone()),
    }
}

fn is_true(p: &Value, name: &str) -> bool {
    s(p, name).trim().eq_ignore_ascii_case("true")
}

fn truth(b: bool) -> String {
    if b { "true" } else { "false" }.to_string()
}

fn lookup<'a>(c: &'a Cache, ks: &str) -> Option<&'a Entry> {
    if c.disabled {
        None
    } else {
        c.entries.get(ks)
    }
}

fn insert(c: &mut Cache, bytes: &mut usize, ks: String, k: Value, v: Value) -> Res {
    let size = ks.len() + v.to_string().len();
    let old = c.entries.get(&ks).map(|e| e.size);
    if old.is_none() && c.entries.len() >= MAX_ENTRIES_PER_CACHE {
        return Err(FlowError::service(format!(
            "the cache already holds the maximum of {MAX_ENTRIES_PER_CACHE} elements"
        )));
    }
    let total = *bytes - old.unwrap_or(0) + size;
    if total > MAX_TOTAL_BYTES {
        return Err(FlowError::service(format!(
            "the caches together would hold more than {MAX_TOTAL_BYTES} bytes"
        )));
    }
    *bytes = total;
    c.entries.insert(
        ks,
        Entry {
            key: k,
            value: v,
            size,
        },
    );
    Ok(())
}

fn take(c: &mut Cache, bytes: &mut usize, ks: &str) -> Option<Entry> {
    let e = c.entries.remove(ks)?;
    *bytes -= e.size;
    Some(e)
}

/// Removes every element of `c` and gives its bytes back.
fn clear_entries(c: &mut Cache, bytes: &mut usize) {
    *bytes -= c.entries.values().map(|e| e.size).sum::<usize>();
    c.entries.clear();
}

/// Sets `keyExists`, and `oldValue` when the key existed.
fn exists_and_old(p: &mut Value, old: Option<Value>) -> Res {
    out(p, "keyExists", truth(old.is_some()))?;
    if let Some(v) = old {
        set(p, "oldValue", v)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declared() {
        configure(&json!({"Mgr": ["A", "B"], "Other": ["C"]})).unwrap();
    }

    /// Calls a service on a pipeline made of `cacheManagerName`, `cacheName` and `extra`.
    fn run(name: &str, cache: &str, extra: Value) -> Result<Value, FlowError> {
        let mut p = json!({"cacheManagerName": "Mgr", "cacheName": cache});
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        call(name, &mut p)?;
        Ok(p)
    }

    #[test]
    fn put_get_remove() {
        declared();
        run("pub.cache:put", "A", json!({"key": "k", "value": "v"})).unwrap();
        let r = run("pub.cache:get", "A", json!({"key": "k"})).unwrap();
        assert_eq!(r["value"], "v");
        let r = run("pub.cache:containsKey", "A", json!({"key": "k"})).unwrap();
        assert_eq!(r["found"], "true");
        let r = run("pub.cache:get", "A", json!({"key": "nope"})).unwrap();
        assert!(r["value"].is_null());
        // the other cache is separate
        let r = run("pub.cache:get", "B", json!({"key": "k"})).unwrap();
        assert!(r["value"].is_null());
        let r = run("pub.cache:remove", "A", json!({"key": "k"})).unwrap();
        assert_eq!(r["removed"], "true");
        let r = run("pub.cache:remove", "A", json!({"key": "k"})).unwrap();
        assert_eq!(r["removed"], "false");
    }

    #[test]
    fn keys_are_compared_by_json_value() {
        declared();
        run("pub.cache:put", "A", json!({"key": 1, "value": "number"})).unwrap();
        run("pub.cache:put", "A", json!({"key": "1", "value": "text"})).unwrap();
        let r = run("pub.cache:get", "A", json!({"key": 1})).unwrap();
        assert_eq!(r["value"], "number");
        let r = run("pub.cache:get", "A", json!({"key": "1"})).unwrap();
        assert_eq!(r["value"], "text");
        assert!(run("pub.cache:put", "A", json!({"key": {"a": 1}, "value": "x"})).is_err());
        assert!(run("pub.cache:put", "A", json!({"key": [1], "value": "x"})).is_err());
    }

    #[test]
    fn documents_are_values() {
        declared();
        let doc = json!({"id": "7", "lines": [{"sku": "a"}]});
        run("pub.cache:put", "A", json!({"key": "d", "value": doc})).unwrap();
        let r = run("pub.cache:get", "A", json!({"key": "d"})).unwrap();
        assert_eq!(r["value"], doc);
    }

    #[test]
    fn bulk_services() {
        declared();
        let elements = json!([{"key": "a", "value": 1}, {"key": "b", "value": 2}]);
        run("pub.cache:putAll", "A", json!({"elements": elements})).unwrap();
        let r = run("pub.cache:getAll", "A", json!({"keys": ["b", "zz"]})).unwrap();
        assert_eq!(
            r["elements"],
            json!([{"key": "b", "value": 2}, {"key": "zz", "value": null}])
        );
        let r = run("pub.cache:getKeys", "A", json!({})).unwrap();
        assert_eq!(r["keys"], json!(["a", "b"]));
        run("pub.cache:removeAll", "A", json!({"keys": ["a"]})).unwrap();
        let r = run("pub.cache:getKeys", "A", json!({})).unwrap();
        assert_eq!(r["keys"], json!(["b"]));
        // an empty list removes nothing; no list removes everything
        run("pub.cache:removeAll", "A", json!({"keys": []})).unwrap();
        assert_eq!(
            run("pub.cache:getKeys", "A", json!({})).unwrap()["keys"],
            json!(["b"])
        );
        run("pub.cache:removeAll", "A", json!({})).unwrap();
        assert_eq!(
            run("pub.cache:getKeys", "A", json!({})).unwrap()["keys"],
            json!([])
        );
        // a null value is refused, as the documented NullPointerException
        let bad = json!([{"key": "a", "value": null}]);
        let e = run("pub.cache:putAll", "A", json!({"elements": bad})).unwrap_err();
        assert!(e.message.contains("NullPointerException"));
    }

    #[test]
    fn undeclared_names_fail() {
        declared();
        let e = run("pub.cache:get", "Missing", json!({"key": "k"})).unwrap_err();
        assert!(e.message.contains("Missing"));
        let mut p = json!({"cacheManagerName": "Nope", "cacheName": "A", "key": "k"});
        assert!(call("pub.cache:get", &mut p).is_err());
        let mut p = json!({"cacheName": "A", "key": "k"});
        let e = call("pub.cache:get", &mut p).unwrap_err();
        assert!(e.message.contains("Missing Parameter: cacheManagerName"));
        // a cache that was never declared is not created by a put
        assert!(run(
            "pub.cache:put",
            "Missing",
            json!({"key": "k", "value": "v"})
        )
        .is_err());
    }

    #[test]
    fn loaders_and_writers_are_refused() {
        declared();
        let e = run(
            "pub.cache:get",
            "A",
            json!({"key": "k", "useLoader": "true"}),
        )
        .unwrap_err();
        assert!(e.message.contains("no loader"));
        let e = run(
            "pub.cache:put",
            "A",
            json!({"key": "k", "value": "v", "useWriter": "true"}),
        )
        .unwrap_err();
        assert!(e.message.contains("no writer"));
        run(
            "pub.cache:get",
            "A",
            json!({"key": "k", "useLoader": "false"}),
        )
        .unwrap();
    }

    #[test]
    fn atomic_services() {
        declared();
        let r = run(
            "pub.cache.atomic:putIfAbsent",
            "A",
            json!({"key": "k", "value": "one"}),
        )
        .unwrap();
        assert_eq!(r["keyExists"], "false");
        assert!(r.get("oldValue").is_none());
        let r = run(
            "pub.cache.atomic:putIfAbsent",
            "A",
            json!({"key": "k", "value": "two"}),
        )
        .unwrap();
        assert_eq!(r["keyExists"], "true");
        assert_eq!(r["oldValue"], "one");
        let r = run("pub.cache:get", "A", json!({"key": "k"})).unwrap();
        assert_eq!(r["value"], "one");

        let r = run(
            "pub.cache.atomic:replace",
            "A",
            json!({"key": "k", "oldValue": "wrong", "newValue": "x"}),
        )
        .unwrap();
        assert_eq!(r["replaced"], "false");
        let r = run(
            "pub.cache.atomic:replace",
            "A",
            json!({"key": "k", "oldValue": "one", "newValue": "three"}),
        )
        .unwrap();
        assert_eq!(r["replaced"], "true");

        let r = run(
            "pub.cache.atomic:replaceIfKeyExists",
            "A",
            json!({"key": "k", "value": "four"}),
        )
        .unwrap();
        assert_eq!(r["keyExists"], "true");
        assert_eq!(r["oldValue"], "three");
        let r = run(
            "pub.cache.atomic:replaceIfKeyExists",
            "A",
            json!({"key": "absent", "value": "x"}),
        )
        .unwrap();
        assert_eq!(r["keyExists"], "false");
        assert_eq!(
            run("pub.cache:containsKey", "A", json!({"key": "absent"})).unwrap()["found"],
            "false"
        );

        let r = run(
            "pub.cache.atomic:remove",
            "A",
            json!({"key": "k", "value": "wrong"}),
        )
        .unwrap();
        assert_eq!(r["removed"], "false");
        let r = run(
            "pub.cache.atomic:remove",
            "A",
            json!({"key": "k", "value": "four"}),
        )
        .unwrap();
        assert_eq!(r["removed"], "true");
    }

    #[test]
    fn disabled_cache_hides_and_discards() {
        declared();
        run("pub.cache:put", "A", json!({"key": "k", "value": "v"})).unwrap();
        let r = run("pub.cache.admin:disableCache", "A", json!({})).unwrap();
        assert_eq!(r["status"], "Success");
        assert_eq!(
            run("pub.cache.admin:isCacheDisabled", "A", json!({})).unwrap()["isDisabled"],
            "true"
        );
        assert!(run("pub.cache:get", "A", json!({"key": "k"})).unwrap()["value"].is_null());
        run("pub.cache:put", "A", json!({"key": "n", "value": "v"})).unwrap();
        run("pub.cache.admin:enableCache", "A", json!({})).unwrap();
        assert_eq!(
            run("pub.cache.admin:isCacheDisabled", "A", json!({})).unwrap()["isDisabled"],
            "false"
        );
        // the old element survived, the one put while disabled was discarded
        assert_eq!(
            run("pub.cache:get", "A", json!({"key": "k"})).unwrap()["value"],
            "v"
        );
        assert!(run("pub.cache:get", "A", json!({"key": "n"})).unwrap()["value"].is_null());
    }

    #[test]
    fn admin_reports_errors_as_status() {
        declared();
        let r = run("pub.cache.admin:clearCache", "Missing", json!({})).unwrap();
        assert_eq!(r["status"], "Error");
        assert!(r["message"].as_str().unwrap().contains("Missing"));
        let r = run("pub.cache.admin:evictExpiredElements", "A", json!({})).unwrap();
        assert_eq!(r["status"], "Success");
    }

    #[test]
    fn clear_services() {
        declared();
        run("pub.cache:put", "A", json!({"key": "k", "value": "v"})).unwrap();
        run("pub.cache:put", "B", json!({"key": "k", "value": "v"})).unwrap();
        let r = run("pub.cache.admin:clearCache", "A", json!({})).unwrap();
        assert_eq!(r["status"], "Success");
        assert_eq!(
            run("pub.cache:getKeys", "A", json!({})).unwrap()["keys"],
            json!([])
        );
        assert_eq!(
            run("pub.cache:getKeys", "B", json!({})).unwrap()["keys"],
            json!(["k"])
        );
        let r = run("pub.cache.admin:clearAllCaches", "A", json!({})).unwrap();
        assert_eq!(r["status"], "Success");
        assert_eq!(
            run("pub.cache:getKeys", "B", json!({})).unwrap()["keys"],
            json!([])
        );
        // the byte counter returned to zero
        STATE.with(|c| assert_eq!(c.borrow().bytes, 0));
    }

    #[test]
    fn clear_all_caches_filters_by_prefix() {
        configure(&json!({"Mgr": ["apiA", "apiB", "other"]})).unwrap();
        for c in ["apiA", "apiB", "other"] {
            run("pub.cache:put", c, json!({"key": "k", "value": "v"})).unwrap();
        }
        run(
            "pub.cache.admin:clearAllCaches",
            "other",
            json!({"cachePrefix": "api"}),
        )
        .unwrap();
        assert_eq!(
            run("pub.cache:getKeys", "apiA", json!({})).unwrap()["keys"],
            json!([])
        );
        assert_eq!(
            run("pub.cache:getKeys", "apiB", json!({})).unwrap()["keys"],
            json!([])
        );
        assert_eq!(
            run("pub.cache:getKeys", "other", json!({})).unwrap()["keys"],
            json!(["k"])
        );
    }

    #[test]
    fn state_survives_until_configure_or_reset() {
        declared();
        run("pub.cache:put", "A", json!({"key": "k", "value": "v"})).unwrap();
        start_run();
        assert_eq!(
            run("pub.cache:get", "A", json!({"key": "k"})).unwrap()["value"],
            "v"
        );
        run("pub.cache.admin:disableCache", "A", json!({})).unwrap();
        reset();
        assert_eq!(
            run("pub.cache:getKeys", "A", json!({})).unwrap()["keys"],
            json!([])
        );
        assert_eq!(
            run("pub.cache.admin:isCacheDisabled", "A", json!({})).unwrap()["isDisabled"],
            "false"
        );
        run("pub.cache:put", "A", json!({"key": "k", "value": "v"})).unwrap();
        declared();
        assert_eq!(
            run("pub.cache:getKeys", "A", json!({})).unwrap()["keys"],
            json!([])
        );
    }

    #[test]
    fn locks() {
        declared();
        let key = json!({"key": "k"});
        let with = |t: &str| json!({"key": "k", "lockType": t});
        run("pub.cache.lock:acquireLock", "A", with("write")).unwrap();
        let r = run("pub.cache.lock:isLockedByCurrentThread", "A", with("write")).unwrap();
        assert_eq!(r["locked"], "true");
        // on a local cache a read lock is never reported
        let r = run("pub.cache.lock:isLockedByCurrentThread", "A", with("read")).unwrap();
        assert_eq!(r["locked"], "false");
        // the wrong kind of release is an error
        assert!(run("pub.cache.lock:releaseLock", "A", with("read")).is_err());
        // a held lock stops clearCache from waiting for ever
        let r = run("pub.cache.admin:clearCache", "A", json!({})).unwrap();
        assert_eq!(r["status"], "Error");
        run("pub.cache.lock:releaseLock", "A", with("write")).unwrap();
        let r = run("pub.cache.lock:isLockedByCurrentThread", "A", with("write")).unwrap();
        assert_eq!(r["locked"], "false");
        assert!(run("pub.cache.lock:releaseLock", "A", with("write")).is_err());
        assert!(run(
            "pub.cache.lock:acquireLock",
            "A",
            json!({"key": "k", "lockType": "x"})
        )
        .is_err());

        // a read lock held by this run blocks a write lock for the same key
        run("pub.cache.lock:acquireLock", "A", with("read")).unwrap();
        assert!(run("pub.cache.lock:acquireLock", "A", with("write")).is_err());
        assert!(run("pub.cache.lock:releaseLock", "A", with("write")).is_err());
        run("pub.cache.lock:releaseLock", "A", with("read")).unwrap();
        assert!(run("pub.cache.lock:releaseLock", "A", key).is_err());

        // locks do not outlive the run
        run("pub.cache.lock:acquireLock", "A", with("write")).unwrap();
        start_run();
        let r = run("pub.cache.lock:isLockedByCurrentThread", "A", with("write")).unwrap();
        assert_eq!(r["locked"], "false");
    }

    #[test]
    fn bulk_load_flags_are_false_on_local_caches() {
        declared();
        for n in [
            "pub.cache.bulk:isClusterBulkLoadEnabled",
            "pub.cache.bulk:isNodeBulkLoadEnabled",
        ] {
            assert_eq!(run(n, "A", json!({})).unwrap()["enabled"], "false");
        }
        run(
            "pub.cache.bulk:setNodeBulkLoadEnabled",
            "A",
            json!({"bulkMode": "true"}),
        )
        .unwrap();
        assert!(run(
            "pub.cache.bulk:setNodeBulkLoadEnabled",
            "A",
            json!({"bulkMode": "maybe"})
        )
        .is_err());
        run(
            "pub.cache.bulk:waitUntilClusterBulkLoadComplete",
            "A",
            json!({}),
        )
        .unwrap();
        assert!(run("pub.cache.bulk:isNodeBulkLoadEnabled", "Missing", json!({})).is_err());
    }

    #[test]
    fn configure_checks_its_input() {
        assert!(configure(&json!([])).is_err());
        assert!(configure(&json!({"M": "A"})).is_err());
        assert!(configure(&json!({"M": [1]})).is_err());
        assert!(configure(&json!({"M": [""]})).is_err());
        assert!(configure(&json!({"": ["A"]})).is_err());
        let many: Vec<String> = (0..=MAX_CACHES_PER_MANAGER)
            .map(|i| format!("c{i}"))
            .collect();
        assert!(configure(&json!({"M": many})).is_err());
        assert!(configure(&json!({})).is_ok());
    }

    #[test]
    fn size_limits() {
        configure(&json!({"M": ["A"]})).unwrap();
        let put = |i: usize| {
            let mut p = json!({"cacheManagerName": "M", "cacheName": "A", "key": i, "value": 1});
            call("pub.cache:put", &mut p)
        };
        for i in 0..MAX_ENTRIES_PER_CACHE {
            put(i).unwrap();
        }
        assert!(put(MAX_ENTRIES_PER_CACHE).is_err());
        // replacing an existing element is still allowed
        put(0).unwrap();
    }
}
