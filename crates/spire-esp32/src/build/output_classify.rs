// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! Reading a build's raw output into the lines a person is meant to act on.
//!
//! A build's stdout+stderr is not a verdict. `idf.py` and `cmake` print progress, warnings from
//! kconfig and the component manager, and — when something is genuinely wrong — errors. The
//! verdict is the exit status; this module decides, line by line, which of the rest is a **warning**
//! (the build carried on) and which is an **error** (the build failed, and this is why), so the app
//! can surface the second and not the first.
//!
//! The policy lives here, in one tested place, for the same reason
//! [`super::generic_helpers::group_diagnostics`] keeps the repair pass's reading here: *a warning is
//! not a broken build*. In a project the app generates itself that is not a stylistic preference —
//! there is no text editor to open and no line to change, so a warning shown as though it were a
//! problem is a request to fix something nobody can fix. The kconfig forms are the ones a real
//! build printed: `<choice TINYUSB_NET_MODE> … defined with type unknown` came from the component
//! manager, and the build went on to succeed.
//!
//! The exit status gates the error half. `error:` on its own is not enough to call a line an error,
//! because a successful build can quote one in a message; only a build that already failed turns a
//! line that names an error into the reason it did.

use super::BuildEvent;

/// What one line of build output means for the person watching it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineLevel {
    /// Ordinary progress or information: a line nobody has to act on.
    Info,
    /// A warning: the build carries on, and nothing needs fixing.
    Warning,
    /// An error: the build failed, and this line is why.
    Error,
    /// A `[N/M] Building …` / `Compiling …` progress line.
    Compiling,
}

impl LineLevel {
    /// The string a [`BuildEvent`] carries, matching what the UI renders.
    pub fn as_str(self) -> &'static str {
        match self {
            LineLevel::Info => "info",
            LineLevel::Warning => "warning",
            LineLevel::Error => "error",
            LineLevel::Compiling => "compiling",
        }
    }
}

/// Substrings that mark a line as a warning, compared against the lower-cased line.
///
/// The kconfig forms — `defined with type unknown`, `defined without a prompt`, `not contained in
/// the choice` — are what kconfiglib says about a `choice` another component did not fully declare;
/// `TINYUSB_NET_MODE` is the one a real ESP-IDF build printed, and the build succeeded anyway.
/// `notice:` and `skipping optional dependency` are the component manager's, and are equally not a
/// problem.
const WARNING_MARKERS: &[&str] = &[
    "warning:",
    "warning #",
    "warning generated",
    "cmake warning",
    "notice:",
    "skipping optional dependency",
    "defined with type unknown",
    "defined without a prompt",
    "not contained in the choice",
];

/// Substrings that mark a line as an error, compared against the lower-cased line.
///
/// Consulted only when the exit status already said the build failed, so a line that merely
/// mentions one in a passing build stays information.
const ERROR_MARKERS: &[&str] = &[
    "error:",
    "fatal error",
    "cmake error",
    "ninja: build stopped",
    "ninja: error",
    "error 1",
    "failed:",
    "undefined reference to",
    "no such file or directory",
];

/// Classify one line of build output.
///
/// `build_failed` is the exit status: when it is `false` nothing is an error, because a warning or a
/// line that merely quotes one did not stop the build. When it is `true`, an error marker makes the
/// line an error, so the reason survives to whatever shows the failure.
pub fn classify_line(line: &str, build_failed: bool) -> LineLevel {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return LineLevel::Info;
    }
    let lower = trimmed.to_ascii_lowercase();
    // Warnings first: a `cmake warning` message may quote an `error:` from elsewhere, and must not
    // be read as one; and a kconfig notice is a warning whether the build passed or failed.
    if WARNING_MARKERS.iter().any(|marker| lower.contains(marker)) {
        return LineLevel::Warning;
    }
    if build_failed && ERROR_MARKERS.iter().any(|marker| lower.contains(marker)) {
        return LineLevel::Error;
    }
    if is_progress_line(trimmed) {
        return LineLevel::Compiling;
    }
    LineLevel::Info
}

/// A line that reports what the build is doing rather than what it found: CMake and ninja prefix
/// these with `[ 12%]` / `[571/1032]`, cargo with `Compiling`.
fn is_progress_line(trimmed: &str) -> bool {
    trimmed.starts_with("Compiling ")
        || (trimmed.starts_with('[')
            && (trimmed.contains("Building ")
                || trimmed.contains("Generating ")
                || trimmed.contains("Linking ")))
}

/// Read a whole raw output into streaming events, one per non-empty line.
///
/// Every line is kept — the classified events are what the UI's build log renders, warning in
/// yellow and error in red — but `build_failed` decides whether any of them is allowed to be an
/// error. The result is the same list for a shown log and a stored one, so a module that streams per
/// line and a module that only reports the run agree about what each line was.
pub fn events_for_output(text: &str, build_failed: bool) -> Vec<BuildEvent> {
    text.lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .map(|line| BuildEvent {
            line: line.to_string(),
            level: classify_line(line, build_failed).as_str().to_string(),
            target: None,
            file: None,
            line_number: None,
            message: None,
            detail: None,
        })
        .collect()
}

