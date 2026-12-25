// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! The **ESP-IDF environment** — found, tested, and repaired.
//!
//! The IDF build module does no `PATH` surgery of its own: it runs `idf.py` and expects the
//! environment `export.sh` sets ([`super::idf`] says why, and `build/run-with-idf.sh` arranges it
//! for a launch). That is right for the *product* — Spire references an install this machine has
//! rather than inventing one — but it leaves the two things a person actually hits on a machine:
//!
//! * an install that is **present yet unusable** — `export.sh` aborts, or `idf.py` does not run — so
//!   the build fails for a reason that has nothing to do with the application;
//! * a process with **no environment at all**, which is what a bundle opened with `open` has — so a
//!   chip build fails there and works in the terminal, the worst version of this, because it makes
//!   the app look broken rather than the environment.
//!
//! Both are the app's to answer, so this module is the app's own doctor — and, when the process has
//! no environment, its supplier ([`install_for_build`]):
//!
//! * [`resolve_idf_install`] **finds** the install the way `run-with-idf.sh` does — `SPIRE_IDF_EXPORT`,
//!   then `IDF_PATH`, then `<tools>/esp-idf/<version>` — and the venv **by listing**, never by
//!   deriving its name. The derived name is what broke here (`idf5.5_py3.14_env`, not `py3.12`), and
//!   a name that is *found* cannot drift from a name that is *guessed*.
//! * [`doctor_idf_environment`] **tests** it: does `idf.py --version` run, does `export.sh` activate
//!   at all, and what do `idf_tools.py check` **and** `idf_tools.py export` say is missing — both,
//!   because they disagree about a tool that is only in `PATH`, and it is `export` that decides
//!   whether `export.sh` activates.
//! * [`repair_idf_environment`] **fixes** it: `idf_tools.py install` for exactly the tools the doctor
//!   named, then the doctor again.
//! * [`install_for_build`] is what the **build** path calls: the install to run in when this process
//!   carries no environment of its own, and `None` when a shell already arranged one — because an
//!   environment a person exported is theirs, and replacing it would be inventing an install rather
//!   than referencing one.
//!
//! Nothing here sources a shell to *build the environment*: the environment is **synthesised** in
//! Rust (the venv's python, the toolchain directories on `PATH`, `ESP_ROM_ELF_DIR`, and the
//! `ESP_IDF_VERSION` the component manager reads), the same fallback `run-with-idf.sh` uses.
//! `export.sh` is only ever *asked* to activate, in its own subshell, because whether it activates
//! is a fact worth reporting.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::generic_helpers::run_cmd_with_env;

/// The directory an ESP-IDF install and its tools live under when nothing overrides it.
pub const DEFAULT_TOOLS_PATH_DIR: &str = ".espressif";

/// An ESP-IDF install found on this machine, with the pieces a build needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdfInstall {
    /// The `IDF_PATH` — the install directory, holding `tools/idf.py` and `export.sh`.
    pub idf_path: PathBuf,
    /// The `IDF_TOOLS_PATH` — the directory holding `tools/`, `dist/` and `python_env/`.
    pub tools_path: PathBuf,
    /// The virtualenv IDF's python packages live in, when one was found.
    pub python_env: Option<PathBuf>,
}

impl IdfInstall {
    /// The real `idf.py` script, which the venv's python runs directly.
    pub fn idf_py(&self) -> PathBuf {
        self.idf_path.join("tools").join("idf.py")
    }

    /// `idf_tools.py` — the installer/checker the repair drives.
    pub fn idf_tools_py(&self) -> PathBuf {
        self.idf_path.join("tools").join("idf_tools.py")
    }

    /// The activation script whose failure started all of this.
    pub fn export_sh(&self) -> PathBuf {
        self.idf_path.join("export.sh")
    }

    /// The venv's python, or `None` when there is no venv (or it has no interpreter).
    ///
    /// `bin/python` on unix, `Scripts/python.exe` on Windows — checked rather than assumed, because
    /// the whole point of this module is not to assume.
    pub fn python(&self) -> Option<PathBuf> {
        let env = self.python_env.as_ref()?;
        for candidate in ["bin/python", "Scripts/python.exe"] {
            let path = env.join(candidate);
            if path.is_file() {
                return Some(path);
            }
        }
        None
    }

    /// The `esp-rom-elfs` directory `ESP_ROM_ELF_DIR` names — without it every `idf.py` configure
    /// prints a gdbinit warning (`esp_rom/gen_gdbinit.py`).
    pub fn esp_rom_elfs(&self) -> Option<PathBuf> {
        let pins = self.pinned_tool_versions();
        self.expand_pinned(&pins, "esp-rom-elfs", &[])
            .into_iter()
            .next()
    }

    /// The toolchain directories to prepend to `PATH`, in the order `export.sh` would have set them.
    ///
    /// Only the dirs that *exist*: an install with no `esp-clang` must not put a dead path in front
    /// of a working compiler. Each tool is resolved to the version **this install pins** in
    /// `tools/tools.json`, not to every version sharing the tools directory — two installs on one
    /// machine have two `xtensa-esp-elf` toolchains, and a v6.1 build that put the v5.5.5 compiler
    /// first is refused by `tool_version_check.cmake`.
    pub fn tool_bin_dirs(&self) -> Vec<PathBuf> {
        let pins = self.pinned_tool_versions();
        let mut dirs = Vec::new();
        dirs.extend(self.expand_pinned(&pins, "xtensa-esp-elf", &["xtensa-esp-elf", "bin"]));
        dirs.extend(self.expand_pinned(&pins, "riscv32-esp-elf", &["riscv32-esp-elf", "bin"]));
        dirs.extend(self.expand_pinned(&pins, "esp-clang", &["esp-clang", "bin"]));
        dirs.extend(self.expand_pinned(&pins, "ninja", &[]));
        dirs.extend(self.expand_pinned(&pins, "cmake", &["CMake.app", "Contents", "bin"]));
        dirs.extend(self.expand_pinned(&pins, "cmake", &["bin"]));
        // The venv's own `bin` — the parent of the interpreter `python()` found, so the macOS/unix
        // `bin` and the Windows `Scripts` case are one line rather than two that can disagree.
        if let Some(bin) = self
            .python()
            .and_then(|python| python.parent().map(Path::to_path_buf))
        {
            dirs.push(bin);
        }
        dirs.retain(|dir| dir.is_dir());
        dirs
    }

