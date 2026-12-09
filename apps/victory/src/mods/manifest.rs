//! `mods/modlist.toml`: what a start loads, in which order, and what each mod
//! needs.
//!
//! The loader is [`super`]; this module is its pure half plus the one file
//! read. [`read`] finds and parses the manifest in the mods folders, [`plan`]
//! turns it and the scanned files into the loader's decisions, and
//! [`all_load`] is the order when there is no usable manifest.
//!
//! ## Format
//!
//! ```toml
//! # mods/modlist.toml
//! [[mods]]
//! path = "shvi_core.dll"   # file name inside a mods folder: no folders, no `..`
//! enabled = true           # default true
//! order = 10               # ascending; ties by file name; default 0
//! requires = ["base.asi"]  # other entries that must load first
//! version = "1.2.0"        # optional; only written to the mod's log header
//! ```
//!
//! Listed mods load first, in `order` then file-name order; the files the
//! manifest does not name follow alphabetically. A listed file that is not in
//! any mods folder is skipped with its reason, as is a mod whose `requires`
//! names a missing, disabled or already-skipped mod. `requires` names other
//! entries: a file the manifest does not list cannot satisfy one. The first
//! manifest found (the game folder's `mods\`, then
//! `%LOCALAPPDATA%\revictory\mods`) is the one used. A dependency cycle makes
//! the manifest unusable, and the loader falls back to [`all_load`].

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The manifest's name inside a mods folder.
pub(super) const FILE_NAME: &str = "modlist.toml";

/// What a mods folder's `modlist.toml` says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Manifest {
    /// The listed mods, in file order.
    pub entries: Vec<Entry>,
}

/// One `[[mods]]` table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    /// The file name in a mods folder (never a path).
    pub path: String,
    /// Whether the mod loads at all.
    pub enabled: bool,
    /// The sort key: ascending, ties broken by file name.
    pub order: i64,
    /// Other mod file names that must be loaded first.
    pub requires: Vec<String>,
    /// The mod's own version, for its log header.
    pub version: Option<String>,
}

/// `[[mods]]` as it is written in the file; [`parse`] validates it into
/// [`Entry`].
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    #[serde(default)]
    mods: Vec<RawEntry>,
}

/// One `[[mods]]` table as it is written in the file.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    path: String,
    #[serde(default = "enabled_by_default")]
    enabled: bool,
    #[serde(default)]
    order: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    requires: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
}

/// `enabled` is the one field whose default is not `Default::default`.
fn enabled_by_default() -> bool {
    true
}

/// What [`read`] found in the mods folders.
pub(super) enum Found {
    /// No mods folder has a `modlist.toml`.
    Absent,
    /// The first manifest found cannot be used; this text is the one warning.
    Invalid(String),
    /// The first manifest found, and the path it was read from.
    Valid { path: PathBuf, manifest: Manifest },
}

/// The first `modlist.toml` in `dirs`, parsed: the game folder's is read
/// before the user's. A folder without one is passed over; a manifest that
/// exists but cannot be read or parsed is [`Found::Invalid`] (the caller warns
/// once and loads everything, the behavior without a manifest).
pub(super) fn read(dirs: &[PathBuf]) -> Found {
    for dir in dirs {
        let path = dir.join(FILE_NAME);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Found::Invalid(format!("{}: {error}", path.display())),
        };
        return match parse(&text) {
            Ok(manifest) => Found::Valid { path, manifest },
            Err(reason) => Found::Invalid(format!("{}: {}", path.display(), one_line(&reason))),
        };
    }
    Found::Absent
}

/// A parse error's first line: a TOML syntax error's `Display` is a multi-line
/// snippet, and the loader writes the reason as one log line.
fn one_line(reason: &str) -> String {
    reason.lines().next().unwrap_or(reason).trim().to_owned()
}