/// The event a module sends when the run **never started** — a missing `REQUIRES`, a refused plan,
/// a command that could not be spawned.
///
/// There is no output to classify and no progress to report, so the message *is* the error: it is
/// the only line the person gets, and it has to arrive at `error` severity or the surface that shows
/// failures would have nothing to show.
pub fn refusal_event(message: &str) -> BuildEvent {
    BuildEvent {
        line: message.to_string(),
        level: LineLevel::Error.as_str().to_string(),
        target: None,
        file: None,
        line_number: None,
        message: None,
        detail: None,
    }
}

/// Every line at `want` severity, trimmed — for a surface that shows only that severity.
pub fn lines_at(text: &str, want: LineLevel, build_failed: bool) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && classify_line(line, build_failed) == want)
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The warning a real ESP-IDF build printed, and the reason this module exists: it is a
    /// kconfig notice about a `choice` the component manager did not fully declare, the build
    /// succeeded, and nothing about it is a thing to fix.
    #[test]
    fn a_kconfig_choice_with_no_type_is_a_warning_not_an_error() {
        let block = "CMake Warning at /idf/components/tinyusb/Kconfig:12 (message):\n\
                     <choice TINYUSB_NET_MODE> defined with type unknown, but it is not contained\n\
                     in any if/choice block\n\
                     -- Configuring done\n";

        assert_eq!(
            classify_line(
                "<choice TINYUSB_NET_MODE> defined with type unknown, but it is not contained",
                true
            ),
            LineLevel::Warning,
            "a kconfig notice stays a warning even in a run whose exit status is a failure"
        );

        let events = events_for_output(block, true);
        assert!(
            events.iter().all(|ev| ev.level != "error"),
            "a successful build's kconfig notice must never be an error: {events:?}"
        );
        assert!(events
            .iter()
            .any(|ev| ev.level == "warning" && ev.line.contains("type unknown")));
    }

    /// The component manager's other notices are the same kind of noise: printed, not a problem.
    #[test]
    fn component_manager_notices_are_warnings() {
        for line in [
            "NOTICE: Skipping optional dependency: esp_wifi",
            "Skipping optional dependency: something",
            "<choice X> defined without a prompt",
            "warning: unused parameter 'x'",
            "CMake Warning (dev) at CMakeLists.txt:3:",
        ] {
            assert_eq!(
                classify_line(line, false),
                LineLevel::Warning,
                "`{line}` is a warning"
            );
        }
    }

    /// A successful build has no error lines, whatever its output quotes.
    #[test]
    fn a_successful_build_has_no_error_lines() {
        let output = "warning: something to note\n\
                      the compiler said: error: but this line is only quoting it\n\
                      [ 42%] Building CXX object here\n\
                      Project build complete.\n";

        let events = events_for_output(output, false);
        assert!(events.iter().all(|ev| ev.level != "error"));
        assert!(lines_at(output, LineLevel::Error, false).is_empty());
    }

    /// A failed build keeps the lines that say why — and they are the ones a banner should show.
    #[test]
    fn a_failed_build_keeps_its_error_lines() {
        let output = "CMake Error at CMakeLists.txt:12 (target_link_libraries):\n\
                      ninja: build stopped: subcommand failed.\n\
                      /src/main.cpp:12:5: error: 'foo' was not declared in this scope\n";
        let errors = lines_at(output, LineLevel::Error, true);
        assert_eq!(errors.len(), 3, "{errors:?}");
        assert!(errors.last().unwrap().contains("was not declared"));
    }

    /// A run that never started has no output to read: its message is the whole of what it says, and
    /// it arrives as an error so the banner and the log have something to show.
    #[test]
    fn a_refusal_is_an_error_line() {
        let event = refusal_event("Component 'nope' not found in REQUIRES");
        assert_eq!(event.level, "error");
        assert_eq!(event.line, "Component 'nope' not found in REQUIRES");
        assert!(event.target.is_none() && event.file.is_none());
    }

    /// `[N/M]`/`Compiling` progress is its own level so the log can render it quietly.
    #[test]
    fn progress_lines_are_compiling() {
        for line in [
            "Compiling spire-core v0.1.0",
            "[571/1032] Building CXX object esp-idf/main/CMakeFiles/__idf_main.dir/app.cpp.obj",
            "[ 7%] Generating something",
        ] {
            assert_eq!(classify_line(line, false), LineLevel::Compiling, "`{line}`");
        }
    }

    /// A progress line that names a **file** called `error.c` is still progress. ESP-IDF's mbedtls
    /// has one (`mbedtls/library/error.c`), and a real build printed it as
    /// `[774/1074] Building C object …/error.c.obj`; read as an error it would be the first thing a
    /// failed build's banner shouted, about a file nothing is wrong with.
    #[test]
    fn a_progress_line_naming_error_c_is_not_an_error() {
        let line = "[774/1074] Building C object esp-idf/mbedtls/mbedtls/library/\
                    CMakeFiles/mbedcrypto.dir/error.c.obj";
        assert_eq!(classify_line(line, true), LineLevel::Compiling);
        assert_eq!(
            classify_line(
                "esp_tls_error_capture.c.obj: error: something really is wrong",
                true
            ),
            LineLevel::Error,
            "the marker is `error:`, not the word in a filename"
        );
    }
}
