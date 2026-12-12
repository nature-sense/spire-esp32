// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **Where this machine keeps the tools this application shells out to.**
//!
//! Twice now a build stopped on something the process could not find, and both times the message
//! named neither the tool nor where it had looked:
//!
//!  * a host test refused at `cmake` because the process had no `cmake` on `PATH`; and
//!  * a session decided the Rust toolchain was not installed at all, because `which rustc` in a
//!    non-interactive shell answered "not found" — while `/opt/homebrew/bin/rustc` sat there and a
//!    login shell's `PATH` would have found it.
//!
//! The second one is the rule this module is written to: **a process does not inherit a person's
//! shell.** A GUI launch (VS Code, a daemon, a `systemd` unit) gets a short `PATH` — `/usr/bin:/bin`
//! and little else — so a tool that is installed, and that the person runs every day, is invisible.
//! So the search is not `$PATH` alone: it is `$PATH`, then Homebrew's two prefixes, then the Rust
//! toolchain's own directories, which is exactly where this repository's two toolchains live.
//!
//! What this module answers is *where* — never *install it for me*. [`resolve_program`] is used by
//! the build modules so that a command runs through the copy that was found; [`environment_report`]
//! is what startup logs and `SystemActor`'s status carries, so a missing dependency is a sentence a
//! person can read rather than a link error they cannot.

use std::path::{Path, PathBuf};

use serde::Serialize;

/// The host tools a build or a host test invokes by name.
///
/// Four, and each one is a real path through this tree:
///
///  * `cmake` and `ctest` — a component's host test (`CMakeLists.txt` beside it, and the suite
///    runner the gate reads the result from);
///  * `cargo` and `rustc` — this application's own toolchain, and what its test suites are run with.
///
/// The ESP-IDF toolchain is deliberately not here: it is not a program on `PATH` but an install
/// found by [`crate::build::idf_env::resolve_idf_install`], and a report that listed `idf.py` beside
/// `cmake` would be asking a person to install the wrong thing.
pub const REQUIRED_TOOLS: &[&str] = &["cmake", "ctest", "cargo", "rustc"];

/// Whether `path` is a file this process may execute.
fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// The `PATH` a process was given, split into directories.
///
/// An absent or empty `PATH` is no directories at all rather than a current-directory entry: a
/// build that ran whatever `cmake` happened to be in the project directory would be worse than one
/// that refused.
pub fn path_dirs_with(path_env: Option<&str>) -> Vec<PathBuf> {
    let Some(path) = path_env.filter(|p| !p.is_empty()) else {
        return Vec::new();
    };
    std::env::split_paths(path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .collect()
}

/// The directories a short `PATH` leaves out, in the order a person would look.
///
/// Homebrew first — it is the *system* install of these tools on macOS, and `/usr/local/bin` is the
/// same prefix on an Intel Mac — then `~/.cargo/bin`, then every rustup toolchain's `bin` (a rustup
/// install puts neither `cargo` nor `rustc` in `~/.cargo/bin`; it puts *shims* there, and a
/// toolchain-driven build may want the toolchain's own copy).
///
/// Split out from [`extra_search_dirs`] so a test can plant a tool in a temporary home and prove it
/// is found.
pub fn extra_search_dirs_with(home: Option<PathBuf>) -> Vec<PathBuf> {
    let mut dirs = vec![
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    if let Some(home) = home {
        dirs.push(home.join(".cargo").join("bin"));
        // `~/.rustup/toolchains/<toolchain>/bin` — the same tool in each; any one will do.
        if let Ok(entries) = std::fs::read_dir(home.join(".rustup").join("toolchains")) {
            let mut toolchains: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path().join("bin"))
                .filter(|bin| bin.is_dir())
                .collect();
            toolchains.sort();
            dirs.extend(toolchains);
        }
    }
    dirs
}

/// [`extra_search_dirs_with`] for this machine's home directory.
pub fn extra_search_dirs() -> Vec<PathBuf> {
    extra_search_dirs_with(dirs::home_dir())
}

/// The first directory in `dirs` holding an executable `tool`.
pub fn locate_in(dirs: &[PathBuf], tool: &str) -> Option<PathBuf> {
    dirs.iter()
        .map(|dir| dir.join(tool))
        .find(|candidate| is_executable(candidate))
}

/// Where one tool was found, and whether the process could have found it itself.
///
/// `on_path` is the half that matters: a tool found *off* `PATH` is installed, and the build will
/// work because [`resolve_program`] uses the path — but a person who runs the tool by hand in the
/// same environment still will not, and that is worth saying out loud.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolLocation {
    /// The program's name, as a command spells it.
    pub tool: String,
    /// Whether an executable copy was found anywhere.
    pub found: bool,
    /// The absolute path of the copy that will be used, when one was found.
    pub path: Option<String>,
    /// Whether the copy is on the process's own `PATH`.
    pub on_path: bool,
}