/// Parses and validates the text of a `modlist.toml`.
///
/// A file that does not parse is an error, and so is an entry that would make
/// the load unsafe or ambiguous: a `path` or `requires` that is not a bare
/// `.dll`/`.asi` file name (folders, `..`, another extension), a duplicate
/// `path` (compared case-insensitively) or an unknown field.
pub(super) fn parse(text: &str) -> Result<Manifest, String> {
    let file: RawManifest = toml::from_str(text).map_err(|error| error.to_string())?;
    let mut entries: Vec<Entry> = Vec::with_capacity(file.mods.len());
    let mut seen: HashMap<String, usize> = HashMap::new();
    for (index, raw) in file.mods.into_iter().enumerate() {
        let entry = index + 1;
        if !super::plain_mod_file_name(&raw.path) {
            return Err(format!(
                "entry {entry}: `path` must be a .dll/.asi file name in a mods folder \
                 (no folders, no `..`)"
            ));
        }
        let key = raw.path.to_ascii_lowercase();
        if let Some(previous) = seen.insert(key, index) {
            return Err(format!(
                "entry {entry}: `{}` is already entry {}",
                raw.path,
                previous + 1
            ));
        }
        for required in &raw.requires {
            if !super::plain_mod_file_name(required) {
                return Err(format!(
                    "entry {entry}: `requires` names {required:?}, which is not a \
                     .dll/.asi file name"
                ));
            }
        }
        entries.push(Entry {
            path: raw.path,
            enabled: raw.enabled,
            order: raw.order,
            requires: raw.requires,
            version: raw.version,
        });
    }
    Ok(Manifest { entries })
}

impl Manifest {
    /// The manifest as TOML, in the format [`parse`] reads: the writer of the
    /// round-trip test, and what a tool that generates a `modlist.toml` uses.
    #[cfg(test)]
    pub(super) fn to_toml(&self) -> String {
        let file = RawManifest {
            mods: self
                .entries
                .iter()
                .map(|entry| RawEntry {
                    path: entry.path.clone(),
                    enabled: entry.enabled,
                    order: entry.order,
                    requires: entry.requires.clone(),
                    version: entry.version.clone(),
                })
                .collect(),
        };
        toml::to_string(&file).expect("a manifest always serializes")
    }
}

/// What the loader does with one mod.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Action {
    /// Open the module.
    Load,
    /// The manifest disables it.
    Disabled,
    /// It cannot load; the reason is for the one summary line.
    Skipped(String),
}

impl Action {
    /// The one main-log line for a mod: `mod <name>: loaded`, `...: disabled`
    /// or `...: skipped <reason>`.
    pub(super) fn summary(&self, name: &str) -> String {
        match self {
            Action::Load => format!("mod {name}: loaded"),
            Action::Disabled => format!("mod {name}: disabled"),
            Action::Skipped(reason) => format!("mod {name}: skipped {reason}"),
        }
    }
}

/// One mod in the order the loader visits it.
#[derive(Clone, Debug)]
pub(super) struct Planned {
    /// The file to open for [`Action::Load`]; for a manifest entry whose file
    /// is missing this is the manifested name, which is never opened.
    pub path: PathBuf,
    /// The file name, for the summary line and the per-mod log.
    pub file_name: String,
    /// The manifest's `version`, if it named one.
    pub version: Option<String>,
    /// What to do with it.
    pub action: Action,
}

/// Why a manifest cannot be put in load order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PlanError {
    /// The `requires` edges form a cycle (`mods` is one, in requirement
    /// order).
    Cycle { mods: Vec<String> },
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlanError::Cycle { mods } => {
                write!(f, "dependency cycle: {}", mods.join(" -> "))?;
                if let Some(first) = mods.first() {
                    // Close the loop: `a -> b -> c -> a`.
                    write!(f, " -> {first}")?;
                }
                Ok(())
            }
        }
    }
}

/// The loader's decisions with no manifest: every scanned mod loads, in scan
/// order, which is the behavior a missing or unusable manifest falls back to.
pub(super) fn all_load(scanned: &[PathBuf]) -> Vec<Planned> {
    scanned
        .iter()
        .map(|path| Planned {
            path: path.clone(),
            file_name: file_name(path),
            version: None,
            action: Action::Load,
        })
        .collect()
}

