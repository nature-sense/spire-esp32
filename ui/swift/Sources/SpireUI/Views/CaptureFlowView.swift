import SwiftUI

/// The capture's stages as a vertical stepper — the answer to "where are we, and if it stopped,
/// where did it stop?" for a board or chip capture.
///
/// One row per stage: a glyph for its state, the stage's name, and — for a stage that refused — the
/// tool's own refusal under it. A stage whose facts are stated but unconfirmed carries an amber line
/// and is **not** a failure: the catalogue accepted the document, and the capture is honest for
/// naming what nobody has confirmed yet.
///
/// Deliberately dumb: every word it draws comes from `CaptureFlowSnapshot`, which the coordinator
/// derived from tool results, so the stepper cannot claim more than the flow did. It reads no
/// bridge state, which is what lets the same view serve the floating panel, the Actions pane, the
/// capture sheet and the application's design card — only `compact` differs between them.
struct CaptureFlowView: View {
    @Environment(AppTheme.self) private var theme

    let snapshot: CaptureFlowSnapshot
    /// The project's Actions pane: one line instead of a stack of stages.
    var compact: Bool = false

    var body: some View {
        if compact {
            compactRow
        } else {
            stepper
        }
    }

    /// The full stepper: one row per stage, then the verdict — or, while the flow sits at rest on a
    /// question the model asked, a line that says so rather than leaving a spinner running.
    private var stepper: some View {
        VStack(alignment: .leading, spacing: 3) {
            ForEach(snapshot.stages) { stage in
                row(stage)
            }
            if let verdict = snapshot.verdict {
                Text(verdictText(verdict))
                    .font(.appMicro.weight(.semibold))
                    .foregroundStyle(verdictColour(verdict))
                    .padding(.top, 2)
            } else if snapshot.isWaiting {
                Text("… waiting for your answer")
                    .font(.appMicro)
                    .foregroundStyle(theme.textTertiary)
                    .padding(.top, 2)
            }
        }
    }

    /// The compact pane's one line: the verdict, or the refusal's own words, or the stage being
    /// worked on — whichever says the most in one line.
    private var compactRow: some View {
        HStack(spacing: 6) {
            Image(systemName: compactGlyph)
                .font(.appMicro)
                .foregroundStyle(compactColour)
            Text(snapshot.summary)
                .font(.appMicro)
                .foregroundStyle(theme.textSecondary)
                .lineLimit(1)
                .truncationMode(.tail)
        }
    }

    private func row(_ stage: CaptureFlowStage) -> some View {
        HStack(alignment: .top, spacing: 6) {
            Image(systemName: glyph(for: stage))
                .font(.appMicro)
                .foregroundStyle(colour(for: stage))
                .frame(width: 12, alignment: .center)
            VStack(alignment: .leading, spacing: 1) {
                Text(stage.label)
                    .font(.appMicro)
                    .foregroundStyle(
                        stage.isPending || stage.isSkipped
                            ? theme.textTertiary : theme.textSecondary
                    )
                if let detail = stage.detail, !detail.isEmpty {
                    Text(detail)
                        .font(.appMicro)
                        .foregroundStyle(stage.isFailed ? .red : .orange)
                        .lineLimit(2)
                        .truncationMode(.tail)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if stage.hiddenDiagnostics > 0 {
                    Text("+\(stage.hiddenDiagnostics) more")
                        .font(.appMicro)
                        .foregroundStyle(theme.textTertiary)
                }
            }
            Spacer(minLength: 0)
        }
    }

    private func glyph(for stage: CaptureFlowStage) -> String {
        switch stage.state {
        case "active": return "arrow.triangle.2.circlepath"
        case "done": return "checkmark.circle.fill"
        case "failed": return "xmark.circle.fill"
        case "skipped": return "minus.circle"
        default: return "circle"
        }
    }

    private func colour(for stage: CaptureFlowStage) -> Color {
        switch stage.state {
        case "active": return .orange
        case "done": return .green
        case "failed": return .red
        default: return theme.textTertiary
        }
    }

    private var compactGlyph: String {
        switch snapshot.verdict {
        case .captured: return "checkmark.circle.fill"
        case .failed: return "xmark.circle.fill"
        case nil:
            return snapshot.stages.contains(where: { $0.isActive })
                ? "arrow.triangle.2.circlepath" : "circle"
        }
    }

    private var compactColour: Color {
        switch snapshot.verdict {
        case .captured: return .green
        case .failed: return .red
        case nil: return snapshot.stages.contains(where: { $0.isActive })
            ? .orange : theme.textTertiary
        }
    }

    private func verdictText(_ verdict: CaptureFlowVerdict) -> String {
        switch verdict {
        case .captured(let id):
            return id.map { "✓ Captured `\($0)`" } ?? "✓ Captured"
        case .failed(let stage):
            return "✗ Failed at \(stage.lowercased())"
        }
    }

    private func verdictColour(_ verdict: CaptureFlowVerdict) -> Color {
        switch verdict {
        case .captured: return .green
        case .failed: return .red
        }
    }
}
