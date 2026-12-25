//! Port of `open-sse/rtk/filters/*.js` and `autodetect.js`: shorten the output
//! of common commands. Every filter takes and returns plain text.

use std::collections::HashMap;
use std::fmt::Write;
use vr_core::js::{self, *};
use vr_core::jsre;

pub const DETECT_WINDOW: usize = 1024;
const SMART_TRUNCATE_HEAD: usize = 120;
const SMART_TRUNCATE_TAIL: usize = 60;
const SMART_TRUNCATE_MIN_LINES: usize = 250;
const GROUP_ROWS_MAX: usize = 10;
const GROUPS_MAX: usize = 20;

pub type Filter = (&'static str, fn(&str) -> String);

/// `/\n+$/` removal.
fn trim_newlines(s: &str) -> &str {
    s.trim_end_matches('\n')
}
/// Insertion-ordered groups, as a JS `Map` of arrays.
#[derive(Default)]
struct Groups<T> {
    keys: Vec<String>,
    rows: HashMap<String, Vec<T>>,
}
impl<T> Groups<T> {
    fn push(&mut self, k: &str, v: T) {
        if !self.rows.contains_key(k) {
            self.keys.push(k.into());
        }
        self.rows.entry(k.into()).or_default().push(v);
    }
    fn sorted(&self) -> Vec<&String> {
        let mut k: Vec<&String> = self.keys.iter().collect();
        k.sort_by(|a, b| js::cmp(a, b));
        k
    }
}
/// `dir`, `basename` around the last separator.
fn split_path(p: &str, last: Option<usize>) -> (&str, &str) {
    match last {
        None => (".", p),
        Some(i) => (if i == 0 { "/" } else { &p[..i] }, &p[i + 1..]),
    }
}

fn build_output(input: &str) -> String {
    let (mut errors, mut warnings, mut deprecations, mut summary) = (vec![], vec![], vec![], Vec::<&str>::new());
    let (mut compiling, mut downloading, mut in_cargo) = (0, 0, false);
    for line in input.split('\n') {
        let t = trim(line);
        if in_cargo {
            if t.is_empty() {
                in_cargo = false;
                continue;
            }
            if jsre!(r"^\s*(-->|\||\d+\s*\||=)").test(line) {
                errors.push(line);
                continue;
            }
            in_cargo = false;
        }
        if t.is_empty() {
        } else if jsre!(r"^npm (ERR!|error)", "i").test(t) || jsre!(r"^yarn error", "i").test(t) {
            errors.push(line);
        } else if jsre!(r"^npm warn deprecated", "i").test(t) {
            deprecations.push(line);
        } else if jsre!(r"^npm warn", "i").test(t) || jsre!(r"^yarn warn", "i").test(t) {
            warnings.push(line);
        } else if jsre!(r"^error(\[|:)", "i").test(t) || t.starts_with("error -->") {
            errors.push(line);
            in_cargo = true;
        } else if jsre!(r"^warning(\[|:)", "i").test(t) || t.starts_with("warning -->") {
            warnings.push(line);
            in_cargo = true;
        } else if jsre!(r"^ERROR:|^\[ERROR\]|^BUILD FAILED", "i").test(t) {
            errors.push(line);
        } else if jsre!(r"^\[WARNING\]", "i").test(t) {
            warnings.push(line);
        } else if jsre!(r"^\s*Compiling\s+\S+", "i").test(t) {
            compiling += 1;
        } else if jsre!(r"^\s*Downloading\s+\S+", "i").test(t) || jsre!(r"^Fetching\s+", "i").test(t) {
            downloading += 1;
        } else if jsre!(r"^(added|removed|changed|audited|installed)\s+\d+\s+package", "i").test(t)
            || jsre!(r"^\s*Finished\s+", "i").test(t)
            || jsre!(r"^BUILD SUCCESS", "i").test(t)
            || jsre!(r"^\d+\s+(vulnerabilities|packages?|warnings?|errors?)", "i").test(t)
            || jsre!(r"^Successfully (installed|built)", "i").test(t)
            || jsre!(r"^To address .* issues", "i").test(t)
            || jsre!(r"^Run `npm (audit|fund)`", "i").test(t)
            || jsre!(r"packages are looking for funding", "i").test(t)
        {
            summary.push(line);
        }
    }
    let mut out = String::new();
    let mut rows = |list: &[&str], keep: usize, what: &str| {
        list.iter().take(keep).for_each(|l| _ = writeln!(out, "{l}"));
        if list.len() > keep {
            _ = writeln!(out, "... +{} more {what}", list.len() - keep);
        }
    };
    rows(&deprecations, 3, "deprecated packages");
    if compiling > 0 {
        rows(&[&format!("Compiled {compiling} packages")], 1, "");
    }
    if downloading > 0 {
        rows(&[&format!("Downloaded {downloading} packages")], 1, "");
    }
    rows(&errors, usize::MAX, "");
    rows(&warnings, 5, "warnings");
    if !summary.is_empty() {
        rows(&[&summary.join("\n")], 1, "");
    }
    let out = trim_newlines(&out);
    if out.is_empty() { input } else { out }.into()
}

const DEDUP_LINE_MAX: usize = 2000;
fn dedup_log(input: &str) -> String {
    let mut out: Vec<String> = vec![];
    let (mut prev, mut run, mut blank) = (None, 0, 0);
    let flush = |out: &mut Vec<String>, prev: Option<&str>, run: usize| {
        if prev.is_some() && run > 1 {
            out.push(format!("  ... ({} duplicate lines)", run - 1));
        }
    };
    for line in input.split('\n') {
        if trim(line).is_empty() {
            if blank < 1 {
                out.push(line.into());
            }
            blank += 1;
            flush(&mut out, prev, run);
            (prev, run) = (None, 0);
            continue;
        }
        blank = 0;
        if prev == Some(line) {
            run += 1;
            continue;
        }
        flush(&mut out, prev, run);
        out.push(line.into());
        (prev, run) = (Some(line), 1);
        if out.len() >= DEDUP_LINE_MAX {
            out.push(format!("... (truncated at {DEDUP_LINE_MAX} lines)"));
            return out.join("\n");
        }
    }
    flush(&mut out, prev, run);
    out.join("\n")
}

fn find(input: &str) -> String {
    let mut groups = Groups::default();
    let mut total = 0;
    for path in input.split('\n').filter(|l| !trim(l).is_empty()) {
        total += 1;
        let (dir, name) = split_path(path, path.rfind(['/', '\\']));
        groups.push(dir, name);
    }
    if total == 0 {
        return input.into();
    }
    let dirs = groups.sorted();
    let mut out = format!("{total} files in {} dirs:\n\n", dirs.len());
    for dir in dirs.iter().take(GROUPS_MAX) {
        let files = &groups.rows[*dir];
        _ = writeln!(out, "{}/  ({})", dir.replace('\\', "/"), files.len());
        files.iter().take(GROUP_ROWS_MAX).for_each(|f| _ = writeln!(out, "  {f}"));
        if files.len() > GROUP_ROWS_MAX {
            _ = writeln!(out, "  +{}", files.len() - GROUP_ROWS_MAX);
        }
    }
    if dirs.len() > GROUPS_MAX {
        _ = write!(out, "\n+{} more dirs\n", dirs.len() - GROUPS_MAX);
    }
    out
}

const GIT_DIFF_HUNK_MAX_LINES: usize = 100;
fn git_diff(diff: &str) -> String {
    let mut out: Vec<String> = vec![];
    let (mut file, mut added, mut removed) = (String::new(), 0, 0);
    let (mut in_hunk, mut shown, mut skipped, mut truncated) = (false, 0, 0, false);
    fn skip(out: &mut Vec<String>, skipped: &mut usize, truncated: &mut bool) {
        if *skipped > 0 {
            out.push(format!("  ... ({skipped} lines truncated)"));
            *truncated = true;
            *skipped = 0;
        }
    }
    let totals = |out: &mut Vec<String>, file: &str, added: usize, removed: usize| {
        if !file.is_empty() && (added > 0 || removed > 0) {
            out.push(format!("  +{added} -{removed}"));
        }
    };
    for line in diff.split('\n') {
        if line.starts_with("diff --git") {
            skip(&mut out, &mut skipped, &mut truncated);
            totals(&mut out, &file, added, removed);
            file = line.split_once(" b/").map_or("unknown", |(_, f)| f).into();
            out.push(format!("\n{file}"));
            (added, removed, in_hunk, shown) = (0, 0, false, 0);
        } else if line.starts_with("@@") {
            skip(&mut out, &mut skipped, &mut truncated);
            (in_hunk, shown) = (true, 0);
            out.push(format!("  {line}"));
        } else if in_hunk {
            let plus = line.starts_with('+') && !line.starts_with("+++");
            let minus = line.starts_with('-') && !line.starts_with("---");
            if plus || minus {
                added += plus as usize;
                removed += minus as usize;
                if shown < GIT_DIFF_HUNK_MAX_LINES {
                    out.push(format!("  {line}"));
                    shown += 1;
                } else {
                    skipped += 1;
                }
            } else if shown > 0 && shown < GIT_DIFF_HUNK_MAX_LINES && !line.starts_with('\\') {
                out.push(format!("  {line}"));
                shown += 1;
            }
        }
        if out.len() >= 500 {
            out.push("\n... (more changes truncated)".into());
            truncated = true;
            break;
        }
    }
    skip(&mut out, &mut skipped, &mut truncated);
    totals(&mut out, &file, added, removed);
    if truncated {
        out.push("[full diff: rtk git diff --no-compact]".into());
    }
    out.join("\n")
}

const GIT_LOG_MAX_LINES: usize = 200;
fn git_log(input: &str) -> String {
    let mut out: Vec<String> = vec![];
    let mut skipped = 0;
    let mut push = |l: String| if out.len() < GIT_LOG_MAX_LINES { out.push(l) } else { skipped += 1 };
    let (mut in_commit, mut subject) = (false, false);
    for raw in input.split('\n') {
        let line = trim_end(raw);
        let t = trim(line);
        if jsre!(r"^commit [0-9a-f]{7,40}$", "i").test(t) || jsre!(r"^[*|/\\ ]+commit [0-9a-f]{7,40}", "i").test(t) {
            (in_commit, subject) = (true, false);
            push(line.into());
        } else if in_commit {
            if jsre!(r"^[*|/\\ ]*(Author|Date):", "i").test(t) {
                push(t.into());
            } else if t.is_empty() {
            } else if !subject && jsre!(r"^[*|/\\ ]*    \S").test(line) {
                push(format!("  Subject: {t}"));
                subject = true;
            } else if jsre!(r"^\d+ file\w* changed").test(t) {
                push(format!("  {t}"));
            } else if t.starts_with("diff --git ") {
                push("  ... diff body omitted".into());
            }
        } else if let Some(m) = jsre!(r"^[*|/\\ ]+([0-9a-f]{7,40}\s+.+)", "i").exec(t) {
            push(m.get(t, 1).into());
        } else if !jsre!(r"^[0-9a-f]{7,40}\s+").test(t) && jsre!(r"^[*|/\\ ]+$").test(t) && t.contains(['*', '|', '/', '\\']) {
        } else {
            push(t.into());
        }
    }
    if skipped > 0 {
        out.push(format!("... ({skipped} more lines)"));
    }
    let result = out.join("\n");
    if result.is_empty() || len(&result) > len(input) { input.into() } else { result }
}

const STATUS_MAX_FILES: usize = 10;
fn git_status(input: &str) -> String {
    let lines: Vec<&str> = input.split('\n').collect();
    if lines.len() == 1 && trim(lines[0]).is_empty() {
        return "Clean working tree".into();
    }
    let mut branch = String::new();
    let (mut staged, mut modified, mut untracked, mut conflicts) = (vec![], vec![], vec![], 0);
    for raw in lines {
        if trim(raw).is_empty() {
            continue;
        }
        if let Some(m) = jsre!(r"^On branch (\S+)").exec(raw) {
            branch = m.get(raw, 1).into();
        } else if raw.starts_with("##") {
            branch = jsre!(r"^##\s*").replace(raw, "").into_owned();
        } else if jsre!(r"^[ MADRCU?!][ MADRCU?!] ").test(raw) {
            let (x, y, file) = (raw.as_bytes()[0], raw.as_bytes()[1], &raw[3..]);
            if x == b'?' && y == b'?' {
                untracked.push(file);
                continue;
            }
            if b"MADRC".contains(&x) {
                staged.push(file);
            } else if x == b'U' {
                conflicts += 1;
            }
            if y == b'M' || y == b'D' {
                modified.push(file);
            }
        } else if let Some(m) = jsre!(r"^\s*(modified|new file|deleted|renamed|both modified):\s+(.+)$").exec(raw) {
            let path = trim(m.get(raw, 2));
            match m.get(raw, 1) {
                "both modified" => conflicts += 1,
                "modified" | "deleted" => modified.push(path),
                _ => staged.push(path),
            }
        }
    }
    let mut out = String::new();
    if !branch.is_empty() {
        _ = writeln!(out, "* {branch}");
    }
    for (mark, name, files) in [("+", "Staged", &staged), ("~", "Modified", &modified), ("?", "Untracked", &untracked)] {
        if files.is_empty() {
            continue;
        }
        _ = writeln!(out, "{mark} {name}: {} files", files.len());
        files.iter().take(STATUS_MAX_FILES).for_each(|f| _ = writeln!(out, "   {f}"));
        if files.len() > STATUS_MAX_FILES {
            _ = writeln!(out, "   ... +{} more", files.len() - STATUS_MAX_FILES);
        }
    }
    if conflicts > 0 {
        _ = writeln!(out, "conflicts: {conflicts} files");
    } else if staged.is_empty() && modified.is_empty() && untracked.is_empty() {
        out.push_str("clean — nothing to commit\n");
    }
    trim_newlines(&out).into()
}

/// `file:line:rest`, only when `line` is a number.
fn grep_line(line: &str) -> Option<(&str, &str, &str)> {
    let (file, rest) = line.split_once(':')?;
    let (no, content) = rest.split_once(':')?;
    (!no.is_empty() && no.bytes().all(|b| b.is_ascii_digit())).then_some((file, no, content))
}
fn grep(input: &str) -> String {
    let mut groups = Groups::default();
    let mut total = 0;
    for (file, no, content) in input.split('\n').filter_map(grep_line) {
        total += 1;
        groups.push(file, (no, content));
    }
    if total == 0 {
        return input.into();
    }
    let files = groups.sorted();
    let mut out = format!("{total} matches in {}F:\n\n", files.len());
    for file in files {
        let rows = &groups.rows[file];
        _ = writeln!(out, "[file] {file} ({}):", rows.len());
        rows.iter().take(GROUP_ROWS_MAX).for_each(|(no, c)| _ = writeln!(out, "  {no:>4}: {}", trim(c)));
        if rows.len() > GROUP_ROWS_MAX {
            _ = writeln!(out, "  +{}", rows.len() - GROUP_ROWS_MAX);
        }
        out.push('\n');
    }
    out
}

const LS_NOISE: &[&str] = &[
    "node_modules", ".git", "target", "__pycache__", ".next", "dist", "build", ".cache", ".turbo", ".vercel", ".pytest_cache",
    ".mypy_cache", ".tox", ".venv", "venv", "env", "coverage", ".nyc_output", ".DS_Store", "Thumbs.db", ".idea", ".vscode", ".vs",
    "*.egg-info", ".eggs",
];
fn human_size(b: f64) -> String {
    if b >= 1_048_576.0 {
        format!("{}M", to_fixed(b / 1_048_576.0, 1))
    } else if b >= 1024.0 {
        format!("{}K", to_fixed(b / 1024.0, 1))
    } else {
        format!("{}B", num_to_string(b))
    }
}
fn ls(input: &str) -> String {
    let (mut dirs, mut files, mut by_ext) = (vec![], vec![], Vec::<(String, usize)>::new());
    for line in input.split('\n') {
        if line.is_empty() || line.starts_with("total ") {
            continue;
        }
        let date = jsre!(r"\s+(Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)\s+\d{1,2}\s+(\d{4}|\d{2}:\d{2})\s+");
        let Some(m) = date.exec(line) else { continue };
        let name = &line[m.end..];
        let before: Vec<&str> = line[..m.start].split(is_js_space).filter(|s| !s.is_empty()).collect();
        if before.len() < 4 || matches!(name, "." | "..") || LS_NOISE.contains(&name) {
            continue;
        }
        match before[0].as_bytes()[0] {
            b'd' => dirs.push(name),
            b'-' | b'l' => {
                let integer = |s: &&str| Some(str_to_number(s)).filter(|v| v.is_finite() && v.fract() == 0.0 && num_to_string(*v) == **s);
                let size = before.iter().rev().find_map(integer).unwrap_or(0.0);
                let ext = name.rfind('.').filter(|&i| i > 0).map_or("no ext", |i| &name[i..]);
                match by_ext.iter_mut().find(|(e, _)| e == ext) {
                    Some(e) => e.1 += 1,
                    None => by_ext.push((ext.into(), 1)),
                }
                files.push((name, human_size(size)));
            }
            _ => {}
        }
    }
    if dirs.is_empty() && files.is_empty() {
        return input.into();
    }
    let mut out = String::new();
    dirs.iter().for_each(|d| _ = writeln!(out, "{d}/"));
    files.iter().for_each(|(n, s)| _ = writeln!(out, "{n}  {s}"));
    _ = write!(out, "\nSummary: {} files, {} dirs", files.len(), dirs.len());
    if !by_ext.is_empty() {
        by_ext.sort_by_key(|(_, c)| std::cmp::Reverse(*c));
        let parts: Vec<String> = by_ext.iter().take(5).map(|(e, c)| format!("{c} {e}")).collect();
        _ = write!(out, " ({}", parts.join(", "));
        if by_ext.len() > 5 {
            _ = write!(out, ", +{} more", by_ext.len() - 5);
        }
        out.push(')');
    }
    out
}

fn head_tail(input: &str, note: &str) -> String {
    let lines: Vec<&str> = input.split('\n').collect();
    if lines.len() < SMART_TRUNCATE_MIN_LINES {
        return input.into();
    }
    let (head, rest) = lines.split_at(SMART_TRUNCATE_HEAD);
    let (cut, tail) = rest.split_at(rest.len() - SMART_TRUNCATE_TAIL);
    format!("{}\n... +{} lines truncated{note}\n{}", head.join("\n"), cut.len(), tail.join("\n"))
}
fn read_numbered(input: &str) -> String {
    head_tail(input, " (file continues)")
}
fn smart_truncate(input: &str) -> String {
    head_tail(input, "")
}

fn search_list(input: &str) -> String {
    let (header, rest) = input.split_once('\n').unwrap_or((input, ""));
    let mut groups = Groups::default();
    let mut total = 0;
    for p in rest.split('\n').filter_map(|l| trim(l).strip_prefix("- ")) {
        total += 1;
        let (dir, name) = split_path(p, p.rfind('/'));
        groups.push(dir, name);
    }
    if total == 0 {
        return input.into();
    }
    let dirs = groups.sorted();
    let mut out = format!("{header}\n{total} files in {} dirs:\n\n", dirs.len());
    for dir in dirs.iter().take(GROUPS_MAX) {
        let names = &groups.rows[*dir];
        _ = writeln!(out, "{dir}/ ({}):", names.len());
        names.iter().take(GROUP_ROWS_MAX).for_each(|n| _ = writeln!(out, "  {n}"));
        if names.len() > GROUP_ROWS_MAX {
            _ = writeln!(out, "  +{}", names.len() - GROUP_ROWS_MAX);
        }
        out.push('\n');
    }
    if dirs.len() > GROUPS_MAX {
        _ = writeln!(out, "+{} more dirs", dirs.len() - GROUPS_MAX);
    }
    trim_newlines(&out).into()
}

const TREE_MAX_LINES: usize = 200;
fn tree(input: &str) -> String {
    let mut lines: Vec<&str> = vec![];
    for line in input.split('\n') {
        if (line.contains("director") && line.contains("file")) || (lines.is_empty() && trim(line).is_empty()) {
            continue;
        }
        lines.push(line);
    }
    while lines.last().is_some_and(|l| trim(l).is_empty()) {
        lines.pop();
    }
    if lines.len() > TREE_MAX_LINES {
        return format!("{}\n... +{} more lines", lines[..TREE_MAX_LINES].join("\n"), lines.len() - TREE_MAX_LINES);
    }
    lines.join("\n")
}

pub static FILTERS: &[Filter] = &[
    ("git-log", git_log),
    ("git-diff", git_diff),
    ("git-status", git_status),
    ("build-output", build_output),
    ("grep", grep),
    ("find", find),
    ("tree", tree),
    ("ls", ls),
    ("search-list", search_list),
    ("read-numbered", read_numbered),
    ("dedup-log", dedup_log),
    ("smart-truncate", smart_truncate),
];
pub fn by_name(name: &str) -> Option<Filter> {
    FILTERS.iter().find(|f| f.0 == name).copied()
}

fn is_path_like(line: &str) -> bool {
    let t = trim(line);
    jsre!(r"^[A-Za-z]:[\\/]").test(t) || (!t.is_empty() && !t.contains(':') && (t.starts_with('.') || t.contains('/')))
}
/// `autoDetectFilter(text)`: picks a filter from the first 1024 characters.
pub fn auto_detect(text: &str) -> Option<Filter> {
    let head = js::head(text, DETECT_WINDOW);
    let head: &str = &head;
    let lines: Vec<&str> = head.split('\n').collect();
    let non_empty: Vec<&str> = lines.iter().copied().filter(|l| !trim(l).is_empty()).collect();
    let ratio = |hits: usize, of: usize| hits as f64 / of as f64;
    let name = if jsre!(r"^[*|/\\ ]*commit [0-9a-f]{7,40}$", "m").test(head) {
        "git-log"
    } else if jsre!(r"^diff --git |^@@ ", "m").test(head) {
        "git-diff"
    } else if jsre!(r"^On branch |^nothing to commit|^Changes (not |to be )|^Untracked files:", "m").test(head) {
        "git-status"
    } else if jsre!(r"^(npm (warn|error|ERR!)|yarn (warn|error)|\s*Compiling\s+\S+|\s*Downloading\s+\S+|added \d+ package|\[ERROR\]|BUILD (SUCCESS|FAILED)|\s*Finished\s+|Successfully (installed|built)|ERROR:)", "im").test(head) {
        "build-output"
    } else if non_empty.len() >= 3 && ratio(non_empty.iter().filter(|l| jsre!(r"^[ MADRCU?!][ MADRCU?!] \S", "m").test(l)).count(), non_empty.len()) >= 0.6 {
        "git-status"
    } else if non_empty.iter().take(5).any(|l| grep_line(l).is_some()) {
        "grep"
    } else if non_empty.len() >= 3 && non_empty.iter().all(|l| is_path_like(l)) {
        "find"
    } else if head.contains("├──") || head.contains("└──") || head.contains("│  ") {
        "tree"
    } else if jsre!(r"^total \d+$", "m").test(head) || jsre!(r"^[-dlbcps][rwx-]{9}", "m").match_all(head).len() >= 3 {
        "ls"
    } else if jsre!(r"^Result of search in '[^']*' \(total (\d+) files?\):").test(head) {
        "search-list"
    } else if lines.len() >= SMART_TRUNCATE_MIN_LINES && {
        let sample: Vec<&&str> = lines.iter().take(100).filter(|l| !l.is_empty()).collect();
        sample.len() >= 5 && ratio(sample.iter().filter(|l| jsre!(r"^\s*\d+\|").test(l)).count(), sample.len()) >= 0.7
    } {
        "read-numbered"
    } else if non_empty.len() >= 5 {
        "dedup-log"
    } else if text.split('\n').count() >= SMART_TRUNCATE_MIN_LINES {
        "smart-truncate"
    } else {
        return None;
    };
    by_name(name)
}