    /// The tool versions this install **requires**, as `tools.json` lists them — each tool's
    /// `versions` array is a preference list (e.g. cmake `4.0.3` before `3.22.1`).
    ///
    /// Empty when the install has no readable `tools.json`, which [`Self::expand_pinned`] treats as
    /// "no pins": a hand-made tree still resolves its toolchain rather than losing it.
    fn pinned_tool_versions(&self) -> HashMap<String, Vec<String>> {
        let source =
            std::fs::read_to_string(self.idf_path.join("tools").join("tools.json"))
                .unwrap_or_default();
        let Ok(json) = serde_json::from_str::<serde_json::Value>(&source) else {
            return HashMap::new();
        };
        let mut pins = HashMap::new();
        for tool in json
            .get("tools")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(name) = tool.get("name").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let versions: Vec<String> = tool
                .get("versions")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|version| {
                    version
                        .get("name")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                })
                .collect();
            if !versions.is_empty() {
                pins.insert(name.to_string(), versions);
            }
        }
        pins
    }

    /// Expand one tool against the versions this install pins, in `tools.json`'s order, and fall
    /// back to a glob when nothing pinned is installed (a tree without `tools.json`, or an install
    /// whose pinned version is not the one on disk).
    fn expand_pinned(
        &self,
        pins: &HashMap<String, Vec<String>>,
        tool: &str,
        tail: &[&str],
    ) -> Vec<PathBuf> {
        let root = self.tools_path.join("tools").join(tool);
        if let Some(versions) = pins.get(tool) {
            for version in versions {
                let found = expand(&root.join(version), tail);
                if !found.is_empty() {
                    return found;
                }
            }
        }
        let mut pattern = vec!["*"];
        pattern.extend_from_slice(tail);
        expand(&root, &pattern)
    }

    /// The `PATH` a build needs: the toolchain dirs, then whatever this process already had.
    ///
    /// The inherited `PATH` is kept (appended, not replaced) so the system tools IDF falls back to —
    /// `ccache`, `git` — still resolve.
    pub fn composed_path(&self) -> Option<String> {
        let dirs = self.tool_bin_dirs();
        if dirs.is_empty() {
            return None;
        }
        let mut parts: Vec<String> = dirs
            .iter()
            .map(|dir| dir.to_string_lossy().to_string())
            .collect();
        if let Some(inherited) = std::env::var_os("PATH") {
            parts.push(inherited.to_string_lossy().to_string());
        }
        Some(parts.join(if cfg!(windows) { ";" } else { ":" }))
    }

    /// The environment additions that make `idf.py` runnable without `export.sh`.
    ///
    /// Exactly what `run-with-idf.sh` synthesises, in Rust: `IDF_PATH`, `IDF_TOOLS_PATH`, the venv,
    /// `ESP_ROM_ELF_DIR`, `ESP_IDF_VERSION`, and the toolchain on `PATH`. `ESP_IDF_VERSION` is not
    /// decoration: `export.sh` exports it, and ESP-IDF 6.1's `idf-component-manager` coerces
    /// `os.getenv('ESP_IDF_VERSION')` and crashes on an unset value — without it `idf.py --version`
    /// fails in the synthesised environment.
    pub fn env(&self) -> Vec<(String, String)> {
        let mut env = vec![
            (
                "IDF_PATH".to_string(),
                self.idf_path.to_string_lossy().to_string(),
            ),
            (
                "IDF_TOOLS_PATH".to_string(),
                self.tools_path.to_string_lossy().to_string(),
            ),
        ];
        if let Some(python_env) = self.python_env.as_ref() {
            env.push((
                "IDF_PYTHON_ENV_PATH".to_string(),
                python_env.to_string_lossy().to_string(),
            ));
        }
        if let Some(rom) = self.esp_rom_elfs() {
            env.push((
                "ESP_ROM_ELF_DIR".to_string(),
                rom.to_string_lossy().to_string(),
            ));
        }
        if let Some(version) = esp_idf_version_of(&self.idf_path) {
            env.push(("ESP_IDF_VERSION".to_string(), version));
        }
        if let Some(path) = self.composed_path() {
            env.push(("PATH".to_string(), path));
        }
        env
    }

    /// The environment additions for a process whose plan already states `plan_env` — the plan's own
    /// entries **last**, so the plan wins.
    ///
    /// `IDF_TARGET` is the whole reason for the rule: it is a fact about the platform being built
    /// ([`super::idf`] point 1), so a machine that happens to have `IDF_TARGET` exported must not be
    /// able to move it. Reading the order off the vector rather than de-duplicating by hand also
    /// means the precedence is whatever `Command::env` does last-wins, which is one rule, not two.
    pub fn merge_env(&self, plan_env: &[(String, String)]) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> = self
            .env()
            .into_iter()
            .filter(|(key, _)| !plan_env.iter().any(|(planned, _)| planned == key))
            .collect();
        env.extend(plan_env.iter().cloned());
        env
    }

    /// The program and its first argument that run *this* install's `idf.py` with no shell and no
    /// shim: the venv's own python, on `tools/idf.py`. `None` when there is no venv interpreter.
    ///
    /// This is what `export.sh` arranges by putting the venv first on `PATH` — the script's shebang
    /// is `#!/usr/bin/env python`, so `idf.py` *by name* is really "whatever `python` means" — and
    /// what `run-with-idf.sh` has to write a shim for when it cannot arrange it. Naming both paths is
    /// the difference between running the install that was resolved and the one that happens to be
    /// first on this `PATH`.
    pub fn idf_py_invocation(&self) -> Option<(PathBuf, PathBuf)> {
        Some((self.python()?, self.idf_py()))
    }
}

/// Directory children of `root` whose name satisfies `pred`.
fn matching_dirs(root: &Path, pred: impl Fn(&str) -> bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if pred(name) {
                out.push(path);
            }
        }
    }
    out
}

/// Expand `root` against a path pattern where `"*"` matches any one directory level.
///
/// A tiny glob, on purpose: the patterns here are the fixed handful `export.sh` uses for its
/// toolchain directories, and a real glob crate would be a dependency bought for those strings.
fn expand(root: &Path, pattern: &[&str]) -> Vec<PathBuf> {
    match pattern.split_first() {
        None => {
            if root.is_dir() {
                vec![root.to_path_buf()]
            } else {
                Vec::new()
            }
        }
        Some((&"*", rest)) => {
            let mut out = Vec::new();
            if let Ok(entries) = std::fs::read_dir(root) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        out.extend(expand(&path, rest));
                    }
                }
            }
            out
        }
        Some((segment, rest)) => {
            let path = root.join(segment);
            if path.is_dir() {
                expand(&path, rest)
            } else {
                Vec::new()
            }
        }
    }
}

/// The numeric head of a version-named directory — `v6.10` → `[6, 10]`, `idf6.1_py3.14_env` →
/// `[6, 1]` — so "newest" is compared as numbers rather than as text.
///
/// The installer names installs `v<major>.<minor>[.<patch>]` and venvs
/// `idf<major>.<minor>_py<python>_env`. Sorted as strings, `v6.10` lands *before* `v6.2` (the `1`
/// sorts before the `2`), so a lexicographic "newest last" picks the older install — a bug hidden
/// only while the versions that coexist differ in the first digit. Reading the leading
/// dot-separated run as integers keeps `6.10` after `6.2`. `None` when the name carries no leading
/// numeric run, so a stray directory cannot outrank a real install.
fn version_key(name: &str) -> Option<Vec<u64>> {
    let rest = name
        .strip_prefix('v')
        .or_else(|| name.strip_prefix("idf"))
        .unwrap_or(name);
    let run: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let parts: Vec<u64> = run
        .split('.')
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().ok())
        .collect::<Option<_>>()?;
    (!parts.is_empty()).then_some(parts)
}

/// Sort version-named directories **newest first** by [`version_key`]: numbers, not text, so
/// `v6.10` beats `v6.2`; a name with no numeric run sorts last; equal keys fall back to the name
/// itself so the order is deterministic.
fn sort_newest_first(dirs: &mut [PathBuf]) {
    dirs.sort_by(|a, b| {
        let key = |path: &Path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .and_then(version_key)
        };
        match (key(a), key(b)) {
            (Some(a_key), Some(b_key)) => b_key.cmp(&a_key).then_with(|| b.cmp(a)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => b.cmp(a),
        }
    });
}

/// The `ESP_IDF_VERSION` an activation exports: `MAJOR.MINOR`, out of `tools/cmake/version.cmake`,
/// falling back to the version in the install directory's name (`v6.1` → `6.1`).
///
/// `export.sh` sets this (via `idf_tools.py get_idf_version`), and `idf-component-manager` reads it:
/// ESP-IDF 6.1's `3.1.x` coerces `os.getenv('ESP_IDF_VERSION')` and crashes on `None`, so a process
/// handed the synthesised environment must state it or `idf.py --version` fails.
fn esp_idf_version_of(idf_path: &Path) -> Option<String> {
    let cmake = std::fs::read_to_string(
        idf_path
            .join("tools")
            .join("cmake")
            .join("version.cmake"),
    )
    .unwrap_or_default();
    let part = |name: &str| {
        let prefix = format!("set({name} ");
        cmake
            .lines()
            .find_map(|line| line.trim().strip_prefix(prefix.as_str()))
            .map(|rest| rest.trim_end_matches(')').trim().to_string())
    };
    if let (Some(major), Some(minor)) = (part("IDF_VERSION_MAJOR"), part("IDF_VERSION_MINOR")) {
        return Some(format!("{major}.{minor}"));
    }
    // No `version.cmake`: read the version the installer named the directory (`v5.5.5` → `5.5`).
    let name = idf_path.file_name()?.to_string_lossy().to_string();
    let mut parts = name.trim_start_matches('v').split('.');
    let (major, minor) = (parts.next()?, parts.next()?);
    let digits = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    (digits(major) && digits(minor)).then(|| format!("{major}.{minor}"))
}

/// Push `name` unless it is already there — the check output names a tool once per section and the
/// error line names it again.
fn push_unique(list: &mut Vec<String>, name: &str) {
    let name = name.trim();
    if !name.is_empty() && !list.iter().any(|existing| existing == name) {
        list.push(name.to_string());
    }
}

/// Single-quote a path for `bash -c`, so a path with a space still works.
fn shell_quote(value: &Path) -> String {
    format!("'{}'", value.to_string_lossy().replace('\'', "'\\''"))
}

/// Every place an ESP-IDF install or venv is looked for, for a report that has to say where it
/// looked. The rule this project keeps learning: a gate that cannot run must name what it tried.
pub fn looked_at(tools_path: &Path) -> String {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("$HOME"));
    [
        "$SPIRE_IDF_EXPORT".to_string(),
        "$IDF_PATH".to_string(),
        tools_path
            .join("esp-idf")
            .join("<version>")
            .to_string_lossy()
            .to_string(),
        home.join(".espressif")
            .join("esp-idf")
            .join("<version>")
            .to_string_lossy()
            .to_string(),
    ]
    .join(", ")
}

/// **Find** the ESP-IDF install on this machine — or `None` when there is none.
///
/// Reads the process environment and the home directory; [`resolve_idf_install_with`] is the pure
/// half, so the search is testable against a temporary tree.
pub fn resolve_idf_install() -> Option<IdfInstall> {
    resolve_idf_install_with(
        std::env::var("IDF_PATH").ok(),
        std::env::var("IDF_TOOLS_PATH").ok(),
        std::env::var("IDF_PYTHON_ENV_PATH").ok(),
        std::env::var("SPIRE_IDF_EXPORT").ok(),
        dirs::home_dir(),
    )
}

