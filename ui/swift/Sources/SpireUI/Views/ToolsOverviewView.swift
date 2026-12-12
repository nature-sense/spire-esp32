import SwiftUI
import AppKit

/// Full-screen overview of all available tools: core built-in tools, build-system
/// tools (grouped by build type), and general-purpose MCP servers — each in its
/// own scrollable column, all tools expanded and visible.
struct ToolsOverviewView: View {
    @Environment(SpireBridge.self) private var bridge
    @Environment(AppTheme.self) private var theme


    private var buildServers: [McpServerInfo] {
        bridge.mcpServers.filter { $0.name != "spire" && $0.buildType != nil }
    }

    private var generalServers: [McpServerInfo] {
        bridge.mcpServers.filter { $0.name != "spire" && $0.buildType == nil }
    }

    private var buildTypes: [String] {
        Array(Set(buildServers.compactMap { $0.buildType })).sorted()
    }

    // MARK: - Tool filtering

    private var coreTools: [McpToolInfo] {
        bridge.allTools.filter { tool in
            tool.name.hasPrefix("filesystem_")
                || tool.name.hasPrefix("git_")
                || tool.name.hasPrefix("process_")
                || tool.name.hasPrefix("search_")
                || tool.name.hasPrefix("search/")   // web search tools (search/web, search/wikipedia…)
                || tool.name.hasPrefix("terminal_")
                || tool.name.hasPrefix("system/")
                || tool.name.hasPrefix("chat/")
                || tool.name.hasPrefix("tools/")
        }
    }

    private var buildTools: [McpToolInfo] {
        bridge.allTools.filter { $0.name.hasPrefix("build_") }
    }

    private func mcpTools(for buildType: String) -> [McpToolInfo] {
        let serverNames = Set(buildServers.filter { $0.buildType == buildType }.map(\.name))
        return bridge.allTools.filter { tool in
            tool.name.contains("/") && serverNames.contains(String(tool.name.split(separator: "/").first ?? ""))
        }
    }

    private func generalServerTools(for serverName: String) -> [McpToolInfo] {
        bridge.allTools.filter { tool in
            tool.name.contains("/") && tool.name.hasPrefix("\(serverName)/")
        }
    }

    // MARK: - View

    var body: some View {
        VStack(spacing: 0) {
            FoundationHeader(FoundationSection.tools.rawValue,
                             subtitle: FoundationSection.tools.summary)
            Divider().overlay(theme.divider)
            panes
        }
        .background(theme.background)
        .task {
            // Fetch all tools regardless of server count
            await bridge.fetchAllTools()
            // Retry servers a few times since MCP servers start asynchronously
            for _ in 0..<3 {
                await bridge.fetchMcpServers()
                if !bridge.mcpServers.isEmpty { break }
                if bridge.mcpServersError != nil { break }
                try? await Task.sleep(nanoseconds: 1_000_000_000)
            }
            await bridge.fetchAllTools()
        }
    }

    /// The three columns side by side — the screen's whole content, with the header as chrome above.
    private var panes: some View {
        HStack(spacing: 0) {
            column("Core", icon: "wrench.and.screwdriver", count: coreTools.count) {
                if bridge.allToolsLoading && coreTools.isEmpty {
                    ProgressView().controlSize(.small)
                } else if coreTools.isEmpty {
                    empty("No core tools")
                } else {
                    ForEach(coreTools) { tool in
                        FlatToolRow(tool: tool)
                    }
                }
            }

            Divider().overlay(theme.divider)

            column("Build", icon: "hammer", count: buildTools.count + toolCount(of: buildServers)) {
                // Generic build tools (build_analyze, etc.)
                ForEach(buildTools) { tool in
                    FlatToolRow(tool: tool)
                }

                // Build-type sections
                ForEach(buildTypes, id: \.self) { buildType in
                    let servers = buildServers.filter { $0.buildType == buildType }
                    SectionHeading(buildType)
                        .padding(.top, ControlMetrics.spacing)
                    ForEach(servers) { server in
                        serverHeading(server.name, toolCount: server.toolCount)
                        ForEach(mcpTools(for: buildType)) { tool in
                            FlatToolRow(tool: tool)
                        }
                    }
                }
            }

            Divider().overlay(theme.divider)

            column("General MCP", icon: "server.rack", count: toolCount(of: generalServers)) {
                if generalServers.isEmpty {
                    empty("No general MCP servers")
                } else {
                    ForEach(generalServers) { server in
                        serverHeading(server.name, toolCount: server.toolCount)
                        ForEach(generalServerTools(for: server.name)) { tool in
                            FlatToolRow(tool: tool)
                        }
                    }
                }
            }
        }
    }

    /// One column: a title with how many tools it holds, then its sections and its tool cards.
    ///
    /// The three columns are the same structure — a titled scroll of cards — because they answer the same
    /// kind of question ("what can I call, and what does it say"). They used to be three header
    /// treatments in three palette colours, none of them the app's.
    private func column(_ title: String, icon: String, count: Int,
                        @ViewBuilder _ content: () -> some View) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: ControlMetrics.spacing) {
                HStack(spacing: 6) {
                    Label(title, systemImage: icon)
                        .font(.appHeading)
                        .foregroundStyle(theme.textPrimary)
                    Spacer(minLength: 0)
                    Pill("\(count)")
                }
                content()
            }
            .padding(ControlMetrics.cardPadding)
        }
    }

    /// A server's name and how many tools it lists: the card list's own title, one step below a
    /// build-type section.
    private func serverHeading(_ name: String, toolCount: Int) -> some View {
        HStack(spacing: 6) {
            Text(name)
                .font(.appSmall.weight(.medium))
                .foregroundStyle(theme.textSecondary)
                .lineLimit(1)
            Pill("\(toolCount)")
            Spacer(minLength: 0)
        }
        .padding(.top, 6)
    }

    private func empty(_ text: String) -> some View {
        Text(text)
            .font(.appSmall)
            .foregroundStyle(theme.textTertiary)
            .frame(maxWidth: .infinity, alignment: .leading)
    }

    /// How many tools a set of servers lists. A tool's name names its server (`server/tool`), so this
    /// is the same filter the rows are drawn from, counted once for the column's title.
    private func toolCount(of servers: [McpServerInfo]) -> Int {
        let names = Set(servers.map(\.name))
        return bridge.allTools.filter { tool in
            guard let server = tool.name.split(separator: "/").first else { return false }
            return names.contains(String(server))
        }.count
    }
}

/// A flat tool row: monospaced name with description underneath — no collapse.
///
/// It is a card (`cardStyle`), the surface a board or a component is drawn on in the other panes, so
/// the three columns read as lists of things rather than as three walls of text.
struct FlatToolRow: View {
    @Environment(AppTheme.self) private var theme

    let tool: McpToolInfo

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(tool.name)
                .font(.appSubheading.monospaced())
                .foregroundStyle(theme.textPrimary)
            if let desc = tool.description, !desc.isEmpty {
                Text(desc)
                    .font(.appSmall)
                    .foregroundStyle(theme.textSecondary)
                    .lineLimit(2)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .cardStyle(theme: theme)
    }
}

/// A build-system name as the app's one capsule.
///
/// It used to tint itself by language — ten systems, ten hues — which put a second palette beside the
/// accent's, whose meaning everywhere else is "this is selected / ours". The word already says which
/// build system it is, so the badge takes the neutral tone every other fact takes.
struct BuildTypeBadge: View {
    let buildType: String

    var body: some View {
        Pill(buildType)
    }
}