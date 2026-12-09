//! The repository's `VICTORY_*` switches: every one the code reads is in
//! `SWITCHES.md`, and every one the documents name is read by the code.
//!
//! Two directions, two checks:
//!
//! - documents → code (the original #49 check): a `VICTORY_*` name a Markdown
//!   file gives must appear quoted in at least one Rust source, so the docs
//!   cannot describe a switch that no longer exists.
//! - code → table (C2, 2026-12-09): `cargo xtask switches` regenerates
//!   `SWITCHES.md`, the one table of every switch the code reads, with where
//!   it is read and how its default reads. `--check` (the default) fails when
//!   the table is stale; CI runs it, so a new switch cannot appear without
//!   being listed for review.
//!
//! The table is generated, not authored: edit the sources, not the table.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, bail};

/// The `VICTORY_*` names in `text`, without a trailing underscore (a prefix
/// such as `VICTORY_` alone is not a name).
fn names(text: &str) -> BTreeSet<String> {
    const PREFIX: &str = "VICTORY_";
    let mut found = BTreeSet::new();
    let mut rest = text;
    while let Some(at) = rest.find(PREFIX) {
        let tail = &rest[at + PREFIX.len()..];
        let len = tail
            .bytes()
            .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
            .count();
        let suffix = tail[..len].trim_end_matches('_');
        if !suffix.is_empty() {
            found.insert(format!("{PREFIX}{suffix}"));
        }
        rest = &tail[len..];
    }
    found
}

/// The names of `documented` that no text of `sources` holds in quotes.
fn unread<'a>(documented: &'a BTreeSet<String>, sources: &[String]) -> Vec<&'a str> {
    documented
        .iter()
        .filter(|name| {
            let quoted = format!("\"{name}\"");
            !sources.iter().any(|s| s.contains(&quoted))
        })
        .map(String::as_str)
        .collect()
}

/// The repository's files, split the way both checks want them.
struct Files {
    markdown: Vec<(String, String)>,
    sources: Vec<(String, String)>,
}

fn files(root: &Path) -> Result<Files> {
    let all = crate::policy::list_files(root, false)?;
    let read = |path: &str| std::fs::read_to_string(root.join(path)).ok();
    let mut markdown = Vec::new();
    let mut sources = Vec::new();
    for path in all {
        if path.ends_with(".md") {
            // The generated census names every switch; it is not documentation.
            if path != "SWITCHES.md"
                && let Some(text) = read(&path)
            {
                markdown.push((path.clone(), text));
            }
        } else if path.ends_with(".rs")
            && !path.starts_with("xtask/")
            && !path.contains("/tests/")
            && !path.ends_with("_tests.rs")
            && !path.ends_with("/tests.rs")
            && let Some(text) = read(&path)
        {
            sources.push((path, text));
        }
    }
    Ok(Files { markdown, sources })
}

/// `text` with `#[cfg(test)]` / `#[cfg(all(test, …))]` items removed, so a
/// test's fake switches stay out of the census.
fn without_test_items(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("#[cfg(") {
        let Some(close) = rest[at..].find(")]") else {
            break;
        };
        let end = at + close + 2;
        let attribute = &rest[at..end];
        if !attribute.contains("test") {
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        }
        out.push_str(&rest[..at]);
        let after = &rest[end..];
        let Some(brace) = after.find('{') else {
            out.push_str(after);
            return out;
        };
        // Match the item's braces: one attribute, one item.
        let bytes = after.as_bytes();
        let mut depth = 0usize;
        let mut i = brace;
        while i < bytes.len() {
            match bytes[i] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        i += 1;
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        rest = &after[i..];
    }
    out.push_str(rest);
    out
}

/// The switches a source file reads in quotes, with the line they are read on.
fn quoted_switches(text: &str) -> Vec<(String, usize)> {
    let mut found = Vec::new();
    for (line_no, line) in text.lines().enumerate() {
        let mut rest = line;
        while let Some(at) = rest.find("\"VICTORY_") {
            let tail = &rest[at + 1..];
            let end = tail.find('"').unwrap_or(tail.len());
            let name = &tail[..end];
            if !name.is_empty()
                && name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            {
                found.push((name.to_owned(), line_no + 1));
            }
            rest = &tail[(end + 1).min(tail.len())..];
        }
    }
    found
}

/// How the accessor around a read line reads its default: `on` for the
/// `is_none_or(|v| v != "0")` shape, `off` for `is_some_and(|v| v == "1")`,
/// `?` when the idiom is not one of those.
fn default_of(text: &str, line: usize) -> &'static str {
    let lines: Vec<&str> = text.lines().collect();
    let from = line.saturating_sub(3);
    let to = (line + 3).min(lines.len());
    let window = lines[from..to].join("\n");
    if window.contains("is_none_or") || window.contains("is_none_or(") {
        "on"
    } else if window.contains("is_some_and") || window.contains("== \"1\"") {
        "off"
    } else {
        "?"
    }
}