/// The loader's decisions under `manifest`: listed mods in `order` then
/// file-name order, dependencies before their dependents, then the files the
/// manifest does not name alphabetically.
///
/// Every scanned file gets one decision, as does every manifested file that is
/// not on disk (a skip with its reason). [`Action::Load`] decisions are in load
/// order.
pub(super) fn plan(manifest: &Manifest, scanned: &[PathBuf]) -> Result<Vec<Planned>, PlanError> {
    let mut nodes: Vec<Node> = Vec::with_capacity(scanned.len() + manifest.entries.len());
    let mut by_name: HashMap<String, usize> = HashMap::new();
    for path in scanned {
        let name = file_name(path);
        let key = name.to_ascii_lowercase();
        if by_name.contains_key(&key) {
            continue; // `scan` already keeps one file per name.
        }
        by_name.insert(key.clone(), nodes.len());
        nodes.push(Node {
            path: path.clone(),
            file_name: name,
            key,
            entry: None,
            missing: false,
            requires: Vec::new(),
            dependents: Vec::new(),
        });
    }
    for (entry, raw) in manifest.entries.iter().enumerate() {
        let key = raw.path.to_ascii_lowercase();
        match by_name.get(&key) {
            Some(&index) => nodes[index].entry = Some(entry),
            None => {
                by_name.insert(key.clone(), nodes.len());
                nodes.push(Node {
                    path: PathBuf::from(&raw.path),
                    file_name: raw.path.clone(),
                    key,
                    entry: Some(entry),
                    missing: true,
                    requires: Vec::new(),
                    dependents: Vec::new(),
                });
            }
        }
    }
    for index in 0..nodes.len() {
        let Some(entry) = nodes[index].entry else {
            continue;
        };
        let requires: Vec<Requirement> = manifest.entries[entry]
            .requires
            .iter()
            .map(|name| Requirement {
                name: name.clone(),
                // `requires` names other entries: a scanned file the manifest
                // does not list is not an entry and cannot satisfy it.
                target: by_name
                    .get(&name.to_ascii_lowercase())
                    .copied()
                    .filter(|&index| nodes[index].entry.is_some()),
            })
            .collect();
        for requirement in &requires {
            if let Some(target) = requirement.target {
                nodes[target].dependents.push(index);
            }
        }
        nodes[index].requires = requires;
    }

    // Kahn's algorithm; the ready set is ordered by the loader's priority so
    // the result is deterministic: listed mods before unlisted ones, by
    // `order` then file name.
    let mut waiting: Vec<usize> = nodes
        .iter()
        .map(|node| {
            node.requires
                .iter()
                .filter(|requirement| requirement.target.is_some())
                .count()
        })
        .collect();
    let mut ready: BinaryHeap<Reverse<(u8, i64, String, usize)>> = BinaryHeap::new();
    for index in 0..nodes.len() {
        if waiting[index] == 0 {
            ready.push(priority(manifest, &nodes[index], index));
        }
    }
    let mut ordered: Vec<usize> = Vec::with_capacity(nodes.len());
    while let Some(Reverse((_, _, _, index))) = ready.pop() {
        ordered.push(index);
        for &dependent in &nodes[index].dependents {
            waiting[dependent] -= 1;
            if waiting[dependent] == 0 {
                ready.push(priority(manifest, &nodes[dependent], dependent));
            }
        }
    }
    if ordered.len() < nodes.len() {
        return Err(PlanError::Cycle {
            mods: cycle(&nodes, &ordered),
        });
    }

    let mut actions: Vec<Option<Action>> = vec![None; nodes.len()];
    for &index in &ordered {
        let node = &nodes[index];
        let action = match node.entry {
            None => Action::Load,
            Some(entry) => {
                let entry = &manifest.entries[entry];
                if !entry.enabled {
                    Action::Disabled
                } else if node.missing {
                    Action::Skipped("file not found in the mods folders".to_owned())
                } else {
                    match node
                        .requires
                        .iter()
                        .find_map(|requirement| match requirement.target {
                            None => Some(format!("requires {} (not found)", requirement.name)),
                            Some(target) => match &actions[target] {
                                Some(Action::Load) => None,
                                Some(Action::Disabled) => {
                                    Some(format!("requires {} (disabled)", requirement.name))
                                }
                                Some(Action::Skipped(_)) => {
                                    Some(format!("requires {} (skipped)", requirement.name))
                                }
                                None => {
                                    Some(format!("requires {} (not ordered)", requirement.name))
                                }
                            },
                        }) {
                        Some(reason) => Action::Skipped(reason),
                        None => Action::Load,
                    }
                }
            }
        };
        actions[index] = Some(action);
    }

    Ok(ordered
        .into_iter()
        .map(|index| {
            let node = &nodes[index];
            Planned {
                path: node.path.clone(),
                file_name: node.file_name.clone(),
                version: node
                    .entry
                    .and_then(|entry| manifest.entries[entry].version.clone()),
                action: actions[index]
                    .clone()
                    .expect("every ordered node has an action"),
            }
        })
        .collect())
}

