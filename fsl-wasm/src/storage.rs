//! In-memory document storage for `pub.storage:*`.
//!
//! Replicates webMethods Integration Server's in-memory key-value stores. Stores are named
//! collections of Documents, indexed by string keys.
//!
//! Locks follow the service `Sandbox/testStorageLocks` run on a real server (2026-12-08, see
//! `output/testStorageLocks`): `lockMode` is `EXCLUSIVE` or `SHARE` (any case, empty means
//! `EXCLUSIVE`, `READ` is taken as `SHARE`), anything else fails with `[ISS.0086.9125]`.
//! A lock on a store is listed with `target` = the store name; a lock on an entry with `target` =
//! `<store>_<key>`, and it also adds a `SHARE` lock on the store unless the holder already has an
//! `EXCLUSIVE` lock on it. Unlocking an entry removes the entry lock and one such `SHARE` lock.
//! `releaseLocks` returns the number of locks it removed as a number. Nothing ever waits.
//! Not checked on the server: the `count` and `time` of a lock, the id format, the effect of
//! `put` and of `get` with a `lockMode` on locks, `unlock` of a store that also has entry locks.

use std::cell::RefCell;
use std::collections::HashMap;

use serde_json::{json, Value};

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

#[derive(Debug, Clone)]
struct Store {
    entries: HashMap<String, Value>,
    closed: bool,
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
    fn add_lock(&mut self, target: String, lock_type: &'static str) {
        self.lock_count += 1;
        self.locks.push(Lock {
            id: format!("{HOLDER}{:08x}", self.lock_count),
            target,
            lock_type,
            holder: HOLDER.to_string(),
            time: host::now_millis(),
        });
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
}

/// The lock type asked for by `lockMode` (also used by `get`).
fn lock_type_of(p: &Value) -> Result<&'static str, FlowError> {
    let mode = s(p, "lockMode");
    match mode.to_ascii_uppercase().as_str() {
        "" | EXCLUSIVE => Ok(EXCLUSIVE),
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

fn register_store(p: &mut Value) -> Res {
    let store_name = s(p, "storeName");
    if store_name.trim().is_empty() {
        return Err(FlowError::service("storeName is required"));
    }
    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        if let Some(store) = st.stores.get_mut(&store_name) {
            store.closed = false;
        } else {
            if st.stores.len() >= MAX_STORES {
                return Err(FlowError::service(format!(
                    "maximum number of stores ({MAX_STORES}) reached"
                )));
            }
            st.stores.insert(
                store_name,
                Store {
                    entries: HashMap::new(),
                    closed: false,
                },
            );
        }
        Ok(())
    })
}

fn put(p: &mut Value) -> Res {
    let store_name = s(p, "storeName");
    let key = s(p, "key");
    if store_name.trim().is_empty() {
        return Err(FlowError::service("storeName is required"));
    }
    if key.trim().is_empty() {
        return Err(FlowError::service("key is required"));
    }
    let value = p
        .get("value")
        .cloned()
        .unwrap_or(Value::Object(Default::default()));

    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        let store = st
            .stores
            .entry(store_name.clone())
            .or_insert_with(|| Store {
                entries: HashMap::new(),
                closed: false,
            });
        if store.closed {
            return Err(FlowError::service(format!(
                "Store '{store_name}' is closed"
            )));
        }
        if store.entries.len() >= MAX_KEYS_PER_STORE && !store.entries.contains_key(&key) {
            return Err(FlowError::service(format!(
                "Store '{store_name}' reached maximum keys limit ({MAX_KEYS_PER_STORE})"
            )));
        }
        store.entries.insert(key, value);
        Ok(())
    })
}

fn add(p: &mut Value) -> Res {
    let store_name = s(p, "storeName");
    let key = s(p, "key");
    if store_name.trim().is_empty() {
        return Err(FlowError::service("storeName is required"));
    }
    if key.trim().is_empty() {
        return Err(FlowError::service("key is required"));
    }
    let value = p
        .get("value")
        .cloned()
        .unwrap_or(Value::Object(Default::default()));

    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        let store = st
            .stores
            .entry(store_name.clone())
            .or_insert_with(|| Store {
                entries: HashMap::new(),
                closed: false,
            });
        if store.closed {
            return Err(FlowError::service(format!(
                "Store '{store_name}' is closed"
            )));
        }
        if store.entries.contains_key(&key) {
            out(p, "result", "false".to_string())?;
            out(
                p,
                "error",
                format!("Key '{key}' already exists in store '{store_name}'"),
            )?;
        } else {
            if store.entries.len() >= MAX_KEYS_PER_STORE {
                return Err(FlowError::service(format!(
                    "Store '{store_name}' reached maximum keys limit ({MAX_KEYS_PER_STORE})"
                )));
            }
            store.entries.insert(key, value);
            out(p, "result", "true".to_string())?;
        }
        Ok(())
    })
}

fn get(p: &mut Value) -> Res {
    let store_name = s(p, "storeName");
    let key = s(p, "key");
    if store_name.trim().is_empty() {
        return Err(FlowError::service("storeName is required"));
    }
    if key.trim().is_empty() {
        return Err(FlowError::service("key is required"));
    }
    lock_type_of(p)?;

    STATE.with(|cell| {
        let st = cell.borrow();
        if let Some(store) = st.stores.get(&store_name) {
            if store.closed {
                return Err(FlowError::service(format!(
                    "Store '{store_name}' is closed"
                )));
            }
            if let Some(val) = store.entries.get(&key) {
                set(p, "value", val.clone())?;
            } else {
                set(p, "value", Value::Null)?;
            }
        } else {
            set(p, "value", Value::Null)?;
        }
        Ok(())
    })
}

