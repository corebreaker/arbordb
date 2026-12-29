//! The imports of a scope stand in four groups, with a blank line between two of them: the standard library,
//! the external crates, the crates of the project, then what is local.
//!
//! rustfmt cannot hold them: it puts the crates of the project among the external ones, or leaves all as it is written.
//! So the sources are read here, line by line, as rustfmt lays them out: an import begins a line,
//! and a scope ends at the first line that is less indented than its imports.
//! The examples of the docs, those of the README included, follow the same order.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// What is wrong with an import that follows one of a later group,
/// or one of its own group that is behind a `#[cfg(…)]`, where it is not.
const OUT_OF_ORDER: &str = "stands after an import that it goes before";

/// What is wrong with an import that begins a group, or that is behind a `#[cfg(…)]`, right below another one.
const NOT_APART: &str = "has no blank line before it";

/// Where an import takes its names from, in the order of the groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    /// The standard library.
    Standard,
    /// A crate that the project depends on.
    External,
    /// A crate of the project.
    Project,
    /// The crate at hand, a module that the file declares, or one of its types.
    Local,
}

impl Group {
    /// The group of an import of `path`, in a file that declares `modules`.
    fn of(path: &str, modules: &[&str]) -> Self {
        match first_name(path) {
            "std" | "core" | "alloc" | "proc_macro" => Self::Standard,
            "arbordb" | "arbordb_derive" => Self::Project,
            "crate" | "super" | "self" => Self::Local,
            name if modules.contains(&name) || name.starts_with(char::is_uppercase) => Self::Local,
            _ => Self::External,
        }
    }
}

/// The first name that `code` holds.
fn first_name(code: &str) -> &str {
    let ends_a_name = |letter: char| !letter.is_alphanumeric() && letter != '_';

    code.trim_start_matches(ends_a_name).split(ends_a_name).next().unwrap()
}

/// The name of the module that `line` declares, if it declares one.
fn declared_module(line: &str) -> Option<&str> {
    let (visibility, module) = line.split_once("mod ")?;
    let visibility = visibility.trim();

    (visibility.is_empty() || visibility.starts_with("pub")).then(|| first_name(module))
}

/// The imports of `lines` that are out of place: the number of the line of each, and what is wrong with it.
///
/// A re-export (`pub use`) is no import.
fn misplaced(lines: &[&str]) -> Vec<(usize, &'static str)> {
    let modules: Vec<&str> = lines.iter().filter_map(|line| declared_module(line)).collect();
    let mut found = Vec::new();

    // The last import of each scope that is still open, by how far its imports are indented.
    let mut scopes = BTreeMap::new();
    let mut is_apart = true;
    let mut is_gated = false;
    let mut is_attribute = false;

    for (at, line) in lines.iter().enumerate() {
        let code = line.trim_start();
        let indent = line.len() - code.len();

        if code.is_empty() {
            is_apart = true;
            continue;
        }

        scopes.retain(|depth, _| *depth <= indent);

        // The comments and the attributes of an import stand between it and the blank line.
        // An attribute may take several lines, down to that of its `]`.
        is_attribute |= code.starts_with("#[");
        if is_attribute || code.starts_with("//") {
            is_gated |= code.starts_with("#[cfg(");
            is_attribute &= !code.contains(']');
            continue;
        }

        if let Some(path) = code.strip_prefix("use ") {
            let place = (Group::of(path, &modules), is_gated);

            match scopes.insert(indent, place) {
                Some(before) if before > place => found.push((at + 1, OUT_OF_ORDER)),
                Some(before) if !is_apart && (before < place || is_gated) => found.push((at + 1, NOT_APART)),
                _ => {}
            }
        }

        is_apart = false;
        is_gated = false;
    }

    found
}

