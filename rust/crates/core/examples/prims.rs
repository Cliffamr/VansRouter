//! Compares the JS helpers with values printed by Node (see scripts/check-prims.sh).
use vr_core::js::{self, *};
use vr_core::re::JsRegex;
fn show(f: Option<f64>) -> String {
    f.map_or("NaN".into(), js::num_to_string)
}
fn main() {
    let text = std::io::read_to_string(std::io::stdin()).unwrap();
    let v = js::parse(&text).unwrap();
    let (mut ok, mut bad) = (0, 0);
    let mut eq = |what: &str, input: &str, got: String, want: &str| {
        if got == want { ok += 1 } else { bad += 1; println!("DIFF {what} {input:?}: rust {got:?} node {want:?}") }
    };
    for r in v.g("str").arr() {
        let s = r.g("s").s();
        eq("len", s, js::len(s).to_string(), &js::to_string(r.g("len")));
        eq("trim", s, js::trim(s).into(), r.g("trim").s());
        eq("Number", s, js::num_to_string(js::str_to_number(s)), r.g("num").s());
        eq("parseInt", s, show(js::parse_int(s)), r.g("int").s());
        eq("parseFloat", s, show(js::parse_float(s)), r.g("flt").s());
        eq("slice1", s, js::slice(s, 1, None), r.g("s1").s());
        eq("slice02", s, js::slice(s, 0, Some(2)), r.g("s0_2").s());
        eq("slice-2", s, js::slice(s, -2, None), r.g("sm2").s());
        eq("slice13", s, js::slice(s, 1, Some(3)), r.g("s1_3").s());
        eq("quote", s, js::quote(s), r.g("q").s());
        if r.g("enc").s() != "ERR" { eq("encodeURIComponent", s, js::encode_uri_component(s), r.g("enc").s()); }
    }
    for r in v.g("num").arr() {
        let s = r.g("n").s();
        let f = js::str_to_number(s);
        eq("stringify", s, js::stringify(&js::n(f)), r.g("j").s());
        eq("round", s, js::num_to_string(js::round(f)), r.g("r").s());
        for (d, k) in [(0, "f0"), (1, "f1"), (2, "f2"), (6, "f6")] { eq(k, s, js::to_fixed(f, d), r.g(k).s()); }
    }
    for r in v.g("date").arr() {
        let s = r.g("d").s();
        eq("Date.parse", s, js::date_parse(s).map_or("NaN".into(), |t| t.to_string()), r.g("t").s());
    }
    for r in v.g("json").arr() {
        let s = r.g("j").s();
        eq("json", s, js::parse(s).map_or("ERR".into(), |v| js::stringify(&v)), r.g("r").s());
        eq("pretty", s, js::parse(s).map_or("ERR".into(), |v| js::stringify_pretty(&v)), r.g("p").s());
    }
    for r in v.g("b64").arr() {
        eq("b64", r.g("s").s(), js::b64_decode(r.g("s").s()).iter().map(|b| format!("{b:02x}")).collect(), r.g("h").s());
    }
    for r in v.g("re").arr() {
        let (p, t) = (r.g("p").s(), r.g("t").s());
        let re = JsRegex::new(p, r.g("f").s());
        let all: Vec<Value> = re.match_all(t).iter().map(|m| Value::from((0..m.groups.len()).map(|i| m.opt(t, i).map_or(Value::Null, Value::from)).collect::<Vec<_>>())).collect();
        eq("matchAll", p, js::stringify(&Value::from(all)), &js::stringify(r.g("all")));
        eq("replaceAll", p, re.replace_all(t, "<$1$&$$>").into(), r.g("rep").s());
        eq("replace", p, re.replace(t, "[$&]").into(), r.g("rep1").s());
    }
    println!("{ok} equal, {bad} different");
    std::process::exit((bad > 0) as i32);
}