/// The testable half of [`resolve_idf_install`]: same search, explicit inputs, no process state.
///
/// The order matters and is the order `run-with-idf.sh` tries: an explicit `SPIRE_IDF_EXPORT` (a
/// path to an `export.sh`, whose directory *is* the install), then `IDF_PATH`, then the newest
/// `<tools>/esp-idf/<version>` the installer wrote. Newest first because a machine with two installs
/// is a machine where the newer one is the one a person means.
pub fn resolve_idf_install_with(
    idf_path: Option<String>,
    tools_path: Option<String>,
    python_env: Option<String>,
    export_hint: Option<String>,
    home: Option<PathBuf>,
) -> Option<IdfInstall> {
    fn non_empty(value: String) -> Option<String> {
        let trimmed = value.trim().to_string();
        (!trimmed.is_empty()).then_some(trimmed)
    }

    let tools_path = tools_path
        .and_then(non_empty)
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(DEFAULT_TOOLS_PATH_DIR)))
        .unwrap_or_else(|| PathBuf::from(DEFAULT_TOOLS_PATH_DIR));

    let mut candidates: Vec<PathBuf> = Vec::new();
    // `SPIRE_IDF_EXPORT` names an `export.sh`; its directory is the install.
    if let Some(hint) = export_hint.and_then(non_empty) {
        let path = PathBuf::from(hint);
        candidates.push(if path.is_dir() {
            path
        } else {
            path.parent().map(Path::to_path_buf).unwrap_or(path)
        });
    }
    if let Some(path) = idf_path.and_then(non_empty) {
        candidates.push(PathBuf::from(path));
    }
    // Newest first, compared as numbers so `v6.10` beats `v6.2` — sorting the names as text puts
    // `v6.10` before `v6.2` and picks the older install.
    let mut installed = expand(&tools_path.join("esp-idf"), &["*"]);
    sort_newest_first(&mut installed);
    candidates.extend(installed);

    let idf_path = candidates
        .into_iter()
        .find(|path| path.join("tools").join("idf.py").is_file())?;

    // The venv is **listed**, never derived: `idf<major.minor>_py<python>_env` is a name the
    // installer writes and this module must not reproduce by guessing.
    let python_env = python_env
        .and_then(non_empty)
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .or_else(|| {
            let mut envs = matching_dirs(&tools_path.join("python_env"), |name| {
                name.starts_with("idf") && name.ends_with("_env")
            });
            sort_newest_first(&mut envs);
            envs.into_iter().next()
        });

    Some(IdfInstall {
        idf_path,
        tools_path,
        python_env,
    })
}

/// The install a **build or flash** should run in — or `None` when this process was launched with an
/// environment already exported for the same install.
///
/// `None` does not mean "no ESP-IDF here": it means *there is nothing to add*. A process started by
/// `build/run-with-idf.sh`, or from a shell where `export.sh` succeeded, has `IDF_PATH` and the venv
/// already in front of `PATH`; that environment is the person's, and replacing it would be this
/// module inventing an install rather than referencing one. A process started by `open` has neither,
/// and that is the case this exists for: the install is resolved here and handed to
/// [`super::idf::spec_from_idf_plan_on_this_machine`], so a chip build works from a bundle nobody
/// wrapped.
///
/// Note what *is* overridden: a valid `IDF_PATH` whose install we resolved is still injected **when
/// the venv was never arranged** (the hand-built environment this machine needed before `idf.py` ran
/// at all). Adding the venv is what that environment was missing, so this is a repair rather than a
/// takeover.
pub fn install_for_build() -> Option<IdfInstall> {
    let install = resolve_idf_install()?;
    let exported = is_exported_for(
        &install,
        std::env::var("IDF_PATH").ok().as_deref(),
        std::env::var("PATH").ok().as_deref(),
    );
    (!exported).then_some(install)
}

/// Whether the process environment already carries `install`: its `IDF_PATH`, **and** its venv's
/// directory as the one `python` on `PATH` `idf.py` will actually run.
///
/// Both halves, because they are one arrangement rather than two settings. `export.sh` sets
/// `IDF_PATH` *and* puts the venv first so that `idf.py` — a script whose shebang is
/// `#!/usr/bin/env python` — resolves to the interpreter that has IDF's packages; the venv half is
/// the one that makes the command work, so an `IDF_PATH` without it is not an environment we may
/// stand on.
///
/// The venv must be *first*, not merely somewhere on `PATH`: the shebang resolves the first
/// `python` it finds, so a venv behind another `python` — a Homebrew `python` with no `click`, say
/// — is a venv `idf.py` never reaches. Presence alone is not enough to stand on.
///
/// The comparison is `canonicalize`-tolerant because `/var/folders/…` and `/private/var/folders/…`
/// are the same directory on macOS and only one of them is what a person typed.
fn is_exported_for(install: &IdfInstall, idf_path: Option<&str>, path: Option<&str>) -> bool {
    let Some(stated) = idf_path
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
    else {
        return false;
    };
    if !(stated == install.idf_path || same_dir(&stated, &install.idf_path)) {
        return false;
    }
    let Some(venv_bin) = install
        .python()
        .and_then(|python| python.parent().map(Path::to_path_buf))
    else {
        return false;
    };
    match first_python_bin_dir(path) {
        Some(resolved) => same_dir(&resolved, &venv_bin),
        None => false,
    }
}

/// The first directory on `PATH` that provides `python` — the interpreter `idf.py`'s
/// `#!/usr/bin/env python` shebang will actually run. `None` when no entry has one, so a venv that
/// is nowhere near the front is not mistaken for the one in use.
///
/// The name is `python` on unix and `python.exe` on Windows, checked the same way
/// [`IdfInstall::python`] checks it: a predicate that looked for `python` on Windows would find no
/// entry at all, and so would call every exported environment half-built.
fn first_python_bin_dir(path: Option<&str>) -> Option<PathBuf> {
    let path = path?;
    let interpreter = if cfg!(windows) {
        "python.exe"
    } else {
        "python"
    };
    path.split(if cfg!(windows) { ';' } else { ':' })
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(PathBuf::from)
        .find(|dir| dir.join(interpreter).is_file())
}

/// Whether two paths name the same directory once symlinks are resolved — `false` rather than a
/// guess when either cannot be resolved.
fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// What `idf_tools.py check` says, in the two ways that matter here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ToolCheck {
    /// Required tools the check could not find anywhere — the ones that make `export.sh` abort,
    /// named by the check's own `ERROR:` line. Tools IDF installs only on request (`qemu-xtensa`,
    /// `qemu-riscv32`) are never listed here: they are not required, so nothing is missing without
    /// them.
    pub missing: Vec<String>,
    /// Tools it found only in `PATH`, at a version IDF does not accept.
    pub unsupported: Vec<String>,
}

/// Read `idf_tools.py check`'s output.
///
/// The check prints a per-tool block (`Checking tool <name>` then indented status lines) and, when
/// required tools are absent, an `ERROR:` line naming them. **Only the error line decides
/// *missing***, because the blocks cannot: a tool that is merely *optional* and was never installed
/// (`qemu-xtensa`, `qemu-riscv32` — `install: on_request`) prints exactly the same
/// `no version found in PATH` line as a required tool that is absent, and nothing else. `check`
/// itself only appends a tool to its not-found list when its install type is `always` — the same
/// condition that makes it print the error line — so reading "no version line ⇒ missing" reports
/// every optional tool as missing: the doctor would tell a person to install qemu (under "tools
/// `export.sh` needs") and a repair would download it to fix nothing.
///
/// The blocks are still read for the other thing they carry: a `PATH` version IDF **refuses**
/// (`version found in PATH: 4.3.1: not supported` / `not compatible`) is *unsupported* — that tool
/// exists, it is the wrong one. A tool with an accepted `PATH` version is not missing either:
/// `openocd-esp32` is found in `PATH` here and IDF accepts it.
pub fn parse_idf_tools_check(output: &str) -> ToolCheck {
    let mut check = ToolCheck::default();
    let mut current: Option<String> = None;
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("ERROR:") {
            if let Some((_, after)) = rest.split_once("required tools were not found:") {
                for name in after.split_whitespace() {
                    push_unique(&mut check.missing, name);
                }
            }
        }
        if let Some(name) = trimmed.strip_prefix("Checking tool ") {
            current = Some(name.trim().to_string());
            continue;
        }
        if let Some(name) = current.as_ref() {
            // `version found in PATH: 4.3.1: not supported` / `not compatible`.
            if trimmed.contains("in PATH")
                && (trimmed.contains("not supported") || trimmed.contains("not compatible"))
            {
                push_unique(&mut check.unsupported, name);
            }
        }
    }
    check
}