/// The imports of a file that are out of place, in its code and in the examples of its docs.
/// A Markdown file holds docs alone.
fn misplaced_in_file(text: &str, is_markdown: bool) -> Vec<(usize, &'static str)> {
    let lines: Vec<&str> = text.lines().collect();
    let (mut found, docs) = if is_markdown {
        (Vec::new(), lines)
    } else {
        (misplaced(&lines), lines.iter().map(|line| docs_of(line)).collect())
    };

    // A fence begins an example, and the next one ends it: every second piece is one, whose scopes are its own.
    let mut above = 0;
    for (at, piece) in docs.split(|line| line.trim_start().starts_with("```")).enumerate() {
        if at % 2 == 1 {
            let code: Vec<&str> = piece.iter().map(|line| shown(line)).collect();
            found.extend(misplaced(&code).into_iter().map(|(line, wrong)| (above + line, wrong)));
        }

        above += piece.len() + 1;
    }

    found
}

/// What `line` holds of the docs of a source: nothing, if it is a line of code.
fn docs_of(line: &str) -> &str {
    let line = line.trim_start();
    let docs = line
        .strip_prefix("//!")
        .or_else(|| line.strip_prefix("///"))
        .unwrap_or_default();

    docs.strip_prefix(' ').unwrap_or(docs)
}

/// The code of a line of an example, without the mark that hides it from the docs, if it has one.
fn shown(line: &str) -> &str {
    match line {
        "#" => "",
        _ => line.strip_prefix("# ").unwrap_or(line),
    }
}

/// The sources of the crates of the workspace that stands in the folder `root`, and its README.
fn files_of(root: &Path) -> Vec<PathBuf> {
    let mut files = vec![root.join("README.md")];
    let mut folders = vec![root.join("crates")];

    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                files.push(path);
            }
        }
    }

    files.sort();
    files
}

#[test]
fn each_import_of_the_project_stands_in_its_group() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap();
    let files = files_of(root);

    // Nothing is out of place in a file that is not read.
    for name in ["README.md", "arbordb/tests/imports.rs", "derive/src/lib.rs"] {
        assert!(files.iter().any(|path| path.ends_with(name)), "{name} is not read");
    }

    let mut found = Vec::new();
    for path in files {
        let text = fs::read_to_string(&path).unwrap();
        let name = path.strip_prefix(root).unwrap().display();
        for (line, wrong) in misplaced_in_file(&text, path.extension().unwrap() == "md") {
            found.push(format!("{name}:{line}: the import {wrong}"));
        }
    }

    assert!(
        found.is_empty(),
        "the imports of a scope go in four groups, with a blank line between two of them: the standard library, \
         the external crates, the crates of the project, then what is local; \
         one behind a `#[cfg(…)]` ends its group, after a blank line\n{}",
        found.join("\n"),
    );
}

/// An import of each group, in their order.
const ONE_OF_EACH: [&str; 4] = [
    "use std::fs;",
    "use redb::Key;",
    "use arbordb::ArborDb;",
    "use crate::AKey;",
];

#[test]
fn a_group_follows_those_before_it_after_a_blank_line() {
    for (at, later) in ONE_OF_EACH.iter().enumerate() {
        for earlier in &ONE_OF_EACH[..at] {
            assert_eq!(misplaced(&[earlier, "", later]), []);
            assert_eq!(misplaced(&[earlier, later]), [(2, NOT_APART)]);
            assert_eq!(misplaced(&[later, "", earlier]), [(3, OUT_OF_ORDER)]);
        }

        // Within a group, a blank line may stand anywhere, or nowhere.
        assert_eq!(misplaced(&[later, later, "", later]), []);
    }
}

