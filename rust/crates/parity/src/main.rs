//! `replay <golden.jsonl> [filter] [--show N]`: run recorded JS calls in Rust
//! and compare results and argument mutations byte for byte.
//! `replay --ids`: list the functions covered here (input for golden.mjs).

mod scenario;
mod table;

use std::collections::BTreeMap;
use std::io::BufRead;
use std::panic::{catch_unwind, AssertUnwindSafe};
use vr_core::js::{self, *};

pub struct Args(pub Vec<Value>);
fn undef(v: &Value) -> bool {
    v.has("$u")
}
impl Args {
    pub fn opt(&self, i: usize) -> Option<&Value> {
        self.0.get(i).filter(|v| !undef(v))
    }
    pub fn v(&self, i: usize) -> &Value {
        self.opt(i).unwrap_or(&NULL)
    }
    pub fn s(&self, i: usize) -> &str {
        self.v(i).s()
    }
    pub fn n(&self, i: usize) -> f64 {
        opt_to_number(self.opt(i))
    }
    pub fn m(&mut self, i: usize) -> &mut Value {
        while self.0.len() <= i {
            self.0.push(json!({ "$u": 1 }));
        }
        &mut self.0[i]
    }
    /// Apply an in-place function to a copy and return the copy.
    pub fn with(&self, i: usize, f: impl FnOnce(&mut Value)) -> Value {
        let mut v = self.v(i).clone();
        f(&mut v);
        v
    }
}

