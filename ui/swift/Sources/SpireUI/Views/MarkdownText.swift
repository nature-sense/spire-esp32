import SwiftUI

/// Renders markdown as real blocks: headings, bullet/numbered lists, fenced
/// code blocks and paragraphs each on their own line.
///
/// Foundation's `AttributedString(markdown:)` parses these fine but strips the
/// block-level newlines out of the character stream (they become
/// `presentationIntent`s that SwiftUI `Text` does not lay out), so the whole
/// answer collapses into one wrapped paragraph. We therefore split the
/// markdown into blocks ourselves and hand the parser only a single block at a
/// time, where it can only apply inline styling (bold/italic/code/links).
struct MarkdownText: View {
    @Environment(AppTheme.self) private var theme

    let text: String

    init(_ text: String) { self.text = text }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(Array(Self.blocks(from: text).enumerated()), id: \.offset) { _, block in
                blockView(block)
            }
        }
        // Prose is reading text: paragraphs, bullets and list numbers inherit this, while headings and
        // code blocks state their own size.
        .font(.appBody)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder
    private func blockView(_ block: Block) -> some View {
        switch block.kind {
        case .heading(let level):
            Text(inline(block.text))
                .font(Self.headingFont(level))
        case .code:
            Text(codeText(block.text))
                .font(.appSmall.monospaced())
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(ControlMetrics.spacing)
                // The same well a search field and the chat composer sit in: "this is text you could
                // read or type", not another card.
                .fieldWell()
        case .bullet:
            HStack(alignment: .top, spacing: ControlMetrics.spacing) {
                Text("•").foregroundStyle(theme.textTertiary)
                Text(inline(block.text))
            }
        case .numbered(let n):
            HStack(alignment: .top, spacing: ControlMetrics.spacing) {
                Text("\(n).").foregroundStyle(theme.textTertiary).monospacedDigit()
                Text(inline(block.text))
            }
        case .paragraph:
            Text(inline(block.text))
        }
    }

    /// Inline markdown only — safe here because a single block contains no
    /// block-level breaks the parser could drop.
    private func inline(_ s: String) -> AttributedString {
        (try? AttributedString(markdown: s)) ?? AttributedString(s)
    }

    private func codeText(_ s: String) -> String {
        var t = s
        while t.hasSuffix("\n") { t.removeLast() }
        return t
    }

    private struct Block {
        enum Kind {
            case heading(Int)
            case code
            case bullet
            case numbered(Int)
            case paragraph
        }
        let kind: Kind
        let text: String
    }

    private static func headingFont(_ level: Int) -> Font {
        switch level {
        case 1: return .appTitle2.weight(.semibold)
        case 2: return .appTitle3.weight(.semibold)
        default: return .appHeading
        }
    }

    private static func blocks(from raw: String) -> [Block] {
        let lines = raw.components(separatedBy: "\n")
        var out: [Block] = []
        var i = 0
        while i < lines.count {
            let line = lines[i].trimmingCharacters(in: .whitespaces)
            if line.isEmpty {
                i += 1
                continue
            }
            // Fenced code block (blank lines inside are preserved).
            if line.hasPrefix("```") {
                var code: [String] = []
                i += 1
                while i < lines.count && !lines[i].trimmingCharacters(in: .whitespaces).hasPrefix("```") {
                    code.append(lines[i])
                    i += 1
                }
                if i < lines.count { i += 1 } // skip the closing fence
                if !code.isEmpty {
                    out.append(Block(kind: .code, text: code.joined(separator: "\n")))
                }
                continue
            }
            // ATX heading.
            if let level = headingLevel(line) {
                let body = stripClosingHashes(String(line.dropFirst(level)))
                if !body.isEmpty {
                    out.append(Block(kind: .heading(level), text: body))
                }
                i += 1
                continue
            }
            // Bullet list (contiguous lines). A wrapped bullet continues on more-indented lines;
            // those belong to the item, not to a paragraph detached below it, so fold them in with
            // a space (markdown's own rendering of a soft break).
            if bulletItem(line) != nil {
                while i < lines.count {
                    let raw = lines[i]
                    guard let item = bulletItem(raw.trimmingCharacters(in: .whitespaces)) else { break }
                    let indent = leadingWhitespaceCount(raw)
                    var parts = [item]
                    i += 1
                    while i < lines.count {
                        let cont = lines[i]
                        let contTrim = cont.trimmingCharacters(in: .whitespaces)
                        guard !contTrim.isEmpty,
                              leadingWhitespaceCount(cont) > indent,
                              bulletItem(contTrim) == nil,
                              numberedItem(contTrim) == nil,
                              headingLevel(contTrim) == nil,
                              !contTrim.hasPrefix("```")
                        else { break }
                        parts.append(contTrim)
                        i += 1
                    }
                    out.append(Block(kind: .bullet, text: parts.joined(separator: " ")))
                }
                continue
            }
            // Numbered list (contiguous lines).
            if numberedItem(line) != nil {
                var items: [String] = []
                while i < lines.count, let item = numberedItem(lines[i].trimmingCharacters(in: .whitespaces)) {
                    items.append(item)
                    i += 1
                }
                for (idx, item) in items.enumerated() {
                    out.append(Block(kind: .numbered(idx + 1), text: item))
                }
                continue
            }
            // Paragraph: collect until a blank or structural line.
            var para: [String] = []
            while i < lines.count {
                let t = lines[i]
                let tr = t.trimmingCharacters(in: .whitespaces)
                if tr.isEmpty || tr.hasPrefix("```")
                    || headingLevel(tr) != nil || bulletItem(tr) != nil || numberedItem(tr) != nil {
                    break
                }
                para.append(t)
                i += 1
            }
            if !para.isEmpty {
                out.append(Block(kind: .paragraph, text: para.joined(separator: "\n")))
            }
        }
        return out
    }

    private static func headingLevel(_ s: String) -> Int? {
        var level = 0
        for ch in s {
            if ch == "#" { level += 1 } else { break }
        }
        guard level > 0, level <= 6 else { return nil }
        let rest = s.dropFirst(level)
        guard rest.isEmpty || rest.first == " " else { return nil }
        return level
    }

    private static func stripClosingHashes(_ s: String) -> String {
        var t = s.trimmingCharacters(in: .whitespaces)
        while t.hasSuffix("#") { t = String(t.dropLast()).trimmingCharacters(in: .whitespaces) }
        return t
    }

    /// Returns the text after a bullet marker (`- `, `* `, `+ `) if any.
    private static func bulletItem(_ s: String) -> String? {
        for marker in ["- ", "* ", "+ "] where s.hasPrefix(marker) {
            return String(s.dropFirst(marker.count)).trimmingCharacters(in: .whitespaces)
        }
        return nil
    }

    /// How far a line is indented, for telling a bullet's own wrapped continuation lines from the
    /// next item or paragraph.
    private static func leadingWhitespaceCount(_ s: String) -> Int {
        s.prefix(while: { $0 == " " || $0 == "\t" }).count
    }

    /// Returns the text after a numbered marker (`1. `, `2) `) if any.
    private static func numberedItem(_ s: String) -> String? {
        var digits = ""
        for ch in s {
            if ch.isNumber { digits.append(ch) } else { break }
        }
        guard !digits.isEmpty else { return nil }
        let rest = String(s.dropFirst(digits.count))
        guard rest.hasPrefix(". ") || rest.hasPrefix(") ") || rest == "." || rest == ")" else { return nil }
        return String(rest.dropFirst(rest == "." || rest == ")" ? 1 : 2)).trimmingCharacters(in: .whitespaces)
    }
}
