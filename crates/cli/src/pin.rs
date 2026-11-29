use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use toml_edit::{Document, DocumentMut, Item, TableLike};

use crate::args::Flags;
use crate::kit;

pub const KIT_URL: &str = "https://github.com/arnav-hiwarkar/plugins-craft-extensions";
const SECTIONS: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];
const SKIPPED: [&str; 3] = ["target", ".git", "node_modules"];
const COMMIT: &str = "a full 40-character lowercase hex commit";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pin {
    pub url: String,
    pub rev: String,
}

pub fn run_check(roots: &[PathBuf]) -> crate::Result<()> {
    let pin = check(roots)?;
    println!("pinned to {} at {}", pin.url, pin.rev);
    Ok(())
}

pub(crate) fn run_bump(flags: &Flags, rev: &str) -> crate::Result<()> {
    let root = &flags.directory;
    if is_commit(rev) {
        kit::require_published(flags, rev)?;
    }
    for manifest in bump(root, rev)? {
        println!("rewrote {}", manifest.display());
    }
    for (lock, name) in stale_locks(root, rev)? {
        let dir = lock.parent().unwrap_or(root);
        println!("{}: run `cargo update -p {name} --precise {rev}` in {}", lock.display(), dir.display());
    }
    Ok(())
}

pub fn pins(root: &Path) -> Result<Vec<(PathBuf, Pin)>, String> {
    let (manifests, locks) = files(root)?;
    let mut found = Vec::new();
    let mut problems = Vec::new();
    for path in &manifests {
        let doc = match read(path)?.parse::<DocumentMut>() {
            Ok(doc) => doc,
            Err(error) => {
                problems.push(unreadable(path, &error));
                continue;
            }
        };
        each_kit_dep(doc.as_table(), &mut |name, dep| match manifest_pin(name, dep) {
            Ok(Some(pin)) => found.push((path.clone(), pin)),
            Ok(None) => {}
            Err(problem) => problems.push(format!("{}: {problem}", path.display())),
        });
    }
    for path in &locks {
        for (name, source) in locked_kit(&parse(path)?) {
            match lock_pin(&name, &source) {
                Ok(pin) => found.push((path.clone(), pin)),
                Err(problem) => problems.push(format!("{}: {problem}", path.display())),
            }
        }
    }
    if problems.is_empty() { Ok(found) } else { Err(problems.join("\n")) }
}

pub fn check(roots: &[PathBuf]) -> Result<Pin, String> {
    let mut found = Vec::new();
    let mut problems = Vec::new();
    for root in roots {
        match pins(root) {
            Ok(pins) => found.extend(pins),
            Err(problem) => problems.push(problem),
        }
    }
    for (path, pin) in &found {
        if pin.url != KIT_URL {
            problems.push(format!("{}: kit crate from {}; move it to {KIT_URL}", path.display(), pin.url));
        }
    }
    if let Some((first_path, first)) = found.first() {
        for (path, pin) in &found {
            if pin.rev != first.rev {
                problems.push(format!("{}: rev {} differs from {} in {}", path.display(), pin.rev, first.rev, first_path.display()));
            }
        }
    }
    match (problems.is_empty(), found.first()) {
        (true, Some((_, pin))) => Ok(pin.clone()),
        (true, None) => Err(format!("no kit pins under {}", roots.iter().map(|root| root.display().to_string()).collect::<Vec<_>>().join(", "))),
        (false, _) => Err(problems.join("\n")),
    }
}

