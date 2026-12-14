//! In-memory document storage for `pub.storage:*`.
//!
//! Replicates webMethods Integration Server's in-memory key-value stores. Stores are named
//! collections of Documents, indexed by string keys.
//!
//! Checked on a real Integration Server 11.1 (2026-12-09, `/invoke/pub.storage/<name>`):
//! - A store exists as soon as something is put or added; `registerStore` and `closeStore` change
//!   nothing (a closed store keeps working and keeps its data). `keys` of an empty or unknown
//!   store gives a null `keys`; `get` of a missing key leaves `value` alone; `remove` of a missing
//!   key and `deleteStore` of an unknown store give `false` and `0`.
//! - `add` of an existing key gives `result` `false` and no `error`.
//! - A missing or empty `storeName` fails with `[ISS.0086.9124] Invalid datastore name` (a store
//!   named " " is fine); a missing or empty `key` fails with `9128` (put), `9127` (add), `9129`
//!   (get) or `9131` (remove). `registerStore` and `closeStore` accept anything.
//! - `waitLength` is parsed by `put`, `get` and `deleteStore` only: text that is not a number fails
//!   with `java.text.ParseException: Unparseable number: "abc"`. Nothing ever waits here.
//! - `put` without `value` stores an entry without a value (`get` then returns no `value`).
//! - `get` of an entry that exists locks it: `SHARE` by default, or the `lockMode`, plus a `SHARE`
//!   lock on the store. Nothing is locked when the key is missing.
//! - `listLocks` returns nothing at all (no `locks` field) when there are no locks; `count` is a
//!   number and `time` is a Java date text (`Wed Dec 09 13:05:59 GMT 2026`). `releaseLocks` with
//!   neither `ids` nor `holders` releases nothing (`count` 0) and returns the count as a number.
//!
//! Locks follow the service `Sandbox/testStorageLocks` run on a real server (2026-12-08, see
//! `output/testStorageLocks`): `lockMode` is `EXCLUSIVE` or `SHARE` (any case, empty means
//! `EXCLUSIVE` for `lock`, `READ` is taken as `SHARE`), anything else fails with `[ISS.0086.9125]`.
//! A lock on a store is listed with `target` = the store name; a lock on an entry with `target` =
//! `<store>_<key>`, and it also adds a `SHARE` lock on the store unless the holder already has an
//! `EXCLUSIVE` lock on it. Unlocking an entry removes the entry lock and one such `SHARE` lock.
//! Nothing ever waits.
//! Checked on 2026-12-11 (version 3 of that flow, cases 1 to 9 with and without `SHARE`): a second
//! `lock` of an entry already locked adds nothing; `listLocks` lists `EXCLUSIVE` before `SHARE`,
//! then by target; `count` of a `SHARE` lock is the number of `SHARE` locks on its target (so two
//! entry locks give two records on the store, each with `count` 2); the `id` is the holder followed
//! by a UUID (here a counter).
//! Checked on 2026-12-14 (cases 10 to 13): a target the holder has already locked (store or entry)
//! keeps one lock; the same type changes nothing, `EXCLUSIVE` over `SHARE` turns the lock into
//! `EXCLUSIVE` (the store `SHARE` lock of an entry stays), `SHARE` over `EXCLUSIVE` fails with
//! `java.lang.IllegalStateException: Cannot aquire the lock.`.
//! Not checked on the server (one thread, one flow): `unlock` of a store that also has entry locks;
//! locks of other threads (nothing ever waits here).

use std::cell::RefCell;
use std::collections::HashMap;

use serde_json::{json, Value};

use crate::datetime;
use crate::error::FlowError;
use crate::host;
use crate::services::{list, out, s, set, Res};

const EXCLUSIVE: &str = "EXCLUSIVE";
const SHARE: &str = "SHARE";
/// The one holder: every lock of a run belongs to the same thread. Same shape as the server's.
const HOLDER: &str = "_DataStore_00000000000000000000000000000001:1";

/// Maximum number of named stores that can be open at once.
const MAX_STORES: usize = 256;
/// Maximum number of keys in a single store.
const MAX_KEYS_PER_STORE: usize = 10_000;
/// Maximum number of locks held at once.
const MAX_LOCKS: usize = 10_000;

