//! Port of `src/lib/network/connectionProxy.js` and the reading side of
//! `open-sse/services/proxyPoolFitness.js`: which proxy a connection uses.

use crate::log;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;
use vr_store::{pools, Db, Result};

const LOAD_TTL_MS: i64 = 15_000;

#[derive(Default)]
struct State {
    /// Pool → (scope, unfit until)
    unfit: HashMap<String, Vec<(String, f64)>>,
    loaded: HashMap<String, i64>,
    legacy_checked: HashSet<String>,
    warned: bool,
    cursors: HashMap<String, usize>,
}
#[derive(Default)]
pub struct Proxies(Mutex<State>);

fn text(v: &Value) -> String {
    if v.is_null() { String::new() } else { js::trim(&js::to_string(v)).to_owned() }
}
/// `provider::*` for `provider::model`
fn wildcard(scope: &str) -> Option<String> {
    scope.find("::").map(|i| format!("{}::*", &scope[..i]))
}
fn ids(v: &Value) -> Vec<String> {
    v.arr().iter().map(js::to_string).collect()
}

impl Proxies {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Moves cooldowns still kept inside the pool row to their own table.
    fn migrate_legacy(&self, db: &Db, id: &str) -> Result<bool> {
        if self.lock().legacy_checked.contains(id) {
            return Ok(false);
        }
        let pool = pools::get(db, id)?.unwrap_or_default();
        let mut moved = false;
        for (scope, entry) in pool.g("fitness").as_object().into_iter().flatten() {
            if let Some(until) = entry.g("until").num() {
                pools::upsert_fitness(db, id, scope, until, entry.g("reason").s())?;
                moved = true;
            }
        }
        if moved {
            pools::update(db, id, &obj! { "fitness": js::empty() })?;
        }
        self.lock().legacy_checked.insert(id.to_owned());
        Ok(moved)
    }
    fn load(&self, db: &Db, id: &str) {
        let now = js::now_ms();
        if id.is_empty() || self.lock().loaded.get(id).copied().unwrap_or(0) > now - LOAD_TTL_MS {
            return;
        }
        let read = || -> Result<()> {
            let mut entries = pools::list_fitness(db, Some(id))?;
            if entries.is_empty() && self.migrate_legacy(db, id)? {
                entries = pools::list_fitness(db, Some(id))?;
            }
            let until = |e: &Value| e.g("until").num().unwrap_or(0.0);
            let (active, expired): (Vec<_>, Vec<_>) = entries.iter().partition(|e| until(e) > now as f64);
            {
                let mut s = self.lock();
                if active.is_empty() {
                    s.unfit.remove(id);
                } else {
                    s.unfit.insert(id.to_owned(), active.iter().map(|e| (e.g("scope").s().to_owned(), until(e))).collect());
                }
                s.loaded.insert(id.to_owned(), js::now_ms());
                s.warned = false;
            }
            for e in expired {
                pools::delete_fitness(db, id, e.g("scope").s())?;
            }
            Ok(())
        };
        if let Err(e) = read()
            && !std::mem::replace(&mut self.lock().warned, true)
        {
            log::err(&format!("[proxy-fitness] load failed; using the in-process cache: {e}"));
        }
    }
    fn is_fit(&self, id: &str, scope: Option<&str>) -> bool {
        let now = js::now_ms() as f64;
        let mut s = self.lock();
        let Some(entries) = s.unfit.get_mut(id) else { return true };
        let Some(scope) = scope else { return true };
        let wild = wildcard(scope);
        let hit = |key: &str| key == scope || wild.as_deref() == Some(key);
        entries.retain(|(key, until)| !hit(key) || *until > now);
        !entries.iter().any(|(key, _)| hit(key))
    }

    /// `clearPoolUnfit(poolId, scope)`
    pub fn forgive(&self, db: &Db, id: &str, scope: &str) -> Result<()> {
        pools::delete_fitness(db, id, scope)?;
        if let Some(entries) = self.lock().unfit.get_mut(id) {
            entries.retain(|(key, _)| key != scope);
        }
        Ok(())
    }
    /// `clearAllPoolUnfit(provider)`
    pub fn forgive_all(&self, db: &Db, provider: Option<&str>) -> Result<()> {
        pools::clear_fitness(db, provider)?;
        let mut s = self.lock();
        match provider.map(|p| format!("{p}::")) {
            None => s.unfit.clear(),
            Some(own) => s.unfit.values_mut().for_each(|all| all.retain(|(key, _)| !key.starts_with(&own))),
        }
        s.loaded.clear();
        Ok(())
    }
    /// `poolFitnessSnapshot()`: pool → scope → until when and why.
    pub fn unfit(&self, db: &Db) -> Result<Value> {
        let (all, now) = (pools::list_fitness(db, None)?, js::now_ms());
        let until = |e: &Value| e.g("until").num().unwrap_or(0.0);
        let (active, expired): (Vec<_>, Vec<_>) = all.iter().partition(|e| until(e) > now as f64);
        let (mut out, mut unfit) = (js::empty(), HashMap::<String, Vec<_>>::new());
        for e in active {
            let (id, scope) = (e.g("poolId").s(), e.g("scope").s());
            let mut own = js::or(out.g(id), &js::empty()).clone();
            own.set(scope, obj! { "until": e.g("until").clone(), "reason": e.g("reason").clone() });
            out.set(id, own);
            unfit.entry(id.to_owned()).or_default().push((scope.to_owned(), until(e)));
        }
        {
            let mut s = self.lock();
            s.loaded = unfit.keys().map(|id| (id.clone(), now)).collect();
            s.unfit = unfit;
        }
        if !expired.is_empty() {
            pools::delete_expired_fitness(db, now)?;
        }
        Ok(out)
    }