/// One node of the dependency graph: a scanned file, or a manifested file that
/// is not in any mods folder.
struct Node {
    path: PathBuf,
    file_name: String,
    /// The file name, ASCII-lowercased: the key `requires` and the manifest
    /// match by.
    key: String,
    /// The index into [`Manifest::entries`] for a manifested node.
    entry: Option<usize>,
    /// Whether this is a manifested file that no mods folder has.
    missing: bool,
    /// Resolved `requires` of a manifested node.
    requires: Vec<Requirement>,
    /// The nodes that require this one.
    dependents: Vec<usize>,
}

/// One `requires` entry: its name as written, and the node it names (if any).
struct Requirement {
    name: String,
    target: Option<usize>,
}

/// The ordering key of `node`: listed mods first (by `order`, then file name),
/// the unlisted files after them (by file name).
fn priority(manifest: &Manifest, node: &Node, index: usize) -> Reverse<(u8, i64, String, usize)> {
    let (listed, order) = match node.entry {
        Some(entry) => (0, manifest.entries[entry].order),
        None => (1, 0),
    };
    Reverse((listed, order, node.key.clone(), index))
}

/// One dependency cycle among the nodes Kahn could not order, as file names in
/// requirement order. Every node left over has a requirement left over too, so
/// following one requirement at a time always closes a loop.
fn cycle(nodes: &[Node], ordered: &[usize]) -> Vec<String> {
    let mut remaining = vec![true; nodes.len()];
    for &index in ordered {
        remaining[index] = false;
    }
    let mut seen: HashMap<usize, usize> = HashMap::new();
    let mut walk: Vec<usize> = Vec::new();
    let Some(start) = remaining.iter().position(|left| *left) else {
        return Vec::new();
    };
    let mut node = start;
    loop {
        if let Some(&first) = seen.get(&node) {
            return walk[first..]
                .iter()
                .map(|&index| nodes[index].file_name.clone())
                .collect();
        }
        seen.insert(node, walk.len());
        walk.push(node);
        let next = nodes[node]
            .requires
            .iter()
            .filter_map(|requirement| requirement.target)
            .find(|&target| remaining[target]);
        match next {
            Some(next) => node = next,
            None => {
                return walk
                    .iter()
                    .map(|&index| nodes[index].file_name.clone())
                    .collect();
            }
        }
    }
}