#[test]
fn an_import_behind_a_cfg_ends_its_group_after_a_blank_line() {
    let [_, external, project, _] = ONE_OF_EACH;
    let cfg = r#"#[cfg(feature = "permissions")]"#;

    let in_order = [external, "", cfg, external, "", cfg, external, "", project];
    assert_eq!(misplaced(&in_order), []);
    assert_eq!(misplaced(&[external, cfg, external]), [(3, NOT_APART)]);
    assert_eq!(misplaced(&[cfg, external, cfg, external]), [(4, NOT_APART)]);
    assert_eq!(misplaced(&[cfg, external, "", external]), [(4, OUT_OF_ORDER)]);

    let on_several_lines = [external, "", "#[cfg(any(", "unix,", "))] // Why.", project, "", project];
    assert_eq!(misplaced(&on_several_lines), [(8, OUT_OF_ORDER)]);

    // Any other attribute leaves an import among the others, and so does a comment.
    // Neither is a blank line, nor hides the one above it.
    let among_others = [external, "// Why.", "#[allow(deprecated)]", external, external];
    assert_eq!(misplaced(&among_others), []);
    let below_one = [external, "", "// Why.", "#[allow(deprecated)]", project];
    assert_eq!(misplaced(&below_one), []);
    let below_none = [external, "// Why.", "#[allow(deprecated)]", project];
    assert_eq!(misplaced(&below_none), [(4, NOT_APART)]);
}

#[test]
fn an_import_goes_by_the_first_name_of_its_path() {
    for (group, paths) in [
        (Group::Standard, "std::fs; ::core::mem; alloc::vec; proc_macro::Span;"),
        (Group::External, "redb::{ ::redb::Key; proc_macro2::Span; standard::*;"),
        (Group::Project, "arbordb::{ ::arbordb::AData; arbordb_derive::AData;"),
        (Group::Local, "crate::AKey; super::*; self::read::ReadTxn;"),
        (Group::Local, "common::open; Answer::Reads;"),
    ] {
        for path in paths.split(' ') {
            assert_eq!(Group::of(path, &["common"]), group, "{path}");
        }
    }

    // The modules are those that the file declares, wherever it does, and whoever may see them.
    let import = "use common::open;";
    let external = "use redb::Key;";
    assert_eq!(misplaced(&[import, "", external, "// The mod common."]), []);
    for module in ["mod common;", "    pub(crate) mod common {"] {
        assert_eq!(misplaced(&[import, "", external, module]), [(3, OUT_OF_ORDER)]);
    }
}

#[test]
fn each_scope_has_groups_of_its_own() {
    let [_, external, project, local] = ONE_OF_EACH;

    // The one inside begins anew, and the one around it goes on once that one ends.
    let nested = [local, "", "mod tests {", "    use std::fs;", "}", "", external];
    assert_eq!(misplaced(&nested), [(7, OUT_OF_ORDER)]);

    let side_by_side = ["{", "    use crate::AKey;", "}", "{", "    use std::fs;", "}"];
    assert_eq!(misplaced(&side_by_side), []);

    // In a scope, a blank line alone parts two imports: neither the other lines of the first one,
    // nor a re-export, which may go anywhere.
    let on_several_lines = ["use redb::{", "    Key,", "};", project];
    assert_eq!(misplaced(&on_several_lines), [(4, NOT_APART)]);
    let around_a_re_export = [external, "", "pub use crate::AKey;", project];
    assert_eq!(misplaced(&around_a_re_export), [(4, NOT_APART)]);
}

#[test]
fn the_examples_of_the_docs_follow_the_order_too() {
    // A line that is hidden from the docs counts as any other, and the second example begins anew.
    let example = [
        "```",
        "# use redb::Key;",
        "# use std::fs;",
        "#",
        "use arbordb::ArborDb;",
        "```",
    ];
    let docs = [example, example].concat();
    let expected = [(3, OUT_OF_ORDER), (9, OUT_OF_ORDER)];
    assert_eq!(misplaced_in_file(&docs.join("\n"), true), expected);

    for mark in ["//!", "    ///"] {
        let source: Vec<String> = docs.iter().map(|line| format!("{mark} {line}")).collect();
        assert_eq!(misplaced_in_file(&source.join("\n"), false), expected);
    }

    // What stands out of the examples is no code.
    assert_eq!(misplaced_in_file("```\n```\nuse redb::Key;\nuse std::fs;", true), []);
}
