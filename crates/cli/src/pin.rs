use std::fs;
use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item, TableLike, value};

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

pub fn run_bump(root: &Path, rev: &str) -> crate::Result<()> {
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
        let Ok(mut doc) = read(path)?.parse::<DocumentMut>() else { continue };
        each_kit_dep(&mut doc, &mut |name, dep| match manifest_pin(name, dep) {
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
    let mut rewritten = Vec::new();
    for path in manifests {
        let text = read(&path)?;
        let Ok(mut doc) = text.parse::<DocumentMut>() else { continue };
        each_kit_dep(&mut doc, &mut |_, dep| {
            if let Some(dep) = dep.filter(|dep| dep.contains_key("git")) {
                repin(dep, rev);
            }
        });
        let updated = doc.to_string();
        if updated != text {
            fs::write(&path, updated).map_err(|error| format!("{}: {error}", path.display()))?;
            rewritten.push(path);
        }
    }
    Ok(rewritten)
}

fn repin(dep: &mut dyn TableLike, rev: &str) {
    let pinned = dep.get("git").and_then(Item::as_str) == Some(KIT_URL)
        && dep.get("rev").and_then(Item::as_str) == Some(rev)
        && !dep.contains_key("branch")
        && !dep.contains_key("tag");
    if pinned {
        return;
    }
    let keys = dep.iter().map(|(key, _)| key.to_owned()).collect::<Vec<_>>();
    let mut entries = Vec::new();
    for key in keys {
        let Some(item) = dep.remove(&key) else { continue };
        match key.as_str() {
            "branch" | "tag" | "rev" => {}
            "git" => {
                entries.push(("git".to_owned(), value(KIT_URL)));
                entries.push(("rev".to_owned(), value(rev)));
            }
            _ => entries.push((key, item)),
        }
    }
    for (key, item) in entries {
        dep.insert(&key, item);
    }
    dep.fmt();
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

fn manifest_pin(name: &str, dep: Option<&mut dyn TableLike>) -> Result<Option<Pin>, String> {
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

fn each_kit_dep(doc: &mut DocumentMut, visit: &mut dyn FnMut(&str, Option<&mut dyn TableLike>)) {
    for (key, item) in doc.as_table_mut().iter_mut() {
        match key.get() {
            section if SECTIONS.contains(&section) => each_in_section(item, visit),
            "workspace" => {
                if let Some(section) = item.as_table_like_mut().and_then(|workspace| workspace.get_mut("dependencies")) {
                    each_in_section(section, visit);
                }
            }
            "target" => {
                for (_, platform) in item.as_table_like_mut().into_iter().flat_map(TableLike::iter_mut) {
                    for (key, section) in platform.as_table_like_mut().into_iter().flat_map(TableLike::iter_mut) {
                        if SECTIONS.contains(&key.get()) {
                            each_in_section(section, visit);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn each_in_section(section: &mut Item, visit: &mut dyn FnMut(&str, Option<&mut dyn TableLike>)) {
    for (key, dep) in section.as_table_like_mut().into_iter().flat_map(TableLike::iter_mut) {
        match dep.as_table_like_mut() {
            Some(table) => {
                let name = table.get("package").and_then(Item::as_str).unwrap_or(key.get()).to_owned();
                if is_kit(&name) {
                    visit(&name, Some(table));
                }
            }
            None if is_kit(key.get()) => visit(key.get(), None),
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