/// Read `idf_tools.py export`'s output — the step `export.sh` runs to establish the environment.
///
/// It is read **as well as** `check` because the two *disagree*, and the disagreement is what made an
/// environment that `check` called complete still refuse to activate here: `check` accepts a `PATH`
/// copy of a required tool (`openocd-esp32` at `0.12.0`), while `export` demands one installed in the
/// tools directory, says so (`ERROR: tool openocd-esp32 has no installed versions`), and returns
/// non-zero — at which point `export.sh` gives up. So a tool named here is missing in the only sense
/// that matters for activation, which is the whole reason this module exists.
///
/// The `PATH` versions IDF refuses are collected too: they are why `cmake`, `ninja` and `esp-clang`
/// are *not* used from the system even though they are present.
pub fn parse_idf_tools_export(output: &str) -> ToolCheck {
    let mut check = ToolCheck::default();
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("ERROR: tool ") {
            if let Some((name, _)) = rest.split_once(" has no installed versions") {
                push_unique(&mut check.missing, name);
            }
        }
        // `Not using an unsupported version of tool cmake found in PATH: 4.3.1.` and
        // `An unsupported version of tool openocd-esp32 was found in PATH: 0.12.0.` — one wording is
        // a warning, the other a statement, and the tool's name sits after the same phrase in both.
        if let Some((_, after)) = trimmed.split_once("unsupported version of tool ") {
            let name = after.split_whitespace().next().unwrap_or("");
            push_unique(&mut check.unsupported, name.trim_end_matches(['.', ':']));
        }
    }
    check
}

/// Fold one check's findings into another's, naming each tool once.
fn merge_checks(mut into: ToolCheck, from: ToolCheck) -> ToolCheck {
    for name in from.missing {
        push_unique(&mut into.missing, &name);
    }
    for name in from.unsupported {
        push_unique(&mut into.unsupported, &name);
    }
    into
}

/// The environment, as tested.
///
/// `success` is the question a build asks — *can `idf.py` run?* — and it is deliberately not
/// `missing.is_empty()`: the tools that block `export.sh` are the **debug** tools (gdb, openocd),
/// which a build and a flash never invoke. So a machine can be perfectly **buildable** and still need
/// [`repair_idf_environment`] to become *exportable*, and a report that conflated the two would send
/// a person to repair an environment that already builds.
#[derive(Debug, Clone, Serialize)]
pub struct IdfEnvReport {
    pub success: bool,
    pub found: bool,
    pub idf_path: Option<String>,
    pub tools_path: Option<String>,
    pub python_env: Option<String>,
    pub version: Option<String>,
    /// Tools the environment has no *installed* copy of — the union of what `idf_tools.py check` and
    /// `idf_tools.py export` refuse, because the two disagree about a `PATH` copy.
    pub missing: Vec<String>,
    /// Tools found in `PATH` at a version IDF will not use — reported even when IDF's own copy is
    /// installed, because it is *why* the system `cmake`/`ninja`/`openocd` is not the one used.
    pub unsupported: Vec<String>,
    /// Whether `export.sh` activates in its own subshell, handed the venv this module found — the
    /// user-facing "is this IDF exportable?". Run in the caller's bare environment it would measure
    /// the **launching shell** instead: `export.sh` derives the venv name from the first `python3`
    /// on `PATH`, so a bundle-launched process gets `false` on a machine whose `export.sh` works.
    pub export_sh_works: bool,
    /// Whether `idf.py --version` runs through the venv python, which is what a build needs.
    pub idf_py_runs: bool,
    /// The exact command that installs what is missing, when something is.
    pub repair_command: Option<String>,
    /// A plain-language summary — the line that distinguishes "the build failed" from "your machine
    /// has no ESP-IDF in its environment".
    pub detail: String,
}

/// **Test** the ESP-IDF environment: find the install, prove `idf.py` runs, and read what
/// `idf_tools.py check` and `idf_tools.py export` say is missing. Never writes anything.
pub async fn doctor_idf_environment() -> IdfEnvReport {
    match resolve_idf_install() {
        Some(install) => doctor_install(&install).await,
        None => not_found_report(),
    }
}

/// The tools path this process would use, for a report that has to say where it looked.
fn tools_path_for_report() -> PathBuf {
    std::env::var_os("IDF_TOOLS_PATH")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| dirs::home_dir().map(|home| home.join(DEFAULT_TOOLS_PATH_DIR)))
        .unwrap_or_else(|| PathBuf::from(DEFAULT_TOOLS_PATH_DIR))
}

/// The report when there is no install at all — with the places it looked, so the next step is clear.
fn not_found_report() -> IdfEnvReport {
    let tools_path = tools_path_for_report();
    IdfEnvReport {
        success: false,
        found: false,
        idf_path: None,
        tools_path: Some(tools_path.to_string_lossy().to_string()),
        python_env: None,
        version: None,
        missing: Vec::new(),
        unsupported: Vec::new(),
        export_sh_works: false,
        idf_py_runs: false,
        repair_command: None,
        detail: format!(
            "no ESP-IDF install found (looked at {}); set SPIRE_IDF_EXPORT to your export.sh, or \
             install ESP-IDF, to build a chip application",
            looked_at(&tools_path)
        ),
    }
}

/// Doctor one resolved install: version, tool check, and whether `export.sh` activates.
async fn doctor_install(install: &IdfInstall) -> IdfEnvReport {
    let env = install.env();
    let python = install.python();

    // The version probe runs `idf.py` through **its own venv python**, so neither `export.sh` nor a
    // shim is needed — if this fails, `idf.py` genuinely cannot run here.
    let version = match python.as_ref() {
        Some(py) => run_idf_version(install, py, &env).await,
        None => None,
    };
    let idf_py_runs = version.is_some();

    // **Both** halves of the tool question: `check` says what IDF cannot find, and `export` says what
    // it refuses to activate without — and they disagree about a tool that is only in `PATH`.
    let check = match python.as_ref() {
        Some(py) => merge_checks(
            run_tool_check(install, py, &env).await,
            run_tool_export(install, py, &env).await,
        ),
        None => ToolCheck::default(),
    };

    let export_sh_works = export_sh_activates(install, &env).await;

    let repair_command = match (python.as_ref(), check.missing.is_empty()) {
        (Some(py), false) => Some(format!(
            "{} {} install {}",
            py.display(),
            install.idf_tools_py().display(),
            check.missing.join(" ")
        )),
        _ => None,
    };

    // The version string carries its own `ESP-IDF ` prefix (`ESP-IDF v5.5.5`), so the sentences
    // below name it rather than prefixing it a second time.
    let idf = version.as_deref().unwrap_or("this ESP-IDF install");

    let detail = if !idf_py_runs {
        format!(
            "ESP-IDF at {} does not run: `idf.py --version` failed{}. Check the venv ({}).",
            install.idf_path.display(),
            if python.is_none() {
                " and no venv python was found"
            } else {
                ""
            },
            install
                .python_env
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "(none found)".to_string()),
        )
    } else if !check.missing.is_empty() {
        format!(
            "{idf} runs and the chip toolchain is present, but {} tool(s) `export.sh` needs are not \
             installed: {}. A build and a flash invoke none of them — `idf_env_fix` installs them so \
             the shell environment is whole again.",
            check.missing.len(),
            check.missing.join(", "),
        )
    } else if !export_sh_works {
        format!(
            "{idf} runs (through its own venv), but `export.sh` does not activate — a shell that \
             sources it will not get a working environment."
        )
    } else {
        format!("{idf} is complete: `idf.py` runs and `export.sh` activates.")
    };

    IdfEnvReport {
        success: idf_py_runs,
        found: true,
        idf_path: Some(install.idf_path.to_string_lossy().to_string()),
        tools_path: Some(install.tools_path.to_string_lossy().to_string()),
        python_env: install
            .python_env
            .as_ref()
            .map(|path| path.to_string_lossy().to_string()),
        version,
        missing: check.missing,
        unsupported: check.unsupported,
        export_sh_works,
        idf_py_runs,
        repair_command,
        detail,
    }
}

/// `idf.py --version`, run through the venv python — the last non-empty line is the version.
async fn run_idf_version(
    install: &IdfInstall,
    python: &Path,
    env: &[(String, String)],
) -> Option<String> {
    let python = python.to_string_lossy().to_string();
    let script = install.idf_py().to_string_lossy().to_string();
    let output = run_cmd_with_env(&install.idf_path, &python, &[&script, "--version"], env)
        .await
        .ok()?;
    if !output.success {
        return None;
    }
    output
        .output
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(|line| line.trim().to_string())
}