pub fn bump(root: &Path, rev: &str) -> Result<Vec<PathBuf>, String> {
    if !is_commit(rev) {
        return Err(format!("`{rev}` is not {COMMIT}"));
    }
    let (manifests, _) = files(root)?;
    let mut changes = Vec::new();
    for path in manifests {
        let text = read(&path)?;
        let doc = Document::parse(text.as_str()).map_err(|error| unreadable(&path, &error))?;
        let mut edits = Vec::new();
        each_kit_dep(doc.as_table(), &mut |_, dep| edits.extend(dep.into_iter().flat_map(|dep| repin(&text, dep, rev))));
        if edits.is_empty() {
            continue;
        }
        changes.push((path, edited(&text, edits)));
    }
    for (path, text) in &changes {
        fs::write(path, text).map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(changes.into_iter().map(|(path, _)| path).collect())
}

fn unreadable(path: &Path, error: &impl std::fmt::Display) -> String {
    format!("{}: not valid TOML: {error}", path.display())
}

/// A range of a manifest and the text that replaces it.
type Edit = (Range<usize>, String);

/// What to change in `text` so that the git dependency `dep` names the kit at `rev`. Nothing else is rewritten.
fn repin(text: &str, dep: &dyn TableLike, rev: &str) -> Vec<Edit> {
    let spans = |key| dep.get_key_value(key).and_then(|(key, item)| Some((key.span()?, item.span()?, item.as_str())));
    let Some((git_key, git, url)) = spans("git") else { return Vec::new() };
    let quoted = |span: &Range<usize>, new: &str| {
        let quote = if text.get(span.clone()).is_some_and(|old| old.starts_with('\'')) { '\'' } else { '"' };
        (span.clone(), format!("{quote}{new}{quote}"))
    };
    let mut edits = Vec::new();
    if url != Some(KIT_URL) {
        edits.push(quoted(&git, KIT_URL));
    }
    let mut named = false;
    if let Some((_, span, old)) = spans("rev") {
        named = true;
        if old != Some(rev) {
            edits.push(quoted(&span, rev));
        }
    }
    for moving in ["branch", "tag"] {
        let Some((key, value, _)) = spans(moving) else { continue };
        let pair = key.start..value.end;
        edits.push(if named { (removal(text, pair), String::new()) } else { (pair, format!("rev = \"{rev}\"")) });
        named = true;
    }
    if !named {
        edits.push(added_rev(text, git_key, git, rev));
    }
    edits
}

/// `rev` written after the `git` pair: in the same inline table, or on the next line with the same start.
fn added_rev(text: &str, key: Range<usize>, git: Range<usize>, rev: &str) -> Edit {
    let after = text.get(git.end..).unwrap_or_default();
    if after.trim_start_matches([' ', '\t']).starts_with([',', '}']) {
        return (git.end..git.end, format!(", rev = \"{rev}\""));
    }
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let line = text.get(..key.start).and_then(|before| before.rfind('\n')).map_or(0, |newline| newline + 1);
    let start = text.get(line..key.start).unwrap_or_default();
    match after.find('\n') {
        Some(newline) => {
            let next = git.end + newline + 1;
            (next..next, format!("{start}rev = \"{rev}\"{eol}"))
        }
        None => (text.len()..text.len(), format!("{eol}{start}rev = \"{rev}\"")),
    }
}

/// The range to cut so that the key and value at `pair` go, with their comma or their whole line.
fn removal(text: &str, pair: Range<usize>) -> Range<usize> {
    let blank = [' ', '\t'];
    let after = text.get(pair.end..).unwrap_or_default().trim_start_matches(blank);
    if let Some(next) = after.strip_prefix(',') {
        return pair.start..text.len() - next.trim_start_matches(blank).len();
    }
    let before = text.get(..pair.start).unwrap_or_default();
    if after.starts_with('}') {
        return before.trim_end_matches(blank).strip_suffix(',').map_or(pair.start, str::len)..pair.end;
    }
    let start = before.rfind('\n').map_or(0, |newline| newline + 1);
    let end = text.get(pair.end..).and_then(|rest| rest.find('\n')).map_or(text.len(), |newline| pair.end + newline + 1);
    start..end
}

fn edited(text: &str, mut edits: Vec<Edit>) -> String {
    edits.sort_by_key(|(range, _)| std::cmp::Reverse((range.start, range.end)));
    let mut text = text.to_string();
    for (range, new) in edits {
        text.replace_range(range, &new);
    }
    text
}

fn stale_locks(root: &Path, rev: &str) -> Result<Vec<(PathBuf, String)>, String> {
    let (_, locks) = files(root)?;
    let mut stale = Vec::new();
    for path in locks {
        let behind = locked_kit(&parse(&path)?)
            .into_iter()
            .find(|(name, source)| lock_pin(name, source).map_or(true, |pin| pin.url != KIT_URL || pin.rev != rev));
        if let Some((name, _)) = behind {
            stale.push((path, name));
        }
    }
    Ok(stale)
}

fn is_commit(rev: &str) -> bool {
    rev.len() == 40 && rev.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn is_kit(name: &str) -> bool {
    name.starts_with("craft-plugin") || name.starts_with("craft-ext-")
}

fn manifest_pin(name: &str, dep: Option<&dyn TableLike>) -> Result<Option<Pin>, String> {
    let Some(dep) = dep else {
        return Err(format!("{name} is not pinned by a git rev"));
    };
    let Some(url) = dep.get("git").and_then(Item::as_str) else {
        return if dep.contains_key("path") || dep.contains_key("workspace") { Ok(None) } else { Err(format!("{name} is not pinned by a git rev")) };
    };
    for moving in ["branch", "tag"] {
        if dep.contains_key(moving) {
            return Err(format!("{name} uses {moving} instead of rev"));
        }
    }
    let rev = dep.get("rev").and_then(Item::as_str).ok_or_else(|| format!("{name} has no rev"))?;
    if !is_commit(rev) {
        return Err(format!("{name} rev `{rev}` is not {COMMIT}"));
    }
    Ok(Some(Pin { url: url.to_owned(), rev: rev.to_owned() }))
}

fn lock_pin(name: &str, source: &str) -> Result<Pin, String> {
    let malformed = || format!("{name} has a malformed lock source `{source}`");
    let (located, sha) = source.strip_prefix("git+").and_then(|rest| rest.split_once('#')).ok_or_else(malformed)?;
    let (url, query) = located.split_once('?').unwrap_or((located, ""));
    if !query.starts_with("rev=") {
        return Err(format!("{name} is locked by {} instead of rev", if query.is_empty() { "the default branch" } else { query }));
    }
    Ok(Pin { url: url.to_owned(), rev: sha.to_owned() })
}

fn locked_kit(lock: &DocumentMut) -> Vec<(String, String)> {
    let Some(packages) = lock.get("package").and_then(Item::as_array_of_tables) else {
        return Vec::new();
    };
    packages
        .iter()
        .filter_map(|package| {
            let name = package.get("name").and_then(Item::as_str)?;
            let source = package.get("source").and_then(Item::as_str)?;
            (is_kit(name) && source.starts_with("git+")).then(|| (name.to_owned(), source.to_owned()))
        })
        .collect()
}

type Visit<'a, 'b> = dyn FnMut(&str, Option<&'a dyn TableLike>) + 'b;

fn each_kit_dep<'a>(root: &'a dyn TableLike, visit: &mut Visit<'a, '_>) {
    for (key, item) in root.iter() {
        match key {
            section if SECTIONS.contains(&section) => each_in_section(item, visit),
            "workspace" => {
                if let Some(section) = item.as_table_like().and_then(|workspace| workspace.get("dependencies")) {
                    each_in_section(section, visit);
                }
            }
            "target" => {
                for (_, platform) in item.as_table_like().into_iter().flat_map(TableLike::iter) {
                    for (key, section) in platform.as_table_like().into_iter().flat_map(TableLike::iter) {
                        if SECTIONS.contains(&key) {
                            each_in_section(section, visit);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn each_in_section<'a>(section: &'a Item, visit: &mut Visit<'a, '_>) {
    for (key, dep) in section.as_table_like().into_iter().flat_map(TableLike::iter) {
        match dep.as_table_like() {
            Some(table) => {
                let name = table.get("package").and_then(Item::as_str).unwrap_or(key);
                if is_kit(name) {
                    visit(name, Some(table));
                }
            }
            None if is_kit(key) => visit(key, None),
            None => {}
        }
    }
}

fn files(root: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>), String> {
    let mut manifests = Vec::new();
    let mut locks = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let entries = fs::read_dir(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| format!("{}: {error}", dir.display()))?;
            let kind = entry.file_type().map_err(|error| format!("{}: {error}", entry.path().display()))?;
            let name = entry.file_name();
            if kind.is_dir() && !SKIPPED.iter().any(|skipped| name == *skipped) {
                pending.push(entry.path());
            } else if kind.is_file() && name == "Cargo.toml" {
                manifests.push(entry.path());
            } else if kind.is_file() && name == "Cargo.lock" {
                locks.push(entry.path());
            }
        }
    }
    manifests.sort();
    locks.sort();
    Ok((manifests, locks))
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn parse(path: &Path) -> Result<DocumentMut, String> {
    read(path)?.parse().map_err(|error| format!("{}: {error}", path.display()))
}