const INVALID_STORE: &str = "[ISS.0086.9124] Invalid datastore name";

#[derive(Debug, Clone, Default)]
struct Store {
    /// A `Value::Null` entry was put without a `value`.
    entries: HashMap<String, Value>,
}

#[derive(Debug, Clone)]
struct Lock {
    id: String,
    target: String,
    lock_type: &'static str,
    holder: String,
    time: i64,
}

#[derive(Default)]
struct StorageState {
    stores: HashMap<String, Store>,
    locks: Vec<Lock>,
    lock_count: u64,
}

impl StorageState {
    fn add_lock(&mut self, target: String, lock_type: &'static str) -> Res {
        if self.locks.len() >= MAX_LOCKS {
            return Err(FlowError::service(format!(
                "maximum number of locks ({MAX_LOCKS}) reached"
            )));
        }
        self.lock_count += 1;
        self.locks.push(Lock {
            id: format!("{HOLDER}{:08x}", self.lock_count),
            target,
            lock_type,
            holder: HOLDER.to_string(),
            time: host::now_millis(),
        });
        Ok(())
    }

    /// The holder already has `target` locked: the same type changes nothing, `EXCLUSIVE` over
    /// `SHARE` upgrades the lock, `SHARE` over `EXCLUSIVE` fails. `None` when it is not locked.
    fn relock(&mut self, target: &str, lock_type: &'static str) -> Option<Res> {
        let held = self.locks.iter_mut().find(|l| l.target == target)?;
        Some(match (held.lock_type, lock_type) {
            (EXCLUSIVE, SHARE) => Err(FlowError::service(
                "java.lang.IllegalStateException: Cannot aquire the lock.",
            )),
            (SHARE, EXCLUSIVE) => {
                held.lock_type = EXCLUSIVE;
                Ok(())
            }
            _ => Ok(()),
        })
    }

    /// Locks an entry, and the store with a `SHARE` lock unless the holder owns it exclusively.
    fn lock_entry(&mut self, store: &str, key: &str, lock_type: &'static str) -> Res {
        if let Some(done) = self.relock(&format!("{store}_{key}"), lock_type) {
            return done;
        }
        let owns_store = self
            .locks
            .iter()
            .any(|l| l.target == store && l.lock_type == EXCLUSIVE);
        self.add_lock(format!("{store}_{key}"), lock_type)?;
        if !owns_store {
            self.add_lock(store.to_string(), SHARE)?;
        }
        Ok(())
    }

    /// Removes the first lock on `target` (of `lock_type` when given).
    fn remove_lock(&mut self, target: &str, lock_type: Option<&str>) -> bool {
        match self
            .locks
            .iter()
            .position(|l| l.target == target && lock_type.is_none_or(|t| l.lock_type == t))
        {
            Some(pos) => {
                self.locks.remove(pos);
                true
            }
            None => false,
        }
    }

    /// The store, created when it does not exist yet.
    fn store_for_write(&mut self, name: &str) -> Result<&mut Store, FlowError> {
        if !self.stores.contains_key(name) && self.stores.len() >= MAX_STORES {
            return Err(FlowError::service(format!(
                "maximum number of stores ({MAX_STORES}) reached"
            )));
        }
        Ok(self.stores.entry(name.to_string()).or_default())
    }
}

/// The lock type asked for by `lockMode`; `default` when it is empty.
fn lock_type_of(p: &Value, default: &'static str) -> Result<&'static str, FlowError> {
    let mode = s(p, "lockMode");
    match mode.to_ascii_uppercase().as_str() {
        "" => Ok(default),
        EXCLUSIVE => Ok(EXCLUSIVE),
        SHARE | "READ" => Ok(SHARE),
        _ => Err(FlowError::service(format!(
            "[ISS.0086.9125] lockMode must be \"EXCLUSIVE\" or \"SHARE\". Supplied value was {mode}."
        ))),
    }
}

thread_local! {
    static STATE: RefCell<StorageState> = RefCell::new(StorageState::default());
}

/// Clears all stores and locks.
pub fn reset_all() {
    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        st.stores.clear();
        st.locks.clear();
        st.lock_count = 0;
    });
}