/// `idf_tools.py check`, parsed — or an empty check when it cannot run at all.
async fn run_tool_check(
    install: &IdfInstall,
    python: &Path,
    env: &[(String, String)],
) -> ToolCheck {
    let python = python.to_string_lossy().to_string();
    let script = install.idf_tools_py().to_string_lossy().to_string();
    match run_cmd_with_env(&install.idf_path, &python, &[&script, "check"], env).await {
        Ok(output) => parse_idf_tools_check(&output.output),
        Err(_) => ToolCheck::default(),
    }
}
/// `idf_tools.py export` — the step `export.sh` itself runs — parsed for what blocks activation.
///
/// A non-zero exit is expected and is not an error here: the output names the reason, which is the
/// point. This is the half that catches a tool `check` accepts from `PATH` but `export` will not use.
async fn run_tool_export(
    install: &IdfInstall,
    python: &Path,
    env: &[(String, String)],
) -> ToolCheck {
    let python = python.to_string_lossy().to_string();
    let script = install.idf_tools_py().to_string_lossy().to_string();
    match run_cmd_with_env(&install.idf_path, &python, &[&script, "export"], env).await {
        Ok(output) => parse_idf_tools_export(&output.output),
        Err(_) => ToolCheck::default(),
    }
}

/// Whether `export.sh` activates in a subshell — **handed the environment this module hands a
/// build**.
///
/// Run in its own shell, on purpose: a source that fails half-way must not leave a broken
/// environment behind it — the same reason `run-with-idf.sh` sources it in a subshell first.
///
/// Handed [`IdfInstall::env`] rather than run bare, and that is the point: `export.sh` →
/// `detect_python.sh` → `activate.py` **derives** the venv from the first `python3` on `PATH`
/// (`idf5.5_py3.14_env` for a 3.14, `idf5.5_py3.9_env` for Apple's 3.9.6), so run in the caller's
/// own environment it answers a question about the **launching shell** and not about the install: a
/// process started from a bundle (`PATH=/usr/bin:/bin`) got `false` on a machine whose `export.sh`
/// works in every terminal, and the report then told a person their shell was broken when it was
/// the launch that was bare. With `IDF_PYTHON_ENV_PATH` stated — a fact this module already holds,
/// and holds by *listing* — `export.sh` activates on this machine from `env -i PATH=/usr/bin:/bin`
/// and `idf.py --version` prints `ESP-IDF v5.5.5-dirty` (measured by hand).
///
/// What is still measured is everything `export.sh` does after that, which is the half this flag
/// exists for: `activate_venv.py` runs `idf_tools.py export`, so a required tool with no installed
/// copy (the debug tools, `openocd-esp32`) still fails the activation and still sets this `false`.
async fn export_sh_activates(install: &IdfInstall, env: &[(String, String)]) -> bool {
    let script = install.export_sh();
    if !script.is_file() {
        return false;
    }
    let command = format!(
        "set +u; . {} >/dev/null 2>&1 && idf.py --version >/dev/null 2>&1",
        shell_quote(&script)
    );
    matches!(
        run_cmd_with_env(&install.idf_path, "bash", &["-c", &command], env).await,
        Ok(output) if output.success
    )
}

/// What a repair did — the tools it installed, the installer's own output, and the doctor before and
/// after, so a caller can show the difference rather than assert it.
#[derive(Debug, Clone, Serialize)]
pub struct IdfEnvRepairReport {
    pub success: bool,
    /// The tools the doctor named and the install was asked for.
    pub installed: Vec<String>,
    pub message: String,
    /// `idf_tools.py install`'s combined stdout/stderr.
    pub output: String,
    pub before: IdfEnvReport,
    /// The doctor again after installing — `None` only when there was nothing to run it against.
    pub after: Option<IdfEnvReport>,
}