fn census(root: &Path) -> Result<String> {
    let Files { markdown, sources } = files(root)?;
    let mut documented = BTreeSet::new();
    for (_, text) in &markdown {
        documented.extend(names(text));
    }
    // Where a switch is read is its file, not the line: the table is a census,
    // not a coverage report, and a line number would make every edit that
    // shifts a function regenerate it.
    let mut switches: BTreeMap<String, (Vec<String>, &'static str)> = BTreeMap::new();
    for (path, text) in &sources {
        let stripped = without_test_items(text);
        for (name, line) in quoted_switches(&stripped) {
            let entry = switches.entry(name).or_insert_with(|| (Vec::new(), "?"));
            if entry.0.len() < 3 && !entry.0.iter().any(|p| p == path) {
                entry.0.push(path.clone());
            }
            if entry.1 == "?" {
                entry.1 = default_of(&stripped, line);
            }
        }
    }
    let mut out = String::new();
    out.push_str("# Every `VICTORY_*` switch the code reads\n\n");
    out.push_str("Generated by `cargo xtask switches --write`; do not edit by hand. `cargo xtask switches`\n");
    out.push_str("(also `cargo test --workspace`) fails when this table is stale, so a new switch has to be\n");
    out.push_str("listed here for review. `default` is a reading of the accessor's idiom (`on` = the usual\n");
    out.push_str("`is_none_or(|v| v != \"0\")`, `off` = `is_some_and(|v| v == \"1\")`, `?` = not obvious), not a\n");
    out.push_str("promise; `documented` says whether a Markdown file other than this one names it.\n\n");
    out.push_str(&format!("{} switches.\n\n", switches.len()));
    out.push_str("| switch | read at | default | documented |\n|---|---|---|---|\n");
    for (name, (locations, default)) in &switches {
        let at = locations.join(", ");
        let docs = if documented.contains(name) { "yes" } else { "" };
        out.push_str(&format!("| `{name}` | {at} | {default} | {docs} |\n"));
    }
    Ok(out)
}

/// `cargo xtask switches [--write]`: check the generated census, or write it.
pub fn run(root: &Path, write: bool) -> Result<()> {
    let Files { markdown, sources } = files(root)?;
    let mut documented = BTreeSet::new();
    for (_, text) in &markdown {
        documented.extend(names(text));
    }
    let source_texts: Vec<String> = sources.into_iter().map(|(_, text)| text).collect();
    let dead = unread(&documented, &source_texts);
    if !dead.is_empty() {
        let report: Vec<&str> = dead.clone();
        bail!(
            "switches the documents name but no Rust source reads: {}",
            report.join(", ")
        );
    }
    let table = census(root)?;
    let path = root.join("SWITCHES.md");
    if write {
        std::fs::write(&path, &table).with_context(|| format!("writing {}", path.display()))?;
        println!("wrote {} ({} bytes)", path.display(), table.len());
        return Ok(());
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    if committed != table {
        bail!(
            "SWITCHES.md is stale: run `cargo xtask switches --write` and commit the table"
        );
    }
    println!("switch census: {} switches, up to date", table.matches("| `VICTORY_").count());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{census, names, unread, without_test_items};

    /// Enforces the census wherever tests run, even without the CI step.
    #[test]
    fn switch_census_is_up_to_date() {
        let root = crate::workspace_root();
        let committed = std::fs::read_to_string(root.join("SWITCHES.md")).unwrap_or_default();
        assert_eq!(
            committed,
            census(&root).unwrap(),
            "SWITCHES.md is stale: run `cargo xtask switches --write`"
        );
    }

    #[test]
    fn documented_switches_are_read() {
        let files = super::files(crate::workspace_root().as_path()).unwrap();
        let mut documented = std::collections::BTreeSet::new();
        let mut doc_of = Vec::new();
        for (path, text) in &files.markdown {
            for name in names(text) {
                doc_of.push((name.clone(), path.clone()));
                documented.insert(name);
            }
        }
        let sources: Vec<String> = files.sources.into_iter().map(|(_, text)| text).collect();
        assert!(
            !documented.is_empty(),
            "no VICTORY_* names found in the Markdown files"
        );
        let dead = unread(&documented, &sources);
        let report: Vec<String> = dead
            .iter()
            .map(|name| {
                let docs: Vec<&str> = doc_of
                    .iter()
                    .filter(|(n, _)| n == name)
                    .map(|(_, p)| p.as_str())
                    .collect();
                format!("{name} (named in {})", docs.join(", "))
            })
            .collect();
        assert!(
            dead.is_empty(),
            "switches the documents name but no Rust source reads: {}",
            report.join("; ")
        );
    }

    #[test]
    fn finds_whole_names_only() {
        let text =
            "`VICTORY_LATE_WAIT=3`, VICTORY_LATE_WAITS, `VICTORY_...`, VICTORY_ alone, VICTORY_X_ end";
        let found: Vec<String> = names(text).into_iter().collect();
        assert_eq!(
            found,
            ["VICTORY_LATE_WAIT", "VICTORY_LATE_WAITS", "VICTORY_X"]
        );
    }

    #[test]
    fn a_longer_name_does_not_read_a_shorter_one() {
        let documented = names("VICTORY_LATE_WAIT and VICTORY_WIDE_BACK");
        let sources = [
            "std::env::var_os(\"VICTORY_LATE_WAITS\")".to_owned(),
            "on(\"VICTORY_WIDE_BACK\")".to_owned(),
        ];
        assert_eq!(unread(&documented, &sources), ["VICTORY_LATE_WAIT"]);
    }

    #[test]
    fn test_items_are_left_out_of_the_census() {
        let text = "fn a() { on(\"VICTORY_REAL\") }\n#[cfg(test)]\nmod tests {\n    fn t() { on(\"VICTORY_FAKE\") }\n}\nfn b() { on(\"VICTORY_REAL2\") }\n";
        let stripped = without_test_items(text);
        let quoted: Vec<String> = super::quoted_switches(&stripped)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(quoted, ["VICTORY_REAL", "VICTORY_REAL2"]);
    }
}