/// The `storeName` input; a missing or empty name fails as on the server.
fn store_name(p: &Value) -> Result<String, FlowError> {
    let name = s(p, "storeName");
    if name.is_empty() {
        return Err(FlowError::service(INVALID_STORE));
    }
    Ok(name)
}

/// The `key` input; a missing or empty key fails with `message` (the server's text).
fn key_of(p: &Value, message: &str) -> Result<String, FlowError> {
    let key = s(p, "key");
    if key.is_empty() {
        return Err(FlowError::service(message));
    }
    Ok(key)
}

/// `waitLength` must read as a number, as `java.text.NumberFormat.parse` does (only `put`, `get`
/// and `deleteStore` read it on the server).
fn check_wait_length(p: &Value) -> Res {
    let text = s(p, "waitLength");
    let rest = text.strip_prefix('-').unwrap_or(&text);
    let rest = rest.strip_prefix('.').unwrap_or(rest);
    if text.is_empty() || rest.starts_with(|c: char| c.is_ascii_digit()) {
        return Ok(());
    }
    Err(FlowError::service(format!(
        "java.text.ParseException: Unparseable number: \"{text}\""
    )))
}

/// The `value` input: a Document, or null when it is missing.
fn value_of(p: &Value) -> Result<Value, FlowError> {
    match p.get("value") {
        None | Some(Value::Null) => Ok(Value::Null),
        Some(Value::String(_)) => Err(FlowError::service(
            "java.lang.String incompatible with com.wm.data.IData",
        )),
        Some(v) => Ok(v.clone()),
    }
}

/// Dispatches a `pub.storage:*` service call.
pub fn call(name: &str, p: &mut Value) -> Res {
    match name {
        "pub.storage:registerStore" => register_store(p),
        "pub.storage:put" => put(p),
        "pub.storage:add" => add(p),
        "pub.storage:get" => get(p),
        "pub.storage:remove" => remove(p),
        "pub.storage:keys" => keys(p),
        "pub.storage:deleteStore" => delete_store(p),
        "pub.storage:closeStore" => close_store(p),
        "pub.storage:lock" => lock(p),
        "pub.storage:unlock" => unlock(p),
        "pub.storage:listLocks" => list_locks(p),
        "pub.storage:releaseLocks" => release_locks(p),
        "pub.storage:startup" => startup(p),
        "pub.storage:shutdown" => shutdown(p),
        other => Err(FlowError::service(format!("{other} has no implementation"))),
    }
}

/// Creates the store when it has a name; the server accepts any input.
fn register_store(p: &mut Value) -> Res {
    let name = s(p, "storeName");
    if name.is_empty() {
        return Ok(());
    }
    STATE.with(|cell| cell.borrow_mut().store_for_write(&name).map(|_| ()))
}

fn put(p: &mut Value) -> Res {
    let store_name = store_name(p)?;
    let key = key_of(
        p,
        "[ISS.0086.9128] key of entry to insert or update can not be null",
    )?;
    check_wait_length(p)?;
    let value = value_of(p)?;

    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        let store = st.store_for_write(&store_name)?;
        if store.entries.len() >= MAX_KEYS_PER_STORE && !store.entries.contains_key(&key) {
            return Err(FlowError::service(format!(
                "Store '{store_name}' reached maximum keys limit ({MAX_KEYS_PER_STORE})"
            )));
        }
        store.entries.insert(key.clone(), value);
        // put releases the locks the thread holds on the entry
        let target = format!("{store_name}_{key}");
        while st.remove_lock(&target, None) {
            st.remove_lock(&store_name, Some(SHARE));
        }
        Ok(())
    })
}

fn add(p: &mut Value) -> Res {
    let store_name = store_name(p)?;
    let key = key_of(p, "[ISS.0086.9127] key of value to add can not be null")?;
    let value = value_of(p)?;

    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        let store = st.store_for_write(&store_name)?;
        if store.entries.contains_key(&key) {
            return out(p, "result", "false".to_string());
        }
        if store.entries.len() >= MAX_KEYS_PER_STORE {
            return Err(FlowError::service(format!(
                "Store '{store_name}' reached maximum keys limit ({MAX_KEYS_PER_STORE})"
            )));
        }
        store.entries.insert(key, value);
        out(p, "result", "true".to_string())
    })
}