/// **Fix** the environment: install exactly the tools the doctor found missing, then test again.
///
/// Only the tools `idf_tools.py check` named, never a blanket `install all`: on this machine that is
/// the three debug tools (gdb ×2, openocd) whose absence aborts `export.sh` while the build and flash
/// need none of them. Installing what is missing is the smallest change that makes the environment
/// whole. Needs network access — the tools come from `dl.espressif.com`.
pub async fn repair_idf_environment() -> IdfEnvRepairReport {
    let Some(install) = resolve_idf_install() else {
        let before = not_found_report();
        let message = before.detail.clone();
        return IdfEnvRepairReport {
            success: false,
            installed: Vec::new(),
            message,
            output: String::new(),
            before,
            after: None,
        };
    };

    let before = doctor_install(&install).await;
    if before.missing.is_empty() {
        return IdfEnvRepairReport {
            success: true,
            installed: Vec::new(),
            message: "nothing to install — the environment is complete".to_string(),
            output: String::new(),
            before,
            after: None,
        };
    }

    let Some(python) = install.python() else {
        return IdfEnvRepairReport {
            success: false,
            installed: Vec::new(),
            message: "no venv python was found, so idf_tools.py cannot be run".to_string(),
            output: String::new(),
            before,
            after: None,
        };
    };

    // `<venv>/bin/python <IDF_PATH>/tools/idf_tools.py install <tool>…` — non-interactive by nature
    // (idf_tools.py installs without prompting), with the synthesised environment so it finds the
    // tools directory and the venv it is installing into.
    let python = python.to_string_lossy().to_string();
    let mut argv: Vec<String> = vec![
        install.idf_tools_py().to_string_lossy().to_string(),
        "install".to_string(),
    ];
    argv.extend(before.missing.iter().cloned());
    let argv_refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    let output =
        match run_cmd_with_env(&install.idf_path, &python, &argv_refs, &install.env()).await {
            Ok(out) => out.output,
            Err(error) => error,
        };

    let after = doctor_install(&install).await;
    let success = after.missing.is_empty() && after.idf_py_runs;
    let message = if after.missing.is_empty() {
        format!("installed {}", before.missing.join(", "))
    } else {
        format!("still missing after install: {}", after.missing.join(", "))
    };

    IdfEnvRepairReport {
        success,
        installed: before.missing.clone(),
        message,
        output,
        before,
        after: Some(after),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// A faithful slice of `idf_tools.py check` on the machine this module was written for: the two
    /// debug tools the installer never fetched, `openocd-esp32` found only in `PATH`, and the
    /// toolchain that *is* installed. It is the structure — one `Checking tool <name>` block per tool,
    /// then an `ERROR:` summary — that the parser has to read both halves of.
    const CHECK_OUTPUT: &str = "\
Checking tool cmake
\tcmake
\t    version found in PATH: 3.30.2
Checking tool esp-clang
\tesp-clang
\t    no version found in PATH
\t    version found in PATH: unknown
\t    version installed in tools directory: 18.1.2
Checking tool esp-rom-elfs
\tesp-rom-elfs
\t    version installed in tools directory: 20230113
Checking tool ninja
\tninja
\t    version installed in tools directory: 1.12.1
Checking tool openocd-esp32
\topenocd
\t    version found in PATH: 0.12.0
Checking tool riscv32-esp-elf
\triscv32-esp-elf
\t    version installed in tools directory: 14.2.0_20241119
Checking tool riscv32-esp-elf-gdb
\triscv32-esp-elf-gdb
\t    no version found in PATH
\t    no version installed in tools directory
Checking tool xtensa-esp-elf
\txtensa-esp-elf
\t    version installed in tools directory: 14.2.0_20241119
Checking tool xtensa-esp-elf-gdb
\txtensa-esp-elf-gdb
\t    no version found in PATH
\t    no version installed in tools directory
ERROR: The following required tools were not found: xtensa-esp-elf-gdb riscv32-esp-elf-gdb
";

    /// The check names the missing tools on its `ERROR:` line, and a tool IDF finds in `PATH` is not
    /// missing — `openocd-esp32` is here, at a version IDF accepts.
    #[test]
    fn the_check_parser_reads_the_missing_tools_and_ignores_the_ones_in_path() {
        let check = parse_idf_tools_check(CHECK_OUTPUT);
        assert_eq!(
            check.missing,
            vec![
                "xtensa-esp-elf-gdb".to_string(),
                "riscv32-esp-elf-gdb".to_string()
            ],
            "exactly the two debug tools the check's own error line could not find, in its order"
        );
        assert!(
            !check.missing.iter().any(|name| name == "openocd-esp32"),
            "openocd-esp32 has a PATH version and is not missing"
        );
        assert!(check.unsupported.is_empty(), "nothing here is unsupported");
    }

    /// An **optional** tool that was never installed is not missing: `qemu-xtensa` and
    /// `qemu-riscv32` are `install: on_request`, and `idf_tools.py check` prints
    /// `no version found in PATH` for them and nothing else — the exact block a required tool that
    /// is absent prints. Only the `ERROR:` line, which `check` writes when a tool it wants is an
    /// `install: always` one, tells the two apart. This is the shape a real v5.5.5 check prints on a
    /// machine with no qemu: the toolchain installed, no error line, and the two optional tools
    /// named as found nowhere.
    #[test]
    fn the_check_parser_does_not_call_an_optional_tool_missing() {
        let output = "\
Checking tool xtensa-esp-elf
\txtensa-esp-elf
\t    no version found in PATH
\t    version installed in tools directory: esp-14.2.0_20260121
Checking tool esp-rom-elfs
\tesp-rom-elfs
\t    no version found in PATH
\t    version installed in tools directory: 20241011
Checking tool qemu-xtensa
\tqemu-xtensa
\t    no version found in PATH
Checking tool qemu-riscv32
\tqemu-riscv32
\t    no version found in PATH
";
        let check = parse_idf_tools_check(output);
        assert!(
            check.missing.is_empty(),
            "no `ERROR:` line means the check wants nothing installed; qemu is `on_request`: {:?}",
            check.missing
        );
    }

    /// A `PATH` version IDF refuses is reported apart from a missing tool: it exists, it is wrong.
    #[test]
    fn the_check_parser_reports_an_unsupported_path_version_separately() {
        let output = "\
Checking tool ninja
\tninja
\t    version found in PATH: 1.10.0: not supported
\t    version installed in tools directory: 1.12.1
ERROR: The following required tools were not found: 
";
        let check = parse_idf_tools_check(output);
        assert_eq!(check.unsupported, vec!["ninja".to_string()]);
        assert!(
            check.missing.is_empty(),
            "a tool found at the wrong version is not a missing tool"
        );
    }

    /// An empty output — a check that could not run at all — means nothing is known to be missing,
    /// so a repair does not install on the strength of a crash.
    #[test]
    fn the_check_parser_says_nothing_about_empty_output() {
        assert_eq!(parse_idf_tools_check(""), ToolCheck::default());
    }

    /// `idf_tools.py export` on this machine, verbatim: it refuses to activate without an *installed*
    /// `openocd-esp32` even though the check accepted the `PATH` copy, and it says which `PATH`
    /// versions it will not use. This is the half that a "complete" environment hid behind.
    const EXPORT_OUTPUT: &str = "\
Not using an unsupported version of tool esp-clang found in PATH: unknown. To use it, run '/Users/steve/.espressif/python_env/idf5.5_py3.14_env/bin/python /Users/steve/.espressif/esp-idf/v5.5.5/tools/idf_tools.py export --prefer-system'
Not using an unsupported version of tool cmake found in PATH: 4.3.1. To use it, run '/Users/steve/.espressif/python_env/idf5.5_py3.14_env/bin/python /Users/steve/.espressif/esp-idf/v5.5.5/tools/idf_tools.py export --prefer-system'
ERROR: tool openocd-esp32 has no installed versions. Please run '/Users/steve/.espressif/python_env/idf5.5_py3.14_env/bin/python /Users/steve/.espressif/esp-idf/v5.5.5/tools/idf_tools.py install' to install it.
An unsupported version of tool openocd-esp32 was found in PATH: 0.12.0.  To use it, run '/Users/steve/.espressif/python_env/idf5.5_py3.14_env/bin/python /Users/steve/.espressif/esp-idf/v5.5.5/tools/idf_tools.py export --prefer-system'
Not using an unsupported version of tool ninja found in PATH: 1.13.2. To use it, run '/Users/steve/.espressif/python_env/idf5.5_py3.14_env/bin/python /Users/steve/.espressif/esp-idf/v5.5.5/tools/idf_tools.py export --prefer-system'
";

    /// The tool `export` refuses is missing, whatever `check` thought of the copy in `PATH`.
    #[test]
    fn the_export_parser_finds_the_tool_that_blocks_activation() {
        let check = parse_idf_tools_export(EXPORT_OUTPUT);
        assert_eq!(
            check.missing,
            vec!["openocd-esp32".to_string()],
            "`export` demands an installed copy, and it is the one that aborts export.sh"
        );
    }

    /// Both wordings of the `PATH` refusal name a tool, and the tool that is *also* missing is
    /// reported in both lists — present on the machine, unusable to IDF, and not installed.
    #[test]
    fn the_export_parser_reports_the_path_versions_idf_will_not_use() {
        let check = parse_idf_tools_export(EXPORT_OUTPUT);
        assert_eq!(
            check.unsupported,
            vec![
                "esp-clang".to_string(),
                "cmake".to_string(),
                "openocd-esp32".to_string(),
                "ninja".to_string()
            ]
        );
    }

    /// The two checks are folded together without duplicating a tool, so the repair's argument list
    /// names each tool exactly once.
    #[test]
    fn the_two_checks_merge_without_repeating_a_tool() {
        let merged = merge_checks(
            parse_idf_tools_check(CHECK_OUTPUT),
            parse_idf_tools_export(EXPORT_OUTPUT),
        );
        assert_eq!(
            merged.missing,
            vec![
                "xtensa-esp-elf-gdb".to_string(),
                "riscv32-esp-elf-gdb".to_string(),
                "openocd-esp32".to_string()
            ],
            "check's findings first, then export's, each named once"
        );
        assert_eq!(
            merged.unsupported,
            vec![
                "esp-clang".to_string(),
                "cmake".to_string(),
                "openocd-esp32".to_string(),
                "ninja".to_string()
            ]
        );
    }

    /// The mini-glob walks the version directory and the tail `export.sh` names, and stops at
    /// anything absent rather than inventing a path.
    #[test]
    fn expand_walks_the_version_directory_and_the_tail() {
        let temp = TempDir::new().unwrap();
        let bin = temp
            .path()
            .join("tools/xtensa-esp-elf/14.2.0/xtensa-esp-elf/bin");
        std::fs::create_dir_all(&bin).unwrap();

        let found = expand(
            &temp.path().join("tools/xtensa-esp-elf"),
            &["*", "xtensa-esp-elf", "bin"],
        );
        assert_eq!(found, vec![bin]);

        assert!(
            expand(&temp.path().join("tools/riscv32-esp-elf"), &["*"]).is_empty(),
            "an absent tool must expand to nothing, not to its pattern"
        );
    }

    /// `ESP_IDF_VERSION` is `MAJOR.MINOR`, from `version.cmake` when it is there and from the
    /// install's directory name when it is not — the value `idf_tools.py get_idf_version` exports.
    #[test]
    fn esp_idf_version_is_major_minor_from_version_cmake_then_the_directory_name() {
        let temp = TempDir::new().unwrap();

        let from_cmake = temp.path().join("esp-idf").join("v6.1");
        let cmake = from_cmake.join("tools").join("cmake");
        std::fs::create_dir_all(&cmake).unwrap();
        std::fs::write(
            cmake.join("version.cmake"),
            "set(IDF_VERSION_MAJOR 6)\nset(IDF_VERSION_MINOR 1)\nset(IDF_VERSION_PATCH 0)\n",
        )
        .unwrap();
        assert_eq!(esp_idf_version_of(&from_cmake).as_deref(), Some("6.1"));

        let named_only = temp.path().join("esp-idf").join("v5.5.5");
        std::fs::create_dir_all(named_only.join("tools")).unwrap();
        assert_eq!(esp_idf_version_of(&named_only).as_deref(), Some("5.5"));

        let unversioned = temp.path().join("esp-idf").join("somewhere");
        std::fs::create_dir_all(unversioned.join("tools")).unwrap();
        assert_eq!(esp_idf_version_of(&unversioned), None);
    }

    /// A machine with two installs shares one `tools/` directory, so each install's synthesised
    /// `PATH` must put **its own** toolchain version first — the one its `tools.json` pins, not the
    /// other install's. v6.1 refuses the v5.5.5 compiler in `tool_version_check.cmake`.
    #[test]
    fn each_install_selects_the_toolchain_version_its_tools_json_pins() {
        let temp = fake_install(
            &["v5.5.5", "v6.1"],
            &["idf5.5_py3.14_env", "idf6.1_py3.14_env"],
        );
        for (install_version, pinned) in [
            ("v5.5.5", "esp-14.2.0_20260121"),
            ("v6.1", "esp-15.2.0_20251204"),
        ] {
            std::fs::write(
                temp.path()
                    .join("esp-idf")
                    .join(install_version)
                    .join("tools")
                    .join("tools.json"),
                format!(
                    "{{\"tools\":[{{\"name\":\"xtensa-esp-elf\",\"versions\":[{{\"name\":\"{pinned}\"}}]}}]}}"
                ),
            )
            .unwrap();
        }
        // Both toolchains installed under the one shared tools directory.
        for version in ["esp-14.2.0_20260121", "esp-15.2.0_20251204"] {
            std::fs::create_dir_all(
                temp.path()
                    .join("tools/xtensa-esp-elf")
                    .join(version)
                    .join("xtensa-esp-elf/bin"),
            )
            .unwrap();
        }

        let newest = resolve_idf_install_with(
            None,
            Some(temp.path().to_string_lossy().to_string()),
            None,
            None,
            None,
        )
        .expect("the newest install");
        assert_eq!(newest.idf_path, temp.path().join("esp-idf").join("v6.1"));
        let first = newest.tool_bin_dirs().into_iter().next().expect("a compiler");
        assert!(
            first.to_string_lossy().contains("esp-15.2.0_20251204"),
            "v6.1 must select its pinned compiler first, got {}",
            first.display()
        );

        let older = resolve_idf_install_with(
            None,
            Some(temp.path().to_string_lossy().to_string()),
            None,
            Some(
                temp.path()
                    .join("esp-idf")
                    .join("v5.5.5")
                    .join("export.sh")
                    .to_string_lossy()
                    .to_string(),
            ),
            None,
        )
        .expect("the hinted older install");
        let first = older.tool_bin_dirs().into_iter().next().expect("a compiler");
        assert!(
            first.to_string_lossy().contains("esp-14.2.0_20260121"),
            "v5.5.5 must select its own pinned compiler first, got {}",
            first.display()
        );
    }

    /// Build the tree an ESP-IDF install leaves behind, with `versions` of `esp-idf` and `venvs`
    /// of `python_env`, so the search runs against something real rather than a mocked `read_dir`.
    fn fake_install(versions: &[&str], venvs: &[&str]) -> TempDir {
        let temp = TempDir::new().unwrap();
        for version in versions {
            let tools = temp.path().join("esp-idf").join(version).join("tools");
            std::fs::create_dir_all(&tools).unwrap();
            std::fs::write(tools.join("idf.py"), "# idf.py\n").unwrap();
            std::fs::write(tools.join("idf_tools.py"), "# idf_tools.py\n").unwrap();
            // The version a real install carries: `tools/cmake/version.cmake`, which is where the
            // synthesised `ESP_IDF_VERSION` is read from.
            let mut parts = version.trim_start_matches('v').split('.');
            let major = parts.next().unwrap_or("0");
            let minor = parts.next().unwrap_or("0");
            let patch = parts.next().unwrap_or("0");
            let cmake = tools.join("cmake");
            std::fs::create_dir_all(&cmake).unwrap();
            std::fs::write(
                cmake.join("version.cmake"),
                format!(
                    "set(IDF_VERSION_MAJOR {major})\n\
                     set(IDF_VERSION_MINOR {minor})\n\
                     set(IDF_VERSION_PATCH {patch})\n"
                ),
            )
            .unwrap();
            std::fs::write(
                temp.path().join("esp-idf").join(version).join("export.sh"),
                "export IDF_PATH=...\n",
            )
            .unwrap();
        }
        for venv in venvs {
            std::fs::create_dir_all(temp.path().join("python_env").join(venv).join("bin")).unwrap();
            std::fs::write(
                temp.path()
                    .join("python_env")
                    .join(venv)
                    .join("bin")
                    .join("python"),
                "",
            )
            .unwrap();
        }
        temp
    }

    /// The venv is **listed**, not derived, and the newest install wins — the whole point of not
    /// deriving `idf5.5_py3.14_env` from `idf5.5`.
    #[test]
    fn resolution_lists_the_venv_and_prefers_the_newest_install() {
        let temp = fake_install(
            &["v5.4", "v5.5.5"],
            &["idf5.4_py3.11_env", "idf5.5_py3.14_env"],
        );
        let install = resolve_idf_install_with(
            None,
            Some(temp.path().to_string_lossy().to_string()),
            None,
            None,
            None,
        )
        .expect("a temp tree with a tools/idf.py install must resolve");

        assert_eq!(install.idf_path, temp.path().join("esp-idf").join("v5.5.5"));
        assert_eq!(
            install.python_env,
            Some(temp.path().join("python_env").join("idf5.5_py3.14_env")),
            "the venv must be found by listing, so its name cannot drift from a guess"
        );
        assert!(
            install.python().is_some(),
            "the listed venv has an interpreter"
        );
    }

    /// "Newest" is a **number**, not a string: `v6.10` is newer than `v6.2`, though sorting the
    /// names as text puts `v6.10` first. The venv follows the same rule (`idf6.10_…` beats
    /// `idf6.2_…`), so a minor version past nine is not silently treated as the older install.
    #[test]
    fn resolution_prefers_the_numerically_newest_install() {
        let temp = fake_install(
            &["v5.5.5", "v6.2", "v6.10"],
            &["idf5.5_py3.14_env", "idf6.2_py3.14_env", "idf6.10_py3.14_env"],
        );
        let install = resolve_idf_install_with(
            None,
            Some(temp.path().to_string_lossy().to_string()),
            None,
            None,
            None,
        )
        .expect("a temp tree with a tools/idf.py install must resolve");

        assert_eq!(
            install.idf_path,
            temp.path().join("esp-idf").join("v6.10"),
            "v6.10 is newer than v6.2 — text order would say otherwise"
        );
        assert_eq!(
            install.python_env,
            Some(temp.path().join("python_env").join("idf6.10_py3.14_env")),
            "the venv is chosen by the same numeric order, not by string order"
        );
    }

    /// An explicit `IDF_PATH` that is not an install is skipped, not trusted: the search falls
    /// through to a real one rather than reporting a broken environment with a plausible name.
    #[test]
    fn resolution_skips_an_idf_path_that_is_not_an_install() {
        let temp = fake_install(&["v5.5.5"], &[]);
        let not_an_install = temp.path().join("somewhere-else");
        std::fs::create_dir_all(&not_an_install).unwrap();

        let install = resolve_idf_install_with(
            Some(not_an_install.to_string_lossy().to_string()),
            Some(temp.path().to_string_lossy().to_string()),
            None,
            None,
            None,
        )
        .expect("the real install under the tools path must still be found");

        assert_eq!(install.idf_path, temp.path().join("esp-idf").join("v5.5.5"));
    }

    /// `SPIRE_IDF_EXPORT` names an `export.sh`, and its directory is the install — so a person who
    /// points at one gets *that* install even when a newer one sits beside it.
    #[test]
    fn an_export_hint_selects_its_own_install() {
        let temp = fake_install(&["v5.4", "v5.5.5"], &[]);
        let hint = temp.path().join("esp-idf").join("v5.4").join("export.sh");

        let install = resolve_idf_install_with(
            None,
            Some(temp.path().to_string_lossy().to_string()),
            None,
            Some(hint.to_string_lossy().to_string()),
            None,
        )
        .expect("the hinted install must resolve");

        assert_eq!(install.idf_path, temp.path().join("esp-idf").join("v5.4"));
    }

    /// No install anywhere is `None` — the caller then says where it looked instead of pretending.
    #[test]
    fn resolution_without_an_install_is_none() {
        let temp = TempDir::new().unwrap();
        assert!(resolve_idf_install_with(
            None,
            Some(temp.path().to_string_lossy().to_string()),
            None,
            None,
            None,
        )
        .is_none());
    }

    /// The environment a build is handed names every path IDF needs, and the toolchain comes
    /// **first** on `PATH` — the same environment `run-with-idf.sh` synthesises by hand.
    #[test]
    fn the_synthesised_environment_names_the_paths_a_build_needs() {
        let temp = fake_install(&["v5.5.5"], &["idf5.5_py3.14_env"]);
        let bin = temp
            .path()
            .join("tools/xtensa-esp-elf/14.2.0/xtensa-esp-elf/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let rom = temp.path().join("tools/esp-rom-elfs/20230113");
        std::fs::create_dir_all(&rom).unwrap();

        let install = resolve_idf_install_with(
            None,
            Some(temp.path().to_string_lossy().to_string()),
            None,
            None,
            None,
        )
        .unwrap();
        let idf_path = install.idf_path.to_string_lossy().to_string();
        let tools_path = temp.path().to_string_lossy().to_string();
        let env: std::collections::HashMap<String, String> = install.env().into_iter().collect();

        assert_eq!(
            env.get("IDF_PATH").map(String::as_str),
            Some(idf_path.as_str())
        );
        assert_eq!(
            env.get("IDF_TOOLS_PATH").map(String::as_str),
            Some(tools_path.as_str())
        );
        assert!(
            env.contains_key("IDF_PYTHON_ENV_PATH"),
            "the venv is exported"
        );
        assert_eq!(
            env.get("ESP_ROM_ELF_DIR").map(String::as_str),
            Some(rom.to_string_lossy().as_ref())
        );
        assert_eq!(
            env.get("ESP_IDF_VERSION").map(String::as_str),
            Some("5.5"),
            "the version an activation exports, so the component manager can read it"
        );
        let path = env.get("PATH").expect("the toolchain goes on PATH");
        assert!(
            path.starts_with(&bin.to_string_lossy().to_string()),
            "the cross-compiler must win over any system tool: {path}"
        );
    }

    /// The plan's entries win because they come **last**: `IDF_TARGET` is the platform's fact, and a
    /// machine that happens to have one exported must not be able to move it. One value per key, and
    /// the install's additions are still all there.
    #[test]
    fn merging_the_environment_leaves_the_plan_in_charge() {
        let temp = fake_install(&["v5.5.5"], &["idf5.5_py3.14_env"]);
        let install = resolve_idf_install_with(
            None,
            Some(temp.path().to_string_lossy().to_string()),
            None,
            None,
            None,
        )
        .unwrap();
        let plan = vec![
            ("IDF_TARGET".to_string(), "esp32s3".to_string()),
            // Something the install also states, so precedence is what is being tested rather than
            // two disjoint key sets that could never disagree.
            ("IDF_PATH".to_string(), "/the/plan/says".to_string()),
        ];
        let merged = install.merge_env(&plan);
        let by_key: std::collections::HashMap<String, String> = merged.iter().cloned().collect();

        assert_eq!(
            by_key.get("IDF_TARGET").map(String::as_str),
            Some("esp32s3")
        );
        assert_eq!(
            by_key.get("IDF_PATH").map(String::as_str),
            Some("/the/plan/says"),
            "the plan's value, not the install's: {merged:?}"
        );
        for key in ["IDF_TARGET", "IDF_PATH"] {
            assert_eq!(
                merged.iter().filter(|(k, _)| k == key).count(),
                1,
                "{key} is stated exactly once: {merged:?}"
            );
        }
        assert!(
            by_key.contains_key("IDF_TOOLS_PATH") && by_key.contains_key("PATH"),
            "the install's own additions survive the merge: {merged:?}"
        );
    }

    /// An environment is **exported** only when both halves are there: this install's `IDF_PATH`
    /// *and* its venv as the `python` `idf.py` will actually run. Half an environment is not
    /// something a build may stand on — that hand-built case is what this module exists to fill in.
    #[test]
    fn an_exported_environment_needs_both_halves() {
        let temp = fake_install(&["v5.5.5"], &["idf5.5_py3.14_env"]);
        let install = resolve_idf_install_with(
            None,
            Some(temp.path().to_string_lossy().to_string()),
            None,
            None,
            None,
        )
        .unwrap();
        let idf_path = install.idf_path.to_string_lossy().to_string();
        let venv_bin = install
            .python()
            .expect("the fake venv has an interpreter")
            .parent()
            .expect("the interpreter is in a directory")
            .to_string_lossy()
            .to_string();
        // A `python` ahead of the venv on `PATH` is the Homebrew one that has no `click`: the venv
        // is present but never reached, which is exactly the environment that broke a build.
        let competing = temp.path().join("homebrew-like").join("bin");
        std::fs::create_dir_all(&competing).unwrap();
        std::fs::write(competing.join("python"), "").unwrap();
        let competing = competing.to_string_lossy().to_string();
        let path = format!("{venv_bin}:{competing}:/usr/bin");

        assert!(
            is_exported_for(&install, Some(&idf_path), Some(&path)),
            "`export.sh` arranges exactly this: IDF_PATH and the venv first on PATH"
        );
        assert!(
            !is_exported_for(&install, None, Some(&path)),
            "no IDF_PATH means nothing was exported"
        );
        assert!(
            !is_exported_for(&install, Some(&idf_path), Some(&idf_path)),
            "IDF_PATH without the venv is the half-built environment a build cannot use"
        );
        assert!(
            !is_exported_for(&install, Some("/somewhere/else"), Some(&path)),
            "another install's IDF_PATH is not this one"
        );
        assert!(
            !is_exported_for(&install, Some(&idf_path), Some(&format!("{venv_bin}-old"))),
            "a near-miss directory is not the venv"
        );
        assert!(
            !is_exported_for(
                &install,
                Some(&idf_path),
                Some(&format!("{competing}:{venv_bin}")),
            ),
            "a venv behind another `python` on PATH is a venv `idf.py` never reaches"
        );
    }

    /// The live check: this machine's own ESP-IDF, asked the same questions a user would.
    ///
    /// Ignored by default because it needs an install and a venv to be present — it is the test to
    /// run by hand when the environment is what is in question. Run it from a bare environment too
    /// (`env -i HOME=… PATH=/usr/bin:/bin …`): the report has to be the same, because `export.sh` is
    /// handed the synthesised environment rather than the caller's.
    #[tokio::test]
    #[ignore = "requires a real ESP-IDF install (~/.espressif)"]
    async fn the_live_environment_is_found_and_tested() {
        let report = doctor_idf_environment().await;
        eprintln!("{report:#?}");
        assert!(report.found, "no ESP-IDF found: {}", report.detail);
        assert!(report.idf_py_runs, "idf.py does not run: {}", report.detail);
        // An install that has every tool it asks for activates `export.sh` **whatever shell the
        // doctor runs in**: the venv is stated (`IDF_PYTHON_ENV_PATH`), so `export.sh` no longer
        // derives one from the first `python3` on `PATH`. Conditional on `missing`, because a
        // machine with a tool to install is legitimately not exportable yet — that is the repair's
        // job, not this assertion's.
        if report.missing.is_empty() {
            assert!(
                report.export_sh_works,
                "nothing is missing, so `export.sh` must activate: {}",
                report.detail
            );
        }
    }

    /// The first directory on `path` that provides `exe` — what a bare `Command::new(exe)` resolves
    /// to, with the separator and the extension the platform uses.
    fn first_bin_on_path(path: &str, exe: &str) -> Option<PathBuf> {
        let exe = if cfg!(windows) {
            format!("{exe}.exe")
        } else {
            exe.to_string()
        };
        path.split(if cfg!(windows) { ';' } else { ':' })
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(PathBuf::from)
            .map(|dir| dir.join(&exe))
            .find(|candidate| candidate.is_file())
    }

    /// The environment a build is **handed** when this process carries none of its own:
    /// [`install_for_build`] plus [`IdfInstall::env`], checked name by name on the machine that has
    /// to run it.
    ///
    /// The doctor proves `export.sh` *activates*; this proves the other half — the environment
    /// **synthesised** for a process that never sourced anything puts the right tool behind each
    /// name. `python` is what `idf.py`'s `#!/usr/bin/env python` shebang resolves, and this machine
    /// has system copies of `cmake` (4.x in `/usr/local/bin`) and no `ninja` at all, so a `PATH`
    /// assembled in the wrong order builds with them or not at all.
    ///
    /// Ignored by default because it needs a real install (`~/.espressif`).
    #[tokio::test]
    #[ignore = "requires a real ESP-IDF install (~/.espressif)"]
    async fn the_synthesised_environment_resolves_every_tool_to_the_install() {
        let install = resolve_idf_install().expect("an ESP-IDF install on this machine");
        let env = install.env();
        let path = env
            .iter()
            .find(|(key, _)| key == "PATH")
            .map(|(_, value)| value.clone())
            .expect("the synthesised environment states PATH");

        for key in [
            "IDF_PATH",
            "IDF_TOOLS_PATH",
            "IDF_PYTHON_ENV_PATH",
            "ESP_ROM_ELF_DIR",
            "ESP_IDF_VERSION",
        ] {
            assert!(
                env.iter().any(|(stated, _)| stated == key),
                "{key} is part of the environment a build runs in: {env:?}"
            );
        }

        // `python` — what the shebang resolves — is the venv's, in front of every other interpreter
        // this machine has.
        let venv_bin = install
            .python()
            .expect("the venv interpreter")
            .parent()
            .map(Path::to_path_buf)
            .expect("the venv has a bin directory");
        assert!(
            first_python_bin_dir(Some(&path))
                .map(|dir| same_dir(&dir, &venv_bin))
                .unwrap_or(false),
            "`python` on the synthesised PATH is not the venv's ({}): {path}",
            venv_bin.display()
        );

        // `cmake` and `ninja` come from the tools directory IDF installed, never from the system.
        let tools = install.tools_path.join("tools");
        for exe in ["cmake", "ninja"] {
            let resolved = first_bin_on_path(&path, exe)
                .unwrap_or_else(|| panic!("no `{exe}` on the synthesised PATH: {path}"));
            assert!(
                resolved.starts_with(&tools),
                "`{exe}` resolved to {} — outside the tools directory {}",
                resolved.display(),
                tools.display()
            );
        }

        // And the whole point of it: `idf.py` runs in that environment, through the venv, and
        // names the install it is.
        let (python, idf_py) = install
            .idf_py_invocation()
            .expect("a venv interpreter and idf.py");
        let output = run_cmd_with_env(
            &install.idf_path,
            &python.to_string_lossy(),
            &[&idf_py.to_string_lossy(), "--version"],
            &env,
        )
        .await
        .expect("running idf.py --version");
        assert!(
            output.success && output.output.contains("ESP-IDF v"),
            "`idf.py --version` in the synthesised environment: {}",
            output.output
        );
    }

    /// The live **repair** — the whole point of the module, run against the real `~/.espressif`.
    ///
    /// Ignored by default because it downloads from `dl.espressif.com` and writes into the tools
    /// directory. The assertion is the user-facing outcome, not the installer's exit code: after the
    /// repair `export.sh` must **activate**, which is exactly what its missing debug tools stopped it
    /// from doing.
    #[tokio::test]
    #[ignore = "downloads ESP-IDF tools into ~/.espressif"]
    async fn the_live_repair_makes_the_environment_exportable() {
        let repair = repair_idf_environment().await;
        eprintln!("{repair:#?}");
        assert!(repair.success, "repair failed: {}", repair.message);
        let after = repair.after.expect("a repair reports the doctor after it");
        assert!(
            after.export_sh_works,
            "`export.sh` still does not activate after installing {}: {}",
            repair.installed.join(", "),
            after.detail
        );
    }
}
