//! `replay --scenario <steps.jsonl> <base.sqlite>`: repeats a sequence of database
//! operations recorded by `scenario.mjs` and compares results and table contents.

use crate::{canon, first_diff, Args};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use vr_core::js::{self, *};
use vr_store::*;

type Out = Result<Value>;

fn opt_s(v: &Value) -> Option<&str> {
    v.nes()
}
fn opt_b(v: &Value) -> Option<bool> {
    v.as_bool()
}
fn some(v: Option<Value>) -> Value {
    v.unwrap_or(Value::Null)
}
fn done<T>(r: Result<T>) -> Out {
    r.map(|_| Value::Null)
}

fn step(db: &Db, op: &str, a: &Args) -> Out {
    let v = a.v(0);
    match op {
        "conn.create" => connections::create(db, v),
        "conn.update" => connections::update(db, a.s(0), a.v(1)).map(some),
        "conn.list" => connections::list(db, opt_s(v.g("provider")), opt_b(v.g("isActive"))).map(Value::Array),
        "conn.get" => connections::get(db, a.s(0)).map(some),
        "conn.delete" => connections::delete(db, a.s(0)).map(Value::from),
        "conn.bulk" => connections::create_bulk(db, v.arr()).map(Value::Array),
        "node.create" => nodes::create(db, v),
        "node.update" => nodes::update(db, a.s(0), a.v(1)).map(some),
        "node.list" => nodes::list(db, opt_s(v.g("type"))).map(Value::Array),
        "node.delete" => nodes::delete(db, a.s(0)).map(some),
        "pool.create" => pools::create(db, v),
        "pool.update" => pools::update(db, a.s(0), a.v(1)).map(some),
        "pool.list" => pools::list(db, opt_b(v.g("isActive")), opt_s(v.g("testStatus"))).map(Value::Array),
        "pool.delete" => pools::delete(db, a.s(0)).map(some),
        "fit.put" => done(pools::upsert_fitness(db, a.s(0), a.s(1), a.n(2), a.s(3))),
        "fit.list" => pools::list_fitness(db, opt_s(v)).map(Value::Array),
        "fit.expire" => done(pools::delete_expired_fitness(db, a.n(0) as i64)),
        "fit.clear" => done(pools::clear_fitness(db, opt_s(v))),
        "key.add" => keys::create(db, v, a.s(1), a.s(2)),
        "key.update" => keys::update(db, a.s(0), a.v(1)).map(some),
        "key.validate" => keys::validate(db, a.s(0)).map(some),
        "key.list" => keys::list(db).map(Value::Array),
        "key.delete" => keys::delete(db, a.s(0)).map(Value::from),
        "combo.create" => combos::create(db, v),
        "combo.update" => combos::update(db, a.s(0), a.v(1)).map(some),
        "combo.byName" => combos::by_name(db, a.s(0)).map(some),
        "combo.list" => combos::list(db).map(Value::Array),
        "combo.delete" => combos::delete(db, a.s(0)).map(Value::from),
        "alias.set" => done(models::set_alias(db, a.s(0), a.v(1))),
        "alias.delete" => done(models::delete_alias(db, a.s(0))),
        "alias.all" => models::aliases(db),
        "custom.add" => models::add_custom(db, v).map(Value::from),
        "custom.bulk" => models::add_custom_bulk(db, v.arr()).map(Value::from),
        "custom.delete" => done(models::delete_custom(db, v)),
        "custom.all" => models::custom(db).map(Value::Array),
        "disabled.add" => done(models::disable(db, a.s(0), a.v(1).arr())),
        "disabled.remove" => done(models::enable(db, a.s(0), a.v(1).arr())),
        "disabled.all" => models::disabled(db),
        "settings.update" => settings::update(db, v),
        "settings.get" => settings::get(db).map(|s| (*s).clone()),
        "price.update" => pricing::update(db, v),
        "price.reset" => pricing::reset(db, a.s(0), a.s(1)),
        "price.get" => pricing::for_model(db, a.s(0), a.s(1)).map(some),
        "usage.save" => {
            let mut e = v.clone();
            usage::save(db, &mut e)?;
            Ok(e)
        }
        "usage.history" => usage::history(db, v).map(Value::Array),
        "usage.stats" => {
            usage::stats(db, a.s(0), &obj! { "byModel": js::empty(), "byAccount": js::empty() }, "")
        }
        "usage.chart" => usage::chart(db, a.s(0)).map(Value::Array),
        "usage.logs" => usage::log_lines(db, a.n(0) as i64).map(|l| l.into_iter().map(Value::from).collect()),
        "detail.write" => {
            let c = details::config(db);
            if c.enabled {
                let list: Vec<Value> = v.arr().iter().map(|d| details::record(d, c.max_json)).collect();
                details::write(db, &list, c.max_records)?;
            }
            Ok(Value::Null)
        }
        "detail.list" => details::list(db, v),
        "detail.get" => details::get(db, a.s(0)).map(some),
        "detail.providers" => details::providers(db).map(Value::Array),
        "cached.save" => done(models::save_cached(db, v.arr())),
        "cached.all" => Ok(Value::Array(models::cached(db))),
        _ => Err(format!("no such step: {op}")),
    }
}

use vr_core::obj;

fn dump(db: &Db, tables: &Value) -> Out {
    let mut out = js::empty();
    for t in tables.as_object().into_iter().flatten().map(|(k, _)| k) {
        out.set(t, Value::Array(db.read(|c| c.all(&format!("SELECT * FROM {t} ORDER BY rowid"), &[]))?));
    }
    Ok(out)
}

pub fn run(steps: &str, base: &str) -> i32 {
    let db = Db::open(base.as_ref()).expect("database");
    let mut stats: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut shown = 0;
    for (i, line) in std::fs::read_to_string(steps).expect("steps").lines().enumerate() {
        let s = js::parse(line).unwrap();
        js::fixed::SHIFT.store(s.g("now").as_i64().unwrap() - js::fixed::NOW_MS, Ordering::Relaxed);
        js::fixed::number_uuids(s.g("ids").as_i64().unwrap());
        let op = s.g("op").s();
        let got = step(&db, op, &Args(s.g("args").arr().to_vec()));
        let mut problem = match (&got, s.opt("error")) {
            (Err(_), Some(_)) => None,
            (Err(e), None) => Some(format!("rust failed: {e}")),
            (Ok(_), Some(e)) => Some(format!("node failed: {}", e.s())),
            (Ok(v), None) => {
                let (want, got) = (canon(s.g("result")), canon(v));
                (js::stringify(&want) != js::stringify(&got)).then(|| first_diff(&want, &got, "$"))
            }
        };
        if let (None, Some(want)) = (&problem, s.opt("dump")) {
            let (want, got) = (canon(want), canon(&dump(&db, want).expect("dump")));
            if js::stringify(&want) != js::stringify(&got) {
                problem = Some(format!("tables {}", first_diff(&want, &got, "$")));
            }
        }
        let st = stats.entry(op.to_string()).or_default();
        match problem {
            None => st.0 += 1,
            Some(p) => {
                st.1 += 1;
                shown += 1;
                if shown <= 12 {
                    println!("✗ step {i} {op}: {p}\n      args {}", js::head(&js::stringify(s.g("args")), 400));
                }
            }
        }
    }
    let (ok, bad) = stats.values().fold((0, 0), |t, s| (t.0 + s.0, t.1 + s.1));
    println!("{} operations, {ok} equal, {bad} different", stats.len());
    (bad > 0) as i32
}