fn get(p: &mut Value) -> Res {
    let store_name = store_name(p)?;
    let key = key_of(p, "[ISS.0086.9129] key of entry to get can not be null")?;
    check_wait_length(p)?;
    let lock_type = lock_type_of(p, SHARE)?;

    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        let found = st
            .stores
            .get(&store_name)
            .and_then(|store| store.entries.get(&key))
            .cloned();
        // a missing key leaves `value` alone; an existing entry is locked
        if let Some(value) = found {
            st.lock_entry(&store_name, &key, lock_type)?;
            if !value.is_null() {
                set(p, "value", value)?;
            }
        }
        Ok(())
    })
}

fn remove(p: &mut Value) -> Res {
    let store_name = store_name(p)?;
    let key = key_of(p, "[ISS.0086.9131] key of entry to remove can not be null")?;

    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        let removed = st
            .stores
            .get_mut(&store_name)
            .is_some_and(|store| store.entries.remove(&key).is_some());
        out(p, "result", removed.to_string())
    })
}

fn keys(p: &mut Value) -> Res {
    let store_name = store_name(p)?;

    STATE.with(|cell| {
        let st = cell.borrow();
        let mut names: Vec<&String> = st
            .stores
            .get(&store_name)
            .map(|store| store.entries.keys().collect())
            .unwrap_or_default();
        names.sort();
        let value = if names.is_empty() {
            Value::Null
        } else {
            Value::Array(names.into_iter().cloned().map(Value::String).collect())
        };
        set(p, "keys", value)
    })
}

fn delete_store(p: &mut Value) -> Res {
    let store_name = store_name(p)?;
    check_wait_length(p)?;

    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        let count = st
            .stores
            .remove(&store_name)
            .map_or(0, |store| store.entries.len());
        let entry_prefix = format!("{store_name}_");
        st.locks
            .retain(|l| l.target != store_name && !l.target.starts_with(&entry_prefix));
        out(p, "count", count.to_string())
    })
}

/// Obsolete on the server: the store stays usable and keeps its data.
fn close_store(_p: &mut Value) -> Res {
    Ok(())
}

fn lock(p: &mut Value) -> Res {
    let store_name = store_name(p)?;
    let key = s(p, "key");
    let lock_type = lock_type_of(p, EXCLUSIVE)?;

    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        if key.is_empty() {
            match st.relock(&store_name, lock_type) {
                Some(done) => done,
                None => st.add_lock(store_name, lock_type),
            }
        } else {
            st.lock_entry(&store_name, &key, lock_type)
        }
    })
}

fn unlock(p: &mut Value) -> Res {
    let store_name = store_name(p)?;
    let key = s(p, "key");

    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        if key.is_empty() {
            st.remove_lock(&store_name, None);
        } else if st.remove_lock(&format!("{store_name}_{key}"), None) {
            st.remove_lock(&store_name, Some(SHARE));
        }
        Ok(())
    })
}

fn list_locks(p: &mut Value) -> Res {
    let holder_filter = s(p, "holder");
    let target_filter = s(p, "target");

    STATE.with(|cell| {
        let st = cell.borrow();
        let mut found: Vec<&Lock> = st
            .locks
            .iter()
            .filter(|l| {
                (holder_filter.is_empty() || l.holder == holder_filter)
                    && (target_filter.is_empty() || l.target == target_filter)
            })
            .collect();
        // the server lists EXCLUSIVE before SHARE, then by target
        found.sort_by(|a, b| (a.lock_type, &a.target).cmp(&(b.lock_type, &b.target)));
        let locks: Vec<Value> = found
            .into_iter()
            .map(|l| {
                let time = datetime::format(l.time, 0, "EEE MMM dd HH:mm:ss 'GMT' yyyy")
                    .unwrap_or_default();
                // every SHARE lock on a target reports how many SHARE locks it has
                let count = if l.lock_type == SHARE {
                    st.locks
                        .iter()
                        .filter(|o| o.target == l.target && o.lock_type == SHARE)
                        .count()
                } else {
                    1
                };
                json!({
                    "id": l.id,
                    "target": l.target,
                    "holder": l.holder,
                    "type": l.lock_type,
                    "count": count,
                    "time": time,
                })
            })
            .collect();

        // the server returns no `locks` at all when there is none
        if locks.is_empty() {
            return Ok(());
        }
        set(p, "locks", Value::Array(locks))
    })
}