fn remove(p: &mut Value) -> Res {
    let store_name = s(p, "storeName");
    let key = s(p, "key");
    if store_name.trim().is_empty() {
        return Err(FlowError::service("storeName is required"));
    }
    if key.trim().is_empty() {
        return Err(FlowError::service("key is required"));
    }

    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        if let Some(store) = st.stores.get_mut(&store_name) {
            if store.closed {
                return Err(FlowError::service(format!(
                    "Store '{store_name}' is closed"
                )));
            }
            let removed = store.entries.remove(&key).is_some();
            out(
                p,
                "result",
                if removed {
                    "true".to_string()
                } else {
                    "false".to_string()
                },
            )?;
        } else {
            out(p, "result", "false".to_string())?;
        }
        Ok(())
    })
}

fn keys(p: &mut Value) -> Res {
    let store_name = s(p, "storeName");
    if store_name.trim().is_empty() {
        return Err(FlowError::service("storeName is required"));
    }

    STATE.with(|cell| {
        let st = cell.borrow();
        if let Some(store) = st.stores.get(&store_name) {
            if store.closed {
                return Err(FlowError::service(format!(
                    "Store '{store_name}' is closed"
                )));
            }
            let mut k_list: Vec<String> = store.entries.keys().cloned().collect();
            k_list.sort();
            let arr: Vec<Value> = k_list.into_iter().map(Value::String).collect();
            set(p, "keys", Value::Array(arr))?;
        } else {
            set(p, "keys", Value::Array(vec![]))?;
        }
        Ok(())
    })
}

fn delete_store(p: &mut Value) -> Res {
    let store_name = s(p, "storeName");
    if store_name.trim().is_empty() {
        return Err(FlowError::service("storeName is required"));
    }

    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        let count = if let Some(store) = st.stores.remove(&store_name) {
            store.entries.len()
        } else {
            0
        };
        let entry_prefix = format!("{store_name}_");
        st.locks
            .retain(|l| l.target != store_name && !l.target.starts_with(&entry_prefix));
        out(p, "count", count.to_string())?;
        Ok(())
    })
}

fn close_store(p: &mut Value) -> Res {
    let store_name = s(p, "storeName");
    if store_name.trim().is_empty() {
        return Err(FlowError::service("storeName is required"));
    }

    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        if let Some(store) = st.stores.get_mut(&store_name) {
            store.closed = true;
        }
        Ok(())
    })
}

fn lock(p: &mut Value) -> Res {
    let store_name = s(p, "storeName");
    let key = s(p, "key");
    let lock_type = lock_type_of(p)?;
    if store_name.trim().is_empty() {
        return Err(FlowError::service("storeName is required"));
    }

    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        if key.is_empty() {
            st.add_lock(store_name, lock_type);
        } else {
            let owns_store = st
                .locks
                .iter()
                .any(|l| l.target == store_name && l.lock_type == EXCLUSIVE);
            st.add_lock(format!("{store_name}_{key}"), lock_type);
            if !owns_store {
                st.add_lock(store_name, SHARE);
            }
        }
        Ok(())
    })
}

fn unlock(p: &mut Value) -> Res {
    let store_name = s(p, "storeName");
    let key = s(p, "key");
    if store_name.trim().is_empty() {
        return Err(FlowError::service("storeName is required"));
    }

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
        let locks: Vec<Value> = st
            .locks
            .iter()
            .filter(|l| {
                (holder_filter.is_empty() || l.holder == holder_filter)
                    && (target_filter.is_empty() || l.target == target_filter)
            })
            .map(|l| {
                json!({
                    "id": l.id,
                    "target": l.target,
                    "holder": l.holder,
                    "type": l.lock_type,
                    "count": "1",
                    "time": l.time.to_string(),
                })
            })
            .collect();

        set(p, "locks", Value::Array(locks))?;
        Ok(())
    })
}

fn release_locks(p: &mut Value) -> Res {
    let holders: Vec<String> = list(p, "holders")
        .iter()
        .filter_map(|v| v.as_str())
        .map(String::from)
        .collect();

    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        let initial_count = st.locks.len();
        if holders.is_empty() {
            st.locks.clear();
        } else {
            st.locks.retain(|l| !holders.contains(&l.holder));
        }
        let released = initial_count - st.locks.len();
        set(p, "count", json!(released))?;
        Ok(())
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

        // 4. add existing (fails)
        let mut p = json!({
            "storeName": "orders",
            "key": "ord-100",
            "value": { "item": "phone" }
        });
        call("pub.storage:add", &mut p).unwrap();
        assert_eq!(p["result"], "false");
        assert!(p["error"].as_str().unwrap().contains("already exists"));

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

    fn locks_of(target: Option<&str>) -> Vec<Value> {
        let mut p = match target {
            Some(t) => json!({ "target": t }),
            None => json!({}),
        };
        call("pub.storage:listLocks", &mut p).unwrap();
        p["locks"].as_array().unwrap().clone()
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
    fn lock_mode_values_and_error() {
        reset_all();

        for (mode, expected) in [
            ("", "EXCLUSIVE"),
            ("Exclusive", "EXCLUSIVE"),
            ("share", "SHARE"),
            ("Read", "SHARE"),
        ] {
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

        let mut p = json!({ "holders": [HOLDER] });
        call("pub.storage:releaseLocks", &mut p).unwrap();
        assert_eq!(p["count"], json!(4));
        assert!(locks_of(None).is_empty());
    }
}