/// `undefined`, `NaN` and `null` print the same once they are JSON.
fn canon(v: &Value) -> Value {
    match v {
        _ if undef(v) || v.has("$num") => Value::Null,
        Value::Array(a) => Value::Array(a.iter().map(canon).collect()),
        Value::Object(m) => Value::Object(m.iter().filter(|(_, x)| !undef(x)).map(|(k, x)| (k.clone(), canon(x))).collect()),
        _ => v.clone(),
    }
}
fn first_diff(a: &Value, b: &Value, path: &str) -> String {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for (k, v) in x {
                match y.get(k) {
                    None => return format!("{path}.{k}: only in node = {}", cut(v)),
                    Some(w) if v != w => return first_diff(v, w, &format!("{path}.{k}")),
                    _ => {}
                }
            }
            if let Some((k, v)) = y.iter().find(|(k, _)| !x.contains_key(*k)) {
                return format!("{path}.{k}: only in rust = {}", cut(v));
            }
            for (k, v) in x {
                if js::stringify(v) != js::stringify(&y[k]) {
                    return first_diff(v, &y[k], &format!("{path}.{k}"));
                }
            }
            format!("{path}: key order node [{}] rust [{}]", x.keys().cloned().collect::<Vec<_>>().join(","), y.keys().cloned().collect::<Vec<_>>().join(","))
        }
        (Value::Array(x), Value::Array(y)) => {
            for (i, (v, w)) in x.iter().zip(y).enumerate() {
                if js::stringify(v) != js::stringify(w) {
                    return first_diff(v, w, &format!("{path}[{i}]"));
                }
            }
            format!("{path}: length node {} rust {}", x.len(), y.len())
        }
        (Value::String(x), Value::String(y)) if x.len() + y.len() > 300 => {
            // Show the place where two long texts part.
            let same = x.char_indices().zip(y.chars()).find(|((_, c), d)| c != d).map_or(x.len().min(y.len()), |((i, _), _)| i);
            let from = (0..=same.saturating_sub(90)).rev().find(|i| x.is_char_boundary(*i)).unwrap_or(0);
            format!("{path} at {same}: node …{} rust …{}", cut(&x[from..].into()), cut(&y[from..].into()))
        }
        _ => format!("{path}: node {} rust {}", cut(a), cut(b)),
    }
}
fn cut(v: &Value) -> String {
    let s = js::stringify(v);
    if s.len() > 220 { format!("{}…", js::head(&s, 220)) } else { s }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let ids: BTreeMap<String, table::Call> = table::TABLE.iter().map(|(id, f)| (if id.starts_with("src/") { id.to_string() } else { format!("open-sse/{id}") }, *f)).collect();
    if args.first().map(String::as_str) == Some("--ids") {
        ids.keys().for_each(|k| println!("{k}"));
        return;
    }
    if args.first().map(String::as_str) == Some("--scenario") {
        js::fixed::enable();
        std::process::exit(scenario::run(&args[1], &args[2]));
    }
    let show: usize = args.iter().position(|a| a == "--show").and_then(|i| args.get(i + 1)?.parse().ok()).unwrap_or(2);
    let filter = args.get(1).filter(|a| !a.starts_with("--")).cloned().unwrap_or_default();
    js::fixed::enable();
    static AT: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    std::panic::set_hook(Box::new(|i| *AT.lock().unwrap() = i.location().map(|l| l.to_string()).unwrap_or_default()));
    let file = std::fs::File::open(&args[0]).expect("golden file");
    let mut stats: BTreeMap<String, (usize, usize, Vec<String>)> = BTreeMap::new();
    for line in std::io::BufReader::with_capacity(1 << 20, file).lines() {
        let rec = js::parse(&line.unwrap()).unwrap();
        let id = rec.g("f").s();
        if !id.contains(&filter) {
            continue;
        }
        let Some(f) = ids.get(id) else { continue };
        let input = rec.g("a").arr();
        let mut a = Args(input.to_vec());
        let out = catch_unwind(AssertUnwindSafe(|| f(&mut a)));
        if out.as_ref().is_ok_and(|v| v.has("$unsupported")) {
            continue; // served by Node
        }
        let st = stats.entry(id.to_string()).or_default();
        let mut problem = None;
        match (&out, rec.opt("e")) {
            (Err(p), _) => {
                let msg = p.downcast_ref::<String>().cloned().or(p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
                problem = Some(format!("PANIC {msg} at {}", AT.lock().unwrap()));
            }
            (Ok(v), Some(e)) if v.g("$err") != e.g("message") => problem = Some(format!("node threw {} rust returned {}", cut(e), cut(v))),
            (Ok(_), Some(_)) => {}
            (Ok(v), None) => {
                let (want, got) = (canon(rec.g("r")), canon(v));
                if js::stringify(&want) != js::stringify(&got) {
                    problem = Some(format!("result {}", first_diff(&want, &got, "$")));
                }
            }
        }
        if problem.is_none() {
            for (i, orig) in input.iter().enumerate() {
                let want = canon(rec.g("m").arr().iter().find(|m| m.at(0).num() == Some(i as f64)).map_or(orig, |m| m.at(1)));
                if a.0[i].has("$skip") {
                    continue;
                }
                let got = canon(&a.0[i]);
                if js::stringify(&want) != js::stringify(&got) {
                    problem = Some(format!("arg{i} {}", first_diff(&want, &got, "$")));
                    break;
                }
            }
        }
        match problem {
            None => st.0 += 1,
            Some(p) => {
                st.1 += 1;
                if st.2.len() < show {
                    st.2.push(format!("{p}\n        args {}", js::head(&js::stringify(rec.g("a")), 600)));
                }
            }
        }
    }
    let (mut ok, mut bad) = (0, 0);
    for (id, (o, b, notes)) in &stats {
        ok += o;
        bad += b;
        if *b > 0 {
            println!("✗ {id}: {o} equal, {b} different");
            notes.iter().for_each(|n| println!("      {n}"));
        }
    }
    let silent: Vec<_> = ids.keys().filter(|k| k.contains(&filter) && !stats.contains_key(*k)).collect();
    if !silent.is_empty() && silent.len() < ids.len() / 3 {
        println!("no recorded calls: {}", silent.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "));
    }
    println!("{} functions, {ok} equal, {bad} different", stats.len());
    std::process::exit((bad > 0) as i32);
}
