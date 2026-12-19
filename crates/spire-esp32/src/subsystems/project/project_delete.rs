// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! What "delete this project" unlinks, and what it refuses.
//!
//! A project's graph is one per-project SeleneDB store (`<root>/.spire/data`), beside its logs and
//! snapshots under `<root>/.spire`. Every project-owned record lives in that one store: the Project
//! node, file and build nodes, the AppSpec and composition decompositions, the project's own
//! component specs, design records and edit history (see `CoordinatorActor::handle_project_open`).
//! So the complete prune is the directory, not a walk of the name/scope-keyed nodes inside it.
//!
//! Two other stores are shared and must never be touched here: the user-level knowledge store
//! (`~/.spire/knowledge`, corpus-keyed — RAG, platform/capability seeds, intents) and the component
//! library's store (`<libraryRoot>/.spire/data`, every application's component provenance). A delete
//! aimed at either is a refusal, beside the filesystem root and the user's home directory.

use std::path::{Path, PathBuf};

/// Whether two roots name the same directory — canonicalised when they exist, compared literally
/// otherwise. The same rule as `CoordinatorActor::same_root`, kept here so this module stands alone.
fn same_root(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    canon(a) == canon(b)
}

/// The directories `project/delete` removes for `root`, or why it refuses.
///
/// `files == false` (the default) removes only `<root>/.spire` — the graph store, logs and
/// snapshots — and leaves the source tree. `files == true` adds the project directory itself, listed
/// last so a refusal returns before anything is unlinked.
///
/// A root that does not exist yields no targets: there is nothing to unlink, and a repeated delete
/// is therefore a no-op rather than an error.
pub fn delete_targets(root: &Path, files: bool) -> Result<Vec<PathBuf>, String> {
    if same_root(root, Path::new("/")) {
        return Err("Refusing to delete the filesystem root".to_string());
    }
    if let Some(home) = std::env::var_os("HOME") {
        if !home.is_empty() && same_root(root, Path::new(&home)) {
            return Err("Refusing to delete your home directory".to_string());
        }
    }
    if same_root(root, &crate::library::library_root()) {
        return Err(
            "Refusing to delete the component library: its store is shared by every project"
                .to_string(),
        );
    }
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut targets = vec![root.join(".spire")];
    if files {
        targets.push(root.to_path_buf());
    }
    Ok(targets)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_filesystem_root_is_refused() {
        assert!(delete_targets(Path::new("/"), false).is_err());
    }

    #[test]
    fn a_missing_root_has_nothing_to_remove() {
        let root = tempfile::tempdir()
            .expect("a temp root")
            .path()
            .join("gone");
        assert!(delete_targets(&root, false).expect("no refusal").is_empty());
    }

    #[test]
    fn metadata_only_lists_the_spire_dir_and_files_adds_the_root() {
        let root = tempfile::tempdir().expect("a temp root");
        let meta = delete_targets(root.path(), false).expect("allowed");
        assert_eq!(meta, vec![root.path().join(".spire")]);
        let all = delete_targets(root.path(), true).expect("allowed");
        assert_eq!(
            all,
            vec![root.path().join(".spire"), root.path().to_path_buf()]
        );
    }

    #[test]
    fn the_component_library_root_is_refused() {
        let root = crate::library::library_root();
        assert!(delete_targets(&root, false).is_err());
        assert!(delete_targets(&root, true).is_err());
    }

    #[test]
    fn the_home_directory_is_refused() {
        if let Some(home) = std::env::var_os("HOME") {
            if !home.is_empty() {
                assert!(delete_targets(Path::new(&home), false).is_err());
            }
        }
    }
}