/// Where one tool is, searched in `path_env` and then the extra directories.
pub fn tool_location_with(
    tool: &str,
    path_env: Option<&str>,
    home: Option<PathBuf>,
) -> ToolLocation {
    let on_path = locate_in(&path_dirs_with(path_env), tool);
    let located = on_path
        .clone()
        .or_else(|| locate_in(&extra_search_dirs_with(home), tool));
    ToolLocation {
        tool: tool.to_string(),
        found: located.is_some(),
        path: located.map(|path| path.to_string_lossy().to_string()),
        on_path: on_path.is_some(),
    }
}

/// The environment, as found — the report startup logs and the status carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnvironmentReport {
    /// Whether every required tool was found *and* an ESP-IDF install was found.
    ///
    /// Not a gate. A machine with no `ctest` can still write a composition and search the graph;
    /// what fails is the operation that needed the tool, and it says so itself.
    pub success: bool,
    /// One entry per required tool, in [`REQUIRED_TOOLS`]' order.
    pub tools: Vec<ToolLocation>,
    /// The tools that were found nowhere — the reason a build would stop at `Failed to execute`.
    pub missing: Vec<String>,
    /// The tools that are installed but not on this process's `PATH`.
    pub off_path: Vec<String>,
    /// The ESP-IDF install's `IDF_PATH`, when one was found.
    pub idf_path: Option<String>,
    /// A plain-language summary — the line that turns "the build failed" into "your machine has
    /// no cmake in this process's PATH".
    pub detail: String,
}

/// Search for every required tool plus the ESP-IDF install — with explicit inputs, so the search is
/// testable without touching this machine's environment.
pub fn environment_report_with(
    path_env: Option<&str>,
    home: Option<PathBuf>,
    idf_path: Option<PathBuf>,
) -> EnvironmentReport {
    environment_report_for_with(REQUIRED_TOOLS, path_env, home, idf_path)
}

/// [`environment_report_with`] for a **stated** tool list.
///
/// The list is a parameter because the tools are not all equally testable: this machine really does
/// have `cmake` under a Homebrew prefix, so a test that asserted "cmake is missing" with an empty
/// `PATH` would be asserting something false about a working machine. A test names a tool that
/// cannot exist, and the search is the same search.
pub fn environment_report_for_with(
    required: &[&str],
    path_env: Option<&str>,
    home: Option<PathBuf>,
    idf_path: Option<PathBuf>,
) -> EnvironmentReport {
    let tools: Vec<ToolLocation> = required
        .iter()
        .map(|tool| tool_location_with(tool, path_env, home.clone()))
        .collect();
    let missing: Vec<String> = tools
        .iter()
        .filter(|tool| !tool.found)
        .map(|tool| tool.tool.clone())
        .collect();
    let off_path: Vec<String> = tools
        .iter()
        .filter(|tool| tool.found && !tool.on_path)
        .map(|tool| tool.tool.clone())
        .collect();

    let mut notes: Vec<String> = Vec::new();
    for tool in &tools {
        if tool.on_path {
            continue;
        }
        match &tool.path {
            Some(path) => notes.push(format!(
                "`{}` is at {} but not on this process's PATH",
                tool.tool, path
            )),
            None => notes.push(format!("`{}` was not found", tool.tool)),
        }
    }
    if idf_path.is_none() {
        let tools_path = home
            .clone()
            .unwrap_or_else(|| PathBuf::from("$HOME"))
            .join(crate::build::idf_env::DEFAULT_TOOLS_PATH_DIR);
        notes.push(format!(
            "no ESP-IDF install was found (looked at {})",
            crate::build::idf_env::looked_at(&tools_path)
        ));
    }

    let detail = if notes.is_empty() {
        "every build dependency is on PATH and an ESP-IDF install was found".to_string()
    } else {
        notes.join("; ")
    };

    EnvironmentReport {
        success: missing.is_empty() && idf_path.is_some(),
        tools,
        missing,
        off_path,
        idf_path: idf_path.map(|path| path.to_string_lossy().to_string()),
        detail,
    }
}