    /// `pickProxyPoolId(poolIds, strategy, providerId, targets, { scope, excludeIds })`
    pub fn pick(&self, pool_ids: &[String], strategy: &str, owner: &str, targets: &Value, scope: Option<&str>, exclude: &[String]) -> Option<String> {
        let targets: HashSet<String> = targets.arr().iter().map(text).filter(|t| !t.is_empty()).collect();
        let eligible: Vec<&String> = pool_ids
            .iter()
            .filter(|id| targets.is_empty() || targets.contains(*id))
            .filter(|id| !exclude.contains(id))
            .filter(|id| scope.is_none() || self.is_fit(id, scope))
            .collect();
        let first = eligible.first()?;
        match strategy.to_lowercase().as_str() {
            s @ ("round-robin" | "smart") => {
                let list = eligible.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(",");
                let mut state = self.lock();
                let next = state.cursors.entry(format!("{owner}:{s}:{list}")).or_default();
                let i = *next % eligible.len();
                *next = (i + 1) % eligible.len();
                Some(eligible[i].clone())
            }
            "random" => Some(eligible[(js::random() * eligible.len() as f64) as usize].clone()),
            _ => Some((*first).clone()),
        }
    }

    /// `resolveConnectionProxyConfig(providerSpecificData, connectionId, excludePoolIds)`
    pub fn resolve(&self, db: &Db, psd: &Value, connection: &str, exclude: &[String]) -> Value {
        let own = text(psd.g("proxyPoolId"));
        let own = if own == "__none__" { String::new() } else { own };
        let pool_ids = ids(psd.g("proxyPoolIds"));
        let strategy = psd.g("proxyRotationStrategy").nes().unwrap_or("none");
        let scope = psd.g("proxyPoolScope").nes();
        if scope.is_some() {
            pool_ids.iter().for_each(|id| self.load(db, id));
        }
        let keep = !own.is_empty() && pool_ids.contains(&own) && !exclude.contains(&own) && self.is_fit(&own, scope);
        let selected = if keep {
            own.clone()
        } else if !pool_ids.is_empty() {
            self.pick(&pool_ids, strategy, connection, psd.g("targetProxyPoolIds"), scope, exclude).unwrap_or_default()
        } else {
            own.clone()
        };
        let legacy = obj! {
            "connectionProxyEnabled": psd.g("connectionProxyEnabled") == &Value::Bool(true),
            "connectionProxyUrl": text(psd.g("connectionProxyUrl")),
            "connectionNoProxy": text(psd.g("connectionNoProxy")),
        };
        let mut strict = false;
        if !selected.is_empty() {
            let pool = match pools::get(db, &selected) {
                Ok(p) => p.unwrap_or_default(),
                Err(e) => {
                    log::err(&format!("[resolveConnectionProxyConfig] Failed to resolve proxy config: {e}"));
                    return obj! {
                        "source": "error", "proxyPoolId": Value::Null, "proxyPool": Value::Null,
                        "connectionProxyEnabled": false, "connectionProxyUrl": "", "connectionNoProxy": "",
                        "noFitPool": false, "strictProxy": false,
                    };
                }
            };
            let url = text(pool.g("proxyUrl"));
            strict = pool.g("strictProxy") == &Value::Bool(true);
            if pool.g("isActive") == &Value::Bool(true) && !url.is_empty() {
                let kind = pool.g("type").s().to_owned();
                let relay = matches!(kind.as_str(), "vercel" | "cloudflare" | "deno" | "netlify");
                let mut out = obj! {
                    "source": if relay { kind.as_str() } else { "pool" },
                    "proxyPoolId": selected,
                    "connectionProxyEnabled": !relay,
                    "connectionProxyUrl": if relay { "" } else { url.as_str() },
                    "connectionNoProxy": text(pool.g("noProxy")),
                    "strictProxy": strict,
                };
                if relay {
                    out.set("vercelRelayUrl", url);
                }
                out.set("proxyPool", pool);
                return out;
            }
        }
        let has_legacy = legacy.g("connectionProxyEnabled").t() && legacy.g("connectionProxyUrl").t();
        let id = if has_legacy { selected } else { own };
        js::spread(
            &obj! {
                "source": if has_legacy { "legacy" } else { "none" },
                "proxyPoolId": if id.is_empty() { Value::Null } else { id.into() },
                "proxyPool": Value::Null,
                "strictProxy": strict,
            },
            &legacy,
        )
    }
}

fn djb2(s: &str) -> String {
    let mut h: i32 = 5381;
    for u in s.encode_utf16() {
        // `(h << 5) + h + c` is computed as a double and then cut to 32 bits.
        h = ((h.wrapping_shl(5)) as i64 + h as i64 + u as i64) as i32;
    }
    js::base36((h as i64).unsigned_abs())
}

/// `getProxyHash(providerSpecificData)`: the circuit breaker's bucket.
pub fn hash(psd: &Value) -> String {
    let url = if psd.g("connectionProxyEnabled") == &Value::Bool(true) { text(psd.g("connectionProxyUrl")) } else { String::new() };
    if !url.is_empty() {
        return format!("proxy-{}", djb2(&url));
    }
    let id = text(psd.g("proxyPoolId"));
    let id = if id.is_empty() { text(psd.g("proxyPoolIds").at(0)) } else { id };
    if id.is_empty() { "direct".into() } else { format!("pool-{}", djb2(&id)) }
}