/// The file name of `path` (a lossy string; mod paths come from directory
/// entries).
fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// The loader's decisions for `scanned`, named as the tests spell them.
    fn decided(manifest: &str, scanned: &[&str]) -> Vec<Planned> {
        let manifest = parse(manifest).expect("the test manifest parses");
        let scanned: Vec<PathBuf> = scanned.iter().map(PathBuf::from).collect();
        plan(&manifest, &scanned).expect("the test manifest is orderable")
    }

    /// The file names of what the loader would visit, in order.
    fn names(planned: &[Planned]) -> Vec<String> {
        planned
            .iter()
            .map(|planned| planned.file_name.clone())
            .collect()
    }

    /// The summary line of each decision, using the file's stem as the name.
    fn summaries(planned: &[Planned]) -> Vec<String> {
        planned
            .iter()
            .map(|planned| {
                let name = Path::new(&planned.file_name)
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                planned.action.summary(&name)
            })
            .collect()
    }

    #[test]
    fn parses_entries_and_their_defaults() {
        let manifest = parse(
            r#"
            [[mods]]
            path = "a.dll"

            [[mods]]
            path = "b.asi"
            enabled = false
            order = -5
            requires = ["a.dll"]
            version = "1.2.3"
            "#,
        )
        .unwrap();
        assert_eq!(
            manifest.entries,
            [
                Entry {
                    path: "a.dll".to_owned(),
                    enabled: true,
                    order: 0,
                    requires: Vec::new(),
                    version: None,
                },
                Entry {
                    path: "b.asi".to_owned(),
                    enabled: false,
                    order: -5,
                    requires: vec!["a.dll".to_owned()],
                    version: Some("1.2.3".to_owned()),
                },
            ]
        );
    }

    #[test]
    fn an_empty_file_is_a_manifest_that_lists_nothing() {
        assert_eq!(parse("").unwrap(), Manifest::default());
        assert_eq!(parse("# only a comment\n").unwrap(), Manifest::default());
    }

    #[test]
    fn serializes_a_manifest_it_reads_back() {
        let manifest = parse(
            r#"
            [[mods]]
            path = "a.dll"
            order = 10

            [[mods]]
            path = "b.asi"
            enabled = false
            requires = ["a.dll"]
            version = "2.0"
            "#,
        )
        .unwrap();
        let text = manifest.to_toml();
        assert!(text.contains("[[mods]]"), "{text}");
        assert_eq!(parse(&text).unwrap(), manifest);
    }

    #[test]
    fn refuses_a_manifest_it_does_not_understand() {
        // A typo in a field name is an invalid manifest, not a silently
        // different load plan.
        assert!(parse("[[mods]]\npath = \"a.dll\"\nordr = 1\n").is_err());
        assert!(parse("[[mods]]\npath = 7\n").is_err());
        // `path` is the one required field.
        assert!(parse("[[mods]]\nenabled = true\n").is_err());
    }

    #[test]
    fn refuses_a_path_that_is_not_a_mod_file_name() {
        for path in [
            "../evil.dll",
            r"..\evil.dll",
            "sub/a.dll",
            r"sub\a.dll",
            r"C:\mods\a.dll",
            "a.txt",
            "",
            "a.dll.bak",
        ] {
            let text = format!("[[mods]]\npath = {path:?}\n");
            assert!(parse(&text).is_err(), "{path:?} must be refused");
        }
        // A plain file name in either case is fine.
        assert!(parse("[[mods]]\npath = \"Mod.DLL\"\n").is_ok());
    }

    #[test]
    fn refuses_the_same_path_twice_even_with_another_case() {
        assert!(parse("[[mods]]\npath = \"a.dll\"\n[[mods]]\npath = \"A.DLL\"\n").is_err());
    }

    #[test]
    fn refuses_requires_that_is_not_a_mod_file_name() {
        let text = "[[mods]]\npath = \"a.dll\"\nrequires = [\"../b.dll\"]\n";
        assert!(parse(text).is_err());
    }

    #[test]
    fn without_a_manifest_every_scan_hit_loads_in_scan_order() {
        let scanned: Vec<PathBuf> = [r"C:\mods\b.dll", r"C:\mods\a.asi"]
            .iter()
            .map(PathBuf::from)
            .collect();
        let planned = all_load(&scanned);
        assert_eq!(names(&planned), ["b.dll", "a.asi"]);
        assert!(planned.iter().all(|p| p.action == Action::Load));
        assert!(planned.iter().all(|p| p.version.is_none()));
    }

    #[test]
    fn orders_listed_mods_by_order_then_name_and_unlisted_ones_after_them() {
        let planned = decided(
            r#"
            [[mods]]
            path = "b.dll"
            order = 2

            [[mods]]
            path = "c.dll"
            order = 1

            [[mods]]
            path = "a.dll"
            order = 1
            "#,
            &["b.dll", "c.dll", "a.dll", "z.asi", "m.dll"],
        );
        assert_eq!(
            names(&planned),
            ["a.dll", "c.dll", "b.dll", "m.dll", "z.asi"],
            "listed mods in order then name, the rest alphabetically"
        );
        assert!(
            summaries(&planned)
                .iter()
                .all(|line| line.ends_with(": loaded"))
        );
    }

    #[test]
    fn a_disabled_mod_is_not_loaded() {
        let planned = decided("[[mods]]\npath = \"a.dll\"\nenabled = false\n", &["a.dll"]);
        assert_eq!(planned[0].action, Action::Disabled);
        assert_eq!(summaries(&planned), ["mod a: disabled"]);
    }

    #[test]
    fn a_dependent_of_a_disabled_mod_is_skipped() {
        let planned = decided(
            r#"
            [[mods]]
            path = "base.dll"
            order = 1
            enabled = false

            [[mods]]
            path = "top.asi"
            order = 2
            requires = ["base.dll"]
            "#,
            &["base.dll", "top.asi"],
        );
        assert_eq!(
            names(&planned),
            ["base.dll", "top.asi"],
            "the disabled mod keeps its position in the list"
        );
        assert_eq!(planned[0].action, Action::Disabled);
        assert_eq!(
            planned[1].action,
            Action::Skipped("requires base.dll (disabled)".to_owned())
        );
        assert_eq!(
            summaries(&planned),
            [
                "mod base: disabled",
                "mod top: skipped requires base.dll (disabled)"
            ]
        );
    }

    #[test]
    fn a_dependent_of_a_missing_mod_is_skipped() {
        let planned = decided(
            r#"
            [[mods]]
            path = "top.asi"
            requires = ["gone.dll"]
            "#,
            &["top.asi"],
        );
        assert_eq!(
            planned[0].action,
            Action::Skipped("requires gone.dll (not found)".to_owned())
        );
    }

    #[test]
    fn a_manifested_file_that_is_not_on_disk_is_skipped() {
        let planned = decided(
            "[[mods]]\npath = \"gone.dll\"\nversion = \"1.0\"\n",
            &["other.dll"],
        );
        assert_eq!(names(&planned), ["gone.dll", "other.dll"]);
        assert_eq!(
            planned[0].action,
            Action::Skipped("file not found in the mods folders".to_owned())
        );
        assert_eq!(planned[0].version.as_deref(), Some("1.0"));
        assert_eq!(planned[1].action, Action::Load);
    }

    #[test]
    fn a_dependent_of_a_manifested_file_that_is_missing_is_skipped() {
        let planned = decided(
            r#"
            [[mods]]
            path = "base.dll"
            order = 1

            [[mods]]
            path = "top.asi"
            order = 2
            requires = ["base.dll"]
            "#,
            &["top.asi"],
        );
        assert_eq!(
            planned.iter().map(|p| &p.action).collect::<Vec<_>>(),
            [
                &Action::Skipped("file not found in the mods folders".to_owned()),
                &Action::Skipped("requires base.dll (skipped)".to_owned())
            ]
        );
    }

    #[test]
    fn a_dependency_loads_before_its_dependent() {
        let planned = decided(
            r#"
            [[mods]]
            path = "top.asi"
            order = 1
            requires = ["base.dll"]

            [[mods]]
            path = "base.dll"
            order = 100
            "#,
            &["top.asi", "base.dll"],
        );
        assert_eq!(
            names(&planned),
            ["base.dll", "top.asi"],
            "requires overrides order"
        );
        assert!(planned.iter().all(|p| p.action == Action::Load));
    }

    #[test]
    fn a_dependency_must_name_another_entry() {
        let planned = decided(
            "[[mods]]\npath = \"top.asi\"\norder = 1\nrequires = [\"base.dll\"]\n",
            &["top.asi", "base.dll", "a.dll"],
        );
        assert_eq!(
            planned[0].action,
            Action::Skipped("requires base.dll (not found)".to_owned()),
            "a file the manifest does not list is not an entry"
        );
        assert_eq!(
            names(&planned),
            ["top.asi", "a.dll", "base.dll"],
            "the listed mod keeps its listed position; unlisted files follow alphabetically"
        );
    }

    #[test]
    fn a_dependency_cycle_is_refused_with_the_mods_in_it() {
        let manifest = parse(
            r#"
            [[mods]]
            path = "a.dll"
            requires = ["b.dll"]

            [[mods]]
            path = "b.dll"
            requires = ["c.dll"]

            [[mods]]
            path = "c.dll"
            requires = ["a.dll"]
            "#,
        )
        .unwrap();
        let scanned: Vec<PathBuf> = ["a.dll", "b.dll", "c.dll"]
            .iter()
            .map(PathBuf::from)
            .collect();
        let error = plan(&manifest, &scanned).expect_err("a cycle is refused");
        let PlanError::Cycle { mods } = &error;
        assert_eq!(mods, &["a.dll", "b.dll", "c.dll"]);
        assert!(error.to_string().starts_with("dependency cycle: a.dll"));
    }

    #[test]
    fn a_self_dependency_is_a_cycle_too() {
        let manifest = parse("[[mods]]\npath = \"a.dll\"\nrequires = [\"a.dll\"]\n").unwrap();
        let error = plan(&manifest, &[PathBuf::from("a.dll")])
            .expect_err("a self-dependency is refused");
        assert!(error.to_string().contains("a.dll -> a.dll"), "{error}");
    }

    #[test]
    fn a_disabled_entry_whose_file_is_missing_is_still_disabled() {
        let planned = decided(
            r#"
            [[mods]]
            path = "base.dll"
            order = 1
            enabled = false

            [[mods]]
            path = "top.asi"
            order = 2
            requires = ["base.dll"]
            "#,
            &["top.asi"],
        );
        // `base.dll` is not on disk, but is disabled: "disabled" is the
        // manifest's decision and wins over "not found".
        assert_eq!(planned[0].action, Action::Disabled);
        assert_eq!(
            planned[1].action,
            Action::Skipped("requires base.dll (disabled)".to_owned())
        );
    }

    #[test]
    fn summary_lines_say_what_happened_in_one_line() {
        assert_eq!(Action::Load.summary("shvi"), "mod shvi: loaded");
        assert_eq!(Action::Disabled.summary("shvi"), "mod shvi: disabled");
        assert_eq!(
            Action::Skipped("requires base.dll (disabled)".to_owned()).summary("shvi"),
            "mod shvi: skipped requires base.dll (disabled)"
        );
    }

    #[test]
    fn read_takes_the_first_folder_with_a_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path().join("game");
        let user = tmp.path().join("user");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::create_dir_all(&user).unwrap();
        let dirs = [game.clone(), user.clone()];
        assert!(matches!(read(&dirs), Found::Absent));

        std::fs::write(user.join(FILE_NAME), "[[mods]]\npath = \"user.dll\"\n").unwrap();
        match read(&dirs) {
            Found::Valid { path, manifest } => {
                assert_eq!(path, user.join(FILE_NAME));
                assert_eq!(manifest.entries[0].path, "user.dll");
            }
            _ => panic!("the user folder's manifest is read when the game folder has none"),
        }

        std::fs::write(game.join(FILE_NAME), "[[mods]]\npath = \"game.dll\"\n").unwrap();
        match read(&dirs) {
            Found::Valid { path, manifest } => {
                assert_eq!(path, game.join(FILE_NAME));
                assert_eq!(manifest.entries[0].path, "game.dll");
            }
            _ => panic!("the game folder's manifest wins"),
        }
    }

    #[test]
    fn read_reports_an_unusable_manifest_as_one_line() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(FILE_NAME), "[[mods]]\npath = \n").unwrap();
        match read(&[tmp.path().to_path_buf()]) {
            Found::Invalid(reason) => {
                assert!(reason.contains(FILE_NAME), "{reason}");
                assert!(!reason.contains('\n'), "one log line: {reason:?}");
            }
            _ => panic!("an unparsable manifest is invalid"),
        }
    }
}