/// [`environment_report_with`] for this process: its `PATH`, its home, and whatever
/// [`crate::build::idf_env::resolve_idf_install`] finds.
pub fn environment_report() -> EnvironmentReport {
    let idf_path = crate::build::idf_env::resolve_idf_install().map(|install| install.idf_path);
    environment_report_with(
        std::env::var("PATH").ok().as_deref(),
        dirs::home_dir(),
        idf_path,
    )
}

/// The command to run for `program`: its bare name when the process can already find it, and the
/// absolute path found off `PATH` when it cannot.
///
/// Returning the bare name in the first case is deliberate — a `BuildOutput.command` that read
/// `/usr/local/bin/cmake -S .` on one machine and `cmake -S .` on another would make two runs look
/// different for no reason. The absolute path is only a repair, and only when there is something to
/// repair.
pub fn resolve_program_with(
    program: &str,
    path_env: Option<&str>,
    home: Option<PathBuf>,
) -> String {
    if locate_in(&path_dirs_with(path_env), program).is_some() {
        return program.to_string();
    }
    locate_in(&extra_search_dirs_with(home), program)
        .map(|path| path.to_string_lossy().to_string())
        .unwrap_or_else(|| program.to_string())
}

/// [`resolve_program_with`] for this process.
pub fn resolve_program(program: &str) -> String {
    resolve_program_with(
        program,
        std::env::var("PATH").ok().as_deref(),
        dirs::home_dir(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plant an executable file, the way an installed tool looks.
    fn write_tool(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir).expect("the tool's directory");
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\n").expect("the tool");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&path).expect("metadata").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&path, perms).expect("the executable bit");
        }
    }

    /// The case the module exists for: a tool in a Homebrew-structured prefix that the process's `PATH`
    /// never mentions. `cargo` is the real one on a macOS machine whose `PATH` is VS Code's.
    #[test]
    fn a_tool_off_path_is_found_and_says_where() {
        let home = tempfile::tempdir().expect("a home");
        let empty_path = tempfile::tempdir().expect("a PATH directory");
        let cargo_bin = home.path().join(".cargo").join("bin");
        write_tool(&cargo_bin, "spire-test-tool");

        let location = tool_location_with(
            "spire-test-tool",
            Some(&empty_path.path().to_string_lossy()),
            Some(home.path().to_path_buf()),
        );

        assert!(location.found, "{location:?}");
        assert!(!location.on_path, "{location:?}");
        assert_eq!(
            location.path.as_deref(),
            Some(cargo_bin.join("spire-test-tool").to_string_lossy().as_ref())
        );
    }

    /// A tool on `PATH` is used bare: the command a person reads stays the one they typed.
    #[test]
    fn a_tool_on_path_is_used_bare() {
        let path_dir = tempfile::tempdir().expect("a PATH directory");
        write_tool(path_dir.path(), "spire-path-tool");
        let path_env = path_dir.path().to_string_lossy().to_string();

        let location = tool_location_with("spire-path-tool", Some(&path_env), None);
        assert!(location.found && location.on_path, "{location:?}");
        assert_eq!(
            resolve_program_with("spire-path-tool", Some(&path_env), None),
            "spire-path-tool"
        );

        // The same tool found only off PATH is invoked through the path that was found.
        let home = tempfile::tempdir().expect("a home");
        let cargo_bin = home.path().join(".cargo").join("bin");
        write_tool(&cargo_bin, "spire-path-tool");
        let off_path =
            resolve_program_with("spire-path-tool", None, Some(home.path().to_path_buf()));
        assert_ne!(off_path, "spire-path-tool", "{off_path}");
        assert!(off_path.ends_with("spire-path-tool"), "{off_path}");
    }

    /// A missing tool is named in the report, and the report says so in words.
    ///
    /// The tool is one that cannot exist: this machine really does have `cmake` under a Homebrew
    /// prefix, and a test that asserted otherwise would be testing the machine rather than the code.
    #[test]
    fn a_missing_tool_is_named() {
        let empty_path = tempfile::tempdir().expect("a PATH directory");
        let home = tempfile::tempdir().expect("a home");
        let report = environment_report_for_with(
            &["spire-absent-tool"],
            Some(&empty_path.path().to_string_lossy()),
            Some(home.path().to_path_buf()),
            None,
        );

        assert!(!report.success);
        assert_eq!(report.missing, vec!["spire-absent-tool".to_string()]);
        assert!(
            report.detail.contains("`spire-absent-tool` was not found"),
            "{}",
            report.detail
        );
        assert!(
            report.detail.contains("no ESP-IDF install was found"),
            "{}",
            report.detail
        );
    }

    /// A tool found off `PATH` is reported as installed-but-invisible, not as missing.
    #[test]
    fn an_off_path_tool_is_not_missing() {
        let home = tempfile::tempdir().expect("a home");
        let empty_path = tempfile::tempdir().expect("a PATH directory");
        let cargo_bin = home.path().join(".cargo").join("bin");
        write_tool(&cargo_bin, "spire-off-path-tool");

        let report = environment_report_for_with(
            &["spire-off-path-tool"],
            Some(&empty_path.path().to_string_lossy()),
            Some(home.path().to_path_buf()),
            Some(home.path().join("esp-idf")),
        );

        assert!(report.missing.is_empty(), "{report:?}");
        assert_eq!(
            report.off_path,
            vec!["spire-off-path-tool".to_string()],
            "{report:?}"
        );
        assert_eq!(
            report.tools[0].path.as_deref(),
            Some(
                cargo_bin
                    .join("spire-off-path-tool")
                    .to_string_lossy()
                    .as_ref()
            )
        );
        assert!(report.success, "{report:?}");
        assert!(
            report.detail.contains("not on this process's PATH"),
            "{}",
            report.detail
        );
    }

    /// A found install is recorded in the report, and does not make the missing tools disappear.
    #[test]
    fn a_found_idf_install_is_recorded() {
        let path_dir = tempfile::tempdir().expect("a PATH directory");
        let home = tempfile::tempdir().expect("a home");
        let idf = home.path().join("esp-idf");

        let report = environment_report_for_with(
            &["spire-absent-tool"],
            Some(&path_dir.path().to_string_lossy()),
            Some(home.path().to_path_buf()),
            Some(idf.clone()),
        );

        assert_eq!(
            report.idf_path.as_deref(),
            Some(idf.to_string_lossy().as_ref())
        );
        assert!(
            !report.detail.contains("no ESP-IDF install was found"),
            "{}",
            report.detail
        );
        // The tool is still missing — the report is a list, not a verdict.
        assert_eq!(report.missing, vec!["spire-absent-tool".to_string()]);
    }

    /// An empty `PATH` is no directories, never the current directory.
    #[test]
    fn an_empty_path_is_no_directories() {
        assert!(path_dirs_with(None).is_empty());
        assert!(path_dirs_with(Some("")).is_empty());
    }
}
