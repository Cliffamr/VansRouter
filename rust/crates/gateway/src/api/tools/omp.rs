//! Oh My Pi: a YAML file with providers, and a database with their keys.

use super::{applied, at_home, complain, is_installed, key_for, make_room, missing, remove, success, text_of, with_v1, write, Said};
use crate::api::{text, Ask};
use vr_core::js::{self, J};
use vr_core::{jsre, obj};
use vr_store::foreign;

const FILE: &str = ".omp/agent/models.yml";
const KEYS: &str = ".omp/agent/agent.db";

/// The providers without this gateway.
fn without(yaml: &str) -> String {
    jsre!(r"\s*9router:[\s\S]*?(?=\n[ \t]{0,2}\w+:|$)", "g").replace_all(yaml, "").into_owned()
}
pub fn show(_: &Ask) -> Said {
    let (file, keys) = (at_home(FILE)?, at_home(KEYS)?);
    if !is_installed("omp", &[&keys, &file]) {
        return Ok(missing("config", "Oh My Pi is not installed"));
    }
    let yaml = text_of(&file).unwrap_or_default();
    let is_set = yaml.contains("9router:") || yaml.contains("localhost:20128");
    Ok(obj! { "installed": true, "has9Router": is_set, "configPath": super::show(&file) })
}
pub fn apply(ask: &Ask) -> Said {
    let sent = &ask.body;
    if !sent.g("baseUrl").t() {
        return complain("baseUrl is required");
    }
    let base = text(sent, "baseUrl")?;
    let key = key_for(ask, sent.g("apiKey"))?;
    let own = format!(
        "  9router:\n    baseUrl: {}\n    apiKey: {key}\n    api: openai-completions\n    authHeader: true\n    disableStrictTools: true\n    discovery:\n      type: proxy",
        with_v1(base)
    );
    let file = at_home(FILE)?;
    let yaml = without(&text_of(&file).unwrap_or_default());
    let rest = js::trim(&yaml);
    let yaml = if rest.is_empty() {
        format!("providers:\n{own}\n")
    } else if yaml.contains("providers:") {
        jsre!("providers:").replace(&yaml, &format!("providers:\n{own}")).into_owned()
    } else {
        format!("{rest}\n\nproviders:\n{own}\n")
    };
    make_room(&file)?;
    write(&file, &yaml)?;
    // Without its database it asks for the key itself.
    let _ = foreign::remember_key(&at_home(KEYS)?, "9router", &obj! { "apiKey": key, "baseUrl": base });
    Ok(applied("Oh My Pi settings applied! Run 'omp' and all 9Router models appear under 9router in /model.", "configPath", &file))
}
pub fn reset(_: &Ask) -> Said {
    let file = at_home(FILE)?;
    let yaml = without(&text_of(&file).unwrap_or_default());
    if js::trim(&yaml) == "providers:" { remove(&file)? } else { write(&file, &yaml)? }
    Ok(success("9Router removed from Oh My Pi"))
}