/// The texts of a String or String List input.
fn texts(p: &Value, name: &str) -> Vec<String> {
    match p.get(name) {
        Some(Value::String(t)) if !t.is_empty() => vec![t.clone()],
        _ => list(p, name)
            .iter()
            .filter_map(|v| v.as_str())
            .map(String::from)
            .collect(),
    }
}

/// Releases the locks of the given ids, or else of the given holders; with neither, nothing.
fn release_locks(p: &mut Value) -> Res {
    let ids = texts(p, "ids");
    let holders = texts(p, "holders");

    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        let initial_count = st.locks.len();
        if !ids.is_empty() {
            st.locks.retain(|l| !ids.contains(&l.id));
        } else if !holders.is_empty() {
            st.locks.retain(|l| !holders.contains(&l.holder));
        }
        let released = initial_count - st.locks.len();
        set(p, "count", json!(released))
    })
}

fn startup(_p: &mut Value) -> Res {
    reset_all();
    Ok(())
}

fn shutdown(_p: &mut Value) -> Res {
    reset_all();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_crud_lifecycle() {
        reset_all();

        // 1. registerStore
        let mut p = json!({ "storeName": "orders" });
        call("pub.storage:registerStore", &mut p).unwrap();

        // 2. put
        let mut p = json!({
            "storeName": "orders",
            "key": "ord-100",
            "value": { "item": "laptop", "qty": 1 }
        });
        call("pub.storage:put", &mut p).unwrap();

        // 3. get
        let mut p = json!({ "storeName": "orders", "key": "ord-100" });
        call("pub.storage:get", &mut p).unwrap();
        assert_eq!(p["value"]["item"], "laptop");

        // 4. add existing (fails, and gives no error text, as on the server)
        let mut p = json!({
            "storeName": "orders",
            "key": "ord-100",
            "value": { "item": "phone" }
        });
        call("pub.storage:add", &mut p).unwrap();
        assert_eq!(p["result"], "false");
        assert!(p.get("error").is_none());

        // 5. add new (succeeds)
        let mut p = json!({
            "storeName": "orders",
            "key": "ord-200",
            "value": { "item": "phone", "qty": 2 }
        });
        call("pub.storage:add", &mut p).unwrap();
        assert_eq!(p["result"], "true");

        // 6. keys
        let mut p = json!({ "storeName": "orders" });
        call("pub.storage:keys", &mut p).unwrap();
        assert_eq!(p["keys"], json!(["ord-100", "ord-200"]));

        // 7. remove
        let mut p = json!({ "storeName": "orders", "key": "ord-100" });
        call("pub.storage:remove", &mut p).unwrap();
        assert_eq!(p["result"], "true");

        // 8. deleteStore
        let mut p = json!({ "storeName": "orders" });
        call("pub.storage:deleteStore", &mut p).unwrap();
        assert_eq!(p["count"], "1");
    }

    #[test]
    fn missing_things_as_on_the_server() {
        reset_all();

        // unknown store: null keys, no value, remove false, deleteStore 0
        let mut p = json!({ "storeName": "nope" });
        call("pub.storage:keys", &mut p).unwrap();
        assert!(p["keys"].is_null());
        let mut p = json!({ "storeName": "nope", "key": "a" });
        call("pub.storage:get", &mut p).unwrap();
        assert!(p.get("value").is_none());
        call("pub.storage:remove", &mut p).unwrap();
        assert_eq!(p["result"], "false");
        let mut p = json!({ "storeName": "nope" });
        call("pub.storage:deleteStore", &mut p).unwrap();
        assert_eq!(p["count"], "0");

        // a get of a missing key does not lock anything
        let mut p = json!({});
        call("pub.storage:listLocks", &mut p).unwrap();
        assert!(p.get("locks").is_none());

        // put without a value: the key exists, get gives no value, add finds it
        let mut p = json!({ "storeName": "s", "key": "n" });
        call("pub.storage:put", &mut p).unwrap();
        let mut p = json!({ "storeName": "s", "key": "n" });
        call("pub.storage:get", &mut p).unwrap();
        assert!(p.get("value").is_none());
        let mut p = json!({ "storeName": "s", "key": "n", "value": {} });
        call("pub.storage:add", &mut p).unwrap();
        assert_eq!(p["result"], "false");

        // the last key removed: keys is null again
        let mut p = json!({ "storeName": "s", "key": "n" });
        call("pub.storage:remove", &mut p).unwrap();
        let mut p = json!({ "storeName": "s" });
        call("pub.storage:keys", &mut p).unwrap();
        assert!(p["keys"].is_null());
    }

    #[test]
    fn closed_store_keeps_working() {
        reset_all();
        let mut p = json!({ "storeName": "s", "key": "a", "value": { "x": "1" } });
        call("pub.storage:put", &mut p).unwrap();
        let mut p = json!({ "storeName": "s" });
        call("pub.storage:closeStore", &mut p).unwrap();
        let mut p = json!({ "storeName": "s", "key": "a" });
        call("pub.storage:get", &mut p).unwrap();
        assert_eq!(p["value"]["x"], "1");
    }

    #[test]
    fn input_errors_use_the_server_codes() {
        reset_all();
        let cases = [
            ("put", json!({"key": "a"}), "9124] Invalid datastore name"),
            (
                "put",
                json!({"storeName": ""}),
                "9124] Invalid datastore name",
            ),
            (
                "put",
                json!({"storeName": "s"}),
                "9128] key of entry to insert",
            ),
            ("put", json!({"storeName": "s", "key": ""}), "9128]"),
            (
                "add",
                json!({"storeName": "s"}),
                "9127] key of value to add",
            ),
            (
                "get",
                json!({"storeName": "s"}),
                "9129] key of entry to get",
            ),
            (
                "remove",
                json!({"storeName": "s"}),
                "9131] key of entry to remove",
            ),
            ("keys", json!({}), "9124]"),
            ("deleteStore", json!({}), "9124]"),
            ("lock", json!({}), "9124]"),
            ("unlock", json!({}), "9124]"),
            (
                "put",
                json!({"storeName": "s", "key": "a", "waitLength": "abc"}),
                "java.text.ParseException: Unparseable number: \"abc\"",
            ),
            (
                "get",
                json!({"storeName": "s", "key": "a", "waitLength": "abc"}),
                "Unparseable number",
            ),
            (
                "deleteStore",
                json!({"storeName": "s", "waitLength": "abc"}),
                "Unparseable number",
            ),
            (
                "put",
                json!({"storeName": "s", "key": "a", "value": "text"}),
                "java.lang.String incompatible with com.wm.data.IData",
            ),
        ];
        for (name, input, expected) in cases {
            let mut p = input.clone();
            let err = call(&format!("pub.storage:{name}"), &mut p)
                .unwrap_err()
                .to_string();
            assert!(err.contains(expected), "{name} {input}: {err}");
        }
        // accepted: a blank name, an empty or negative or decimal waitLength, other services
        for wait in ["", "-5", "1.5", ".5", "12x"] {
            let mut p = json!({"storeName": " ", "key": "a", "value": {}, "waitLength": wait});
            call("pub.storage:put", &mut p).unwrap();
        }
        for name in ["registerStore", "closeStore"] {
            let mut p = json!({});
            call(&format!("pub.storage:{name}"), &mut p).unwrap();
        }
        let mut p = json!({"storeName": "s", "key": "a", "waitLength": "abc"});
        call("pub.storage:remove", &mut p).unwrap();
        call("pub.storage:keys", &mut p).unwrap();
        let mut p = json!({"storeName": "s", "waitLength": "abc"});
        call("pub.storage:lock", &mut p).unwrap();
    }

    fn locks_of(target: Option<&str>) -> Vec<Value> {
        let mut p = match target {
            Some(t) => json!({ "target": t }),
            None => json!({}),
        };
        call("pub.storage:listLocks", &mut p).unwrap();
        p.get("locks")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    #[test]
    fn get_locks_the_entry_and_put_releases_it() {
        reset_all();
        let mut p = json!({ "storeName": "s", "key": "a", "value": {} });
        call("pub.storage:put", &mut p).unwrap();

        // default lock: SHARE on the entry and on the store
        let mut p = json!({ "storeName": "s", "key": "a" });
        call("pub.storage:get", &mut p).unwrap();
        let all = locks_of(None);
        assert_eq!(all.len(), 2);
        // same type: the store comes before the entry
        assert_eq!(all[0]["target"], "s");
        assert_eq!(all[0]["type"], "SHARE");
        assert_eq!(all[1]["target"], "s_a");
        assert_eq!(all[1]["type"], "SHARE");
        assert_eq!(all[0]["count"], json!(1));
        let time = all[0]["time"].as_str().unwrap();
        assert!(time.contains(" GMT ") && time.len() == 28, "{time}");

        // put gives the locks back
        let mut p = json!({ "storeName": "s", "key": "a", "value": {} });
        call("pub.storage:put", &mut p).unwrap();
        assert!(locks_of(None).is_empty());

        // EXCLUSIVE on request
        let mut p = json!({ "storeName": "s", "key": "a", "lockMode": "EXCLUSIVE" });
        call("pub.storage:get", &mut p).unwrap();
        assert_eq!(locks_of(Some("s_a"))[0]["type"], "EXCLUSIVE");
        assert_eq!(locks_of(Some("s"))[0]["type"], "SHARE");

        // unlock gives them back too
        let mut p = json!({ "storeName": "s", "key": "a" });
        call("pub.storage:unlock", &mut p).unwrap();
        assert!(locks_of(None).is_empty());
    }

    #[test]
    fn entry_lock_adds_a_share_lock_on_the_store() {
        reset_all();

        let mut p = json!({ "storeName": "cache", "key": "k1", "lockMode": "exclusive" });
        call("pub.storage:lock", &mut p).unwrap();

        // as on the server: the entry lock first, then a SHARE lock on the store
        let all = locks_of(None);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0]["target"], "cache_k1");
        assert_eq!(all[0]["type"], "EXCLUSIVE");
        assert_eq!(all[1]["target"], "cache");
        assert_eq!(all[1]["type"], "SHARE");
        assert_eq!(all[0]["holder"], HOLDER);
        assert!(locks_of(Some("k1")).is_empty());
        assert_eq!(locks_of(Some("cache_k1")).len(), 1);

        let mut p = json!({ "storeName": "cache", "key": "k1" });
        call("pub.storage:unlock", &mut p).unwrap();
        assert!(locks_of(None).is_empty());
    }

    #[test]
    fn store_lock_and_entry_lock_together() {
        reset_all();

        let mut p = json!({ "storeName": "cache" });
        call("pub.storage:lock", &mut p).unwrap();
        let mut p = json!({ "storeName": "cache", "key": "k1" });
        call("pub.storage:lock", &mut p).unwrap();

        // the holder already has EXCLUSIVE on the store, so no extra SHARE lock
        let all = locks_of(None);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0]["target"], "cache");
        assert_eq!(all[0]["type"], "EXCLUSIVE");
        assert_eq!(all[1]["target"], "cache_k1");

        let mut p = json!({ "storeName": "cache", "key": "k1" });
        call("pub.storage:unlock", &mut p).unwrap();
        assert_eq!(locks_of(None).len(), 1);
        let mut p = json!({ "storeName": "cache" });
        call("pub.storage:unlock", &mut p).unwrap();
        assert!(locks_of(None).is_empty());
    }

    #[test]
    fn repeated_entry_lock_and_share_counts() {
        reset_all();

        // a second lock of the same entry adds nothing (server, 2026-12-11)
        for _ in 0..2 {
            let mut p = json!({ "storeName": "s", "key": "k1", "lockMode": "SHARE" });
            call("pub.storage:lock", &mut p).unwrap();
        }
        assert_eq!(locks_of(Some("s_k1")).len(), 1);
        assert_eq!(locks_of(None).len(), 2);

        // a second entry gives a second SHARE lock on the store: two records, each with count 2
        let mut p = json!({ "storeName": "s", "key": "k2", "lockMode": "SHARE" });
        call("pub.storage:lock", &mut p).unwrap();
        let on_store = locks_of(Some("s"));
        assert_eq!(on_store.len(), 2);
        assert!(on_store.iter().all(|l| l["count"] == json!(2)));
        assert_eq!(locks_of(Some("s_k2"))[0]["count"], json!(1));
    }

    #[test]
    fn relock_upgrades_or_fails() {
        reset_all();
        let lock = |key: &str, mode: &str| {
            let mut p = json!({ "storeName": "s", "key": key, "lockMode": mode });
            call("pub.storage:lock", &mut p)
        };

        // a store locked twice keeps one lock (server, 2026-12-14)
        for _ in 0..2 {
            let mut p = json!({ "storeName": "s" });
            call("pub.storage:lock", &mut p).unwrap();
        }
        assert_eq!(locks_of(None).len(), 1);

        // SHARE over EXCLUSIVE fails; the lock stays EXCLUSIVE
        lock("k1", "EXCLUSIVE").unwrap();
        let err = lock("k1", "SHARE").unwrap_err().to_string();
        assert!(err.contains("Cannot aquire the lock."), "{err}");
        assert_eq!(locks_of(Some("s_k1"))[0]["type"], "EXCLUSIVE");

        // EXCLUSIVE over SHARE upgrades; the store keeps its SHARE lock
        reset_all();
        lock("k1", "SHARE").unwrap();
        lock("k1", "EXCLUSIVE").unwrap();
        assert_eq!(locks_of(Some("s_k1"))[0]["type"], "EXCLUSIVE");
        assert_eq!(locks_of(Some("s"))[0]["type"], "SHARE");
        assert_eq!(locks_of(None).len(), 2);

        // an entry lock leaves a SHARE lock on the store; locking the store upgrades it
        reset_all();
        lock("k1", "EXCLUSIVE").unwrap();
        let mut p = json!({ "storeName": "s" });
        call("pub.storage:lock", &mut p).unwrap();
        assert_eq!(locks_of(None).len(), 2);
        assert_eq!(locks_of(Some("s"))[0]["type"], "EXCLUSIVE");
    }

    #[test]
    fn lock_mode_values_and_error() {
        reset_all();

        for (mode, expected) in [
            ("", "EXCLUSIVE"),
            ("Exclusive", "EXCLUSIVE"),
            ("share", "SHARE"),
            ("Read", "SHARE"),
        ] {
            reset_all();
            let mut p = json!({ "storeName": "s", "lockMode": mode });
            call("pub.storage:lock", &mut p).unwrap();
            assert_eq!(locks_of(None).last().unwrap()["type"], expected, "{mode}");
        }
        for mode in ["1", "foo", "Write", "S"] {
            let mut p = json!({ "storeName": "s", "lockMode": mode });
            let err = call("pub.storage:lock", &mut p).unwrap_err().to_string();
            assert!(err.contains("[ISS.0086.9125] lockMode must be"), "{err}");
            assert!(
                err.contains(&format!("Supplied value was {mode}.")),
                "{err}"
            );
            let mut p = json!({ "storeName": "s", "key": "k", "lockMode": mode });
            assert!(call("pub.storage:get", &mut p).is_err());
        }
    }

    #[test]
    fn unlock_of_nothing_and_release_locks() {
        reset_all();

        // no error when nothing is locked
        let mut p = json!({ "storeName": "s", "key": "k1" });
        call("pub.storage:unlock", &mut p).unwrap();

        for key in ["k1", "k2"] {
            let mut p = json!({ "storeName": "s", "key": key });
            call("pub.storage:lock", &mut p).unwrap();
        }
        // two entry locks and two SHARE locks on the store, as on the server
        let all = locks_of(None);
        assert_eq!(all.len(), 4);
        assert_eq!(locks_of(Some("s")).len(), 2);

        // neither ids nor holders: nothing is released
        let mut p = json!({});
        call("pub.storage:releaseLocks", &mut p).unwrap();
        assert_eq!(p["count"], json!(0));
        assert_eq!(locks_of(None).len(), 4);

        // ids win over holders
        let id = all[0]["id"].as_str().unwrap().to_string();
        let mut p = json!({ "holders": [HOLDER], "ids": [id] });
        call("pub.storage:releaseLocks", &mut p).unwrap();
        assert_eq!(p["count"], json!(1));
        assert_eq!(locks_of(None).len(), 3);

        let mut p = json!({ "holders": [HOLDER] });
        call("pub.storage:releaseLocks", &mut p).unwrap();
        assert_eq!(p["count"], json!(3));
        assert!(locks_of(None).is_empty());
    }
}
