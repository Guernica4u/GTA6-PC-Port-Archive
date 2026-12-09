//! Every `LARP_*` switch the documents name is read by the code (#49).
//!
//! A switch is read through a string literal of its whole name
//! (`std::env::var("LARP_X")`, `crate::switch::on("LARP_X")`,
//! `crate::ab::pick("LARP_X")`), so a name the Markdown files give must
//! appear quoted in at least one Rust file. xtask's own files are left out
//! of the search: this module's tests name switches of their own.

use std::collections::BTreeSet;

/// The `LARP_*` names in `text`, without trailing underscores (a prefix
/// such as `LARP_` alone or `LARP_...` is not a name).
fn names(text: &str) -> BTreeSet<String> {
    const PREFIX: &str = "LARP_";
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

#[test]
fn documented_switches_are_read() {
    let root = crate::workspace_root();
    let files = crate::policy::list_files(&root, false).unwrap();
    let read = |path: &String| std::fs::read_to_string(root.join(path)).ok();
    let mut documented = BTreeSet::new();
    let mut doc_of = Vec::new();
    for path in files.iter().filter(|p| p.ends_with(".md")) {
        for name in names(&read(path).unwrap_or_default()) {
            doc_of.push((name.clone(), path.clone()));
            documented.insert(name);
        }
    }
    let sources: Vec<String> = files
        .iter()
        .filter(|p| p.ends_with(".rs") && !p.starts_with("xtask/"))
        .filter_map(read)
        .collect();
    assert!(
        !documented.is_empty(),
        "no LARP_* names found in the Markdown files"
    );
    // Named in larp's own documents (v1.1.6) though its code reads neither; left
    // as larp has them so its documents merge cleanly.
    // The same for larp v1.2.4-amd's documents (FAQ, troubleshooting, launchers).
    const LARP_DOCUMENTS_ONLY: [&str; 11] = [
        "LARP_DISPLAY_REFRESH",
        "LARP_DS_TRIGGER_RUMBLE",
        "LARP_KEEP",
        "LARP_KEEP_PIPELINES",
        "LARP_PASSES_HOT",
        "LARP_QUIET_WAITS",
        "LARP_RADV_TRANSFER_QUEUE",
        "LARP_ROOT",
        "LARP_SUBMIT_SPLIT",
        "LARP_TEXTURE_ROOM_PERCENT",
        "LARP_WAIT_SPIN",
    ];
    let dead: Vec<&str> = unread(&documented, &sources)
        .into_iter()
        .filter(|n| !LARP_DOCUMENTS_ONLY.contains(n))
        .collect();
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
    let text = "`LARP_LATE_WAIT=3`, LARP_LATE_WAITS, `LARP_...`, LARP_ alone, LARP_X_ end";
    let found: Vec<String> = names(text).into_iter().collect();
    assert_eq!(found, ["LARP_LATE_WAIT", "LARP_LATE_WAITS", "LARP_X"]);
}

#[test]
fn a_longer_name_does_not_read_a_shorter_one() {
    let documented = names("LARP_LATE_WAIT and LARP_WIDE_BACK");
    let sources = [
        "std::env::var_os(\"LARP_LATE_WAITS\")".to_owned(),
        "on(\"LARP_WIDE_BACK\")".to_owned(),
    ];
    assert_eq!(unread(&documented, &sources), ["LARP_LATE_WAIT"]);
}
