import Foundation

/// What a finished build/lint/fix says to a person — and what it deliberately leaves out.
///
/// The verdict is the exit status; everything else the tool printed is either a warning that did
/// not stop the build or an error that did. In a project this app generates there is no text editor
/// to open and no line to change, so a warning shown as though it were a problem asks for a fix
/// nobody can make. This decides which lines a surface shows, in one place, so the banner, the chat
/// message and the build log agree — and so the rule is testable without a running backend.
///
/// The classification itself lives in Rust (`build::output_classify`) and arrives on each
/// `BuildEventLine` as its `level`; this reads those levels, plus a light fallback for a module that
/// streams no per-line events and puts everything in `output`.
enum BuildSurfacing {
    /// How many error lines a failure puts in the banner before it points at the build log.
    static let bannerErrorLimit = 25

    struct Summary: Equatable {
        /// `✅ Build succeeded` / `❌ Build failed`.
        let headline: String
        /// Lines under the banner headline. Empty when there is nothing worth saying.
        let bannerDetail: [String]
        /// The chat message body: the headline, plus the errors when the build failed.
        let chatContent: String

        /// The banner text: headline and detail on separate lines.
        var bannerText: String {
            bannerDetail.isEmpty
                ? headline
                : headline + "\n" + bannerDetail.joined(separator: "\n")
        }
    }

    /// Summarize a finished run for the two surfaces that shout: the banner and the chat.
    ///
    /// A success says so and, when there were warnings, how many — but it never repeats them, because
    /// nothing about them is actionable. A failure says so and shows the error lines, which are the
    /// reason to look. `error` is the run's own refusal — a module that declines before it starts, a
    /// missing `REQUIRES` — which is a genuine error even though it produced no output line.
    static func summary(
        verb: String,
        success: Bool,
        durationSecs: Double?,
        events: [SpireBridge.BuildEventLine],
        error: String? = nil
    ) -> Summary {
        var errors = events
            .filter { $0.level == "error" }
            .map { $0.message ?? $0.line }
        if !success, let error, !error.isEmpty, !errors.contains(error) {
            errors.insert(error, at: 0)
        }
        let warningCount = events.filter { $0.level == "warning" }.count

        let headline = success ? "✅ \(verb) succeeded" : "❌ \(verb) failed"
        var detail: [String] = []
        if success {
            if warningCount > 0 {
                let noun = warningCount == 1 ? "warning" : "warnings"
                detail.append("\(warningCount) \(noun) — logged, nothing to fix")
            }
            if let secs = durationSecs {
                detail.append(String(format: "%.1fs", secs))
            }
        } else if errors.isEmpty {
            detail.append("No error line was captured — open the build log.")
        } else {
            detail.append(contentsOf: errors.prefix(bannerErrorLimit))
            if errors.count > bannerErrorLimit {
                detail.append("… and \(errors.count - bannerErrorLimit) more (open the build log)")
            }
        }

        var chat = headline
        if !success, !errors.isEmpty {
            chat += "\n\n```\n" + errors.joined(separator: "\n") + "\n```"
        }
        return Summary(headline: headline, bannerDetail: detail, chatContent: chat)
    }

    /// Lines from a module that streams no per-line events: enough classification that a failure's
    /// reason is not buried in progress lines, and that a successful run's notices are warnings and
    /// never errors.
    static func fallbackEvents(output: String, success: Bool) -> [SpireBridge.BuildEventLine] {
        output.split(separator: "\n").compactMap { raw in
            let trimmed = raw.trimmingCharacters(in: .whitespaces)
            guard !trimmed.isEmpty else { return nil }
            let level: String
            if success {
                level = looksLikeWarning(trimmed) ? "warning" : "info"
            } else if looksLikeError(trimmed) {
                level = "error"
            } else {
                level = looksLikeWarning(trimmed) ? "warning" : "info"
            }
            return SpireBridge.BuildEventLine(line: String(raw), level: level, target: nil)
        }
    }

    private static func looksLikeWarning(_ s: String) -> Bool {
        let l = s.lowercased()
        return l.contains("warning") || l.contains("notice:")
            || l.contains("defined with type unknown")
            || l.contains("defined without a prompt")
            || l.contains("not contained in the choice")
            || l.contains("skipping optional dependency")
    }

    private static func looksLikeError(_ s: String) -> Bool {
        let l = s.lowercased()
        return l.contains("error") || l.contains("fatal") || l.contains("failed")
            || l.contains("undefined reference") || l.contains("no such file")
    }
}
