import SwiftUI
import AppKit

/// A row in the Corpora pane: an ingested domain, or a corpus declared by an
/// ingest script that hasn't been ingested yet.
private struct CorpusEntry: Identifiable {
    let id: String
    let domain: RagDomainInfo?
}

/// The RAG panel: ingested corpora/domains (driven by the available ingest
/// scripts), ingest controls, corpus state, and semantic search. Corpora are
/// named by the scripts themselves — no build-platform coupling.
struct RagView: View {
    @Environment(SpireBridge.self) private var bridge
    @Environment(AppTheme.self) private var theme

    @State private var domains: [RagDomainInfo] = []
    @State private var manifests: [RagManifestInfo] = []
    @State private var selectedCorpusId: String?
    @State private var loading = true

    // Search state
    @State private var searchQuery = ""
    @State private var searchResults: [RagChunkResult] = []
    @State private var searching = false

    // Ingest state
    @State private var ingestingPath: String?
    @State private var installingDocs = false
    @State private var lastIngestMessage: String?
    /// Per-domain persisted per-source statuses (fetched from the
    /// KnowledgeStore on load — visible WITHOUT re-ingesting).
    @State private var sourcesByDomain: [String: [RagSourceStatus]] = [:]

    var body: some View {
        VStack(spacing: 0) {
            FoundationHeader(FoundationSection.knowledge.rawValue,
                             subtitle: FoundationSection.knowledge.summary)
            Divider().overlay(theme.divider)

            HStack(spacing: 0) {
                // ── Left: corpora (from ingested domains + ingest scripts) ──
                corpusList
                    .frame(width: 245)

                Divider().overlay(theme.divider)

                // ── Center: manifests + ingest control ──
                manifestPane
                    .frame(width: 340)

                Divider().overlay(theme.divider)

                // ── Right: state + search ──
                detailPane
                    .frame(maxWidth: .infinity)
            }
        }
        .background(theme.background)
        .task { await load() }
    }

    /// Fresh load of domain summaries + ingest scripts.
    private func load() async {
        loading = true
        async let ds = bridge.fetchRagDomains()
        async let ms = bridge.fetchRagManifests()
        let (d, m) = await (ds, ms)
        domains = d
        manifests = m
        // Persisted per-source status (survives reloads; no ingest required).
        var byDomain: [String: [RagSourceStatus]] = [:]
        for manifest in m {
            let dom = manifest.domain
            if !dom.isEmpty && byDomain[dom] == nil {
                byDomain[dom] = await bridge.fetchRagSources(domain: dom)
            }
        }
        sourcesByDomain = byDomain
        if selectedCorpusId == nil {
            selectedCorpusId = domains.first?.id ?? manifests.first?.domain
        }
        if let id = selectedCorpusId {
            await bridge.setRagDomain(domain: id)
        }
        loading = false
    }

    // MARK: - Corpus list

    /// Every ingested domain, plus corpora declared by the ingest scripts that
    /// have not been ingested yet (they still select; their row reads
    /// "Not ingested").
    private var corpusEntries: [CorpusEntry] {
        var seen = Set<String>()
        var out: [CorpusEntry] = []
        for d in domains where seen.insert(d.id).inserted {
            out.append(CorpusEntry(id: d.id, domain: d))
        }
        for m in manifests where seen.insert(m.domain).inserted {
            out.append(CorpusEntry(id: m.domain, domain: nil))
        }
        return out
    }

    private var corpusList: some View {
        VStack(alignment: .leading, spacing: ControlMetrics.spacing) {
            VStack(alignment: .leading, spacing: 2) {
                SectionHeading("Corpora")
                Text("domains produced by the ingest scripts")
                    .font(.appMicro)
                    .foregroundStyle(theme.textTertiary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            // The rows' own inset — the list's 8 plus a row's 10 — so the heading sits over the row's
            // text rather than over the row's card edge.
            .padding(.horizontal, ControlMetrics.spacing + ControlMetrics.rowHorizontalPadding)

            if loading {
                ProgressView().controlSize(.small)
                    .frame(maxWidth: .infinity)
            } else if corpusEntries.isEmpty {
                ContentUnavailableView("No knowledge yet", systemImage: "books.vertical",
                    description: Text("Install or place an ingest script, then run Ingest to build the corpus."))
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: ControlMetrics.spacing) {
                        ForEach(corpusEntries) { entry in
                            corpusRow(entry)
                        }
                    }
                    .padding(ControlMetrics.spacing)
                }
            }
        }
        .padding(.top, ControlMetrics.cardPadding)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(theme.surface)
    }

    /// One corpus row: selection also pins the default `rag/search` domain.
    private func corpusRow(_ entry: CorpusEntry) -> some View {
        let domain = entry.domain
        let chunked = (domain?.chunkCount ?? 0) > 0
        let active = selectedCorpusId == entry.id
        return Button {
            selectedCorpusId = entry.id
            Task { await bridge.setRagDomain(domain: entry.id) }
        } label: {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 4) {
                    Image(systemName: chunked ? "checkmark.circle.fill" : "circle.dashed")
                        .font(.appSmall)
                        .foregroundStyle(chunked ? theme.accent : theme.textTertiary)
                    Text(domain?.name ?? entry.id)
                        .font(.appBody.weight(.medium))
                        .foregroundStyle(active ? theme.accent : theme.textPrimary)
                        .lineLimit(1)
                }
                Text(summaryLine(domain))
                    .font(.appMicro)
                    .foregroundStyle(theme.textSecondary)
                    .lineLimit(1)
            }
            .padding(.horizontal, ControlMetrics.rowHorizontalPadding)
            .padding(.vertical, ControlMetrics.rowVerticalPadding)
            .frame(maxWidth: .infinity, alignment: .leading)
            .rowStyle(selected: active, theme: theme)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    private func summaryLine(_ d: RagDomainInfo?) -> String {
        guard let d else { return "Not ingested — run its script" }
        if d.chunkCount == 0 { return "Not ingested" }
        return "\(d.chunkCount) chunks · \(d.sourceCount) sources · \(d.tokenCount) tokens"
    }

    // MARK: - Ingest manifests (the "scripts")

    private var manifestPane: some View {
        VStack(alignment: .leading, spacing: ControlMetrics.spacing) {
            VStack(alignment: .leading, spacing: 2) {
                SectionHeading("Ingest Scripts")
                Text("ingest.yaml scripts — each builds its named corpus")
                    .font(.appMicro)
                    .foregroundStyle(theme.textTertiary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            Button {
                Task { await installDocsManifests() }
            } label: {
                Group {
                    if installingDocs {
                        HStack(spacing: 6) {
                            ProgressView().controlSize(.small)
                            Text("Installing…")
                        }
                    } else {
                        Label("Install bundled Spire docs manifests", systemImage: "square.and.arrow.down")
                    }
                }
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(SecondaryButtonStyle(theme: theme))
            .disabled(installingDocs)
            Text("Install the spire-idf doc corpus (application wisdom), then press Ingest on it.")
                .font(.appMicro)
                .foregroundStyle(theme.textTertiary)
                .fixedSize(horizontal: false, vertical: true)

            if manifests.isEmpty {
                ContentUnavailableView("No manifests", systemImage: "doc.text.magnifyingglass",
                    description: Text("Place an ingest.yaml in the knowledge store's <corpus>/ folder, or install the bundled docs."))
                    .frame(maxHeight: .infinity)
            } else {
                ScrollView {
                    VStack(alignment: .leading, spacing: ControlMetrics.spacing) {
                        ForEach(manifests) { m in
                            manifestCard(m)
                        }
                    }
                }
            }

            if let msg = lastIngestMessage {
                Text(msg)
                    .font(.appMicro)
                    .foregroundStyle(theme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            Button {
                Task { await load() }
            } label: {
                Label("Refresh", systemImage: "arrow.clockwise")
                    .frame(maxWidth: .infinity)
            }
            .buttonStyle(SecondaryButtonStyle(theme: theme))
        }
        .padding(ControlMetrics.cardPadding)
        .background(theme.surface)
    }

    private func manifestCard(_ m: RagManifestInfo) -> some View {
        let isIngesting = ingestingPath == m.path
        let currentDomain = domains.first { $0.id == m.domain }
        let stale = currentDomain.map { !$0.corpusVersion.isEmpty && $0.corpusVersion != m.corpusVersion } ?? true
        let ingested = currentDomain.map { $0.corpusVersion == m.corpusVersion } ?? false

        return VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 4) {
                Image(systemName: "doc.badge.gearshape")
                    .foregroundStyle(theme.accent)
                Text(m.domain)
                    .font(.appBody.weight(.semibold))
                if let srcs = sourcesByDomain[m.domain], !srcs.isEmpty {
                    Pill("\(srcs.count) sources", tone: .accent)
                }
                Spacer(minLength: 0)
            }
            Text((m.path as NSString).lastPathComponent)
                .font(.appMicro)
                .foregroundStyle(theme.textTertiary)
                .lineLimit(1)
            if !m.description.isEmpty && m.description != m.domain {
                Text(m.description)
                    .font(.appSmall)
                    .foregroundStyle(theme.textSecondary)
                    .lineLimit(1)
            }
            Text("corpus \(m.corpusVersion.prefix(8))")
                .font(.appMicro)
                .foregroundStyle(theme.textTertiary)
                .monospaced()

            HStack(spacing: 8) {
                if isIngesting {
                    ProgressView().controlSize(.small)
                    Text("Ingesting…").font(.appSmall).foregroundStyle(theme.textSecondary)
                } else if ingested {
                    Label("Ingested", systemImage: "checkmark.circle.fill")
                        .font(.appSmall.weight(.medium))
                        .foregroundStyle(theme.accent)
                } else if stale {
                    Label("Stale", systemImage: "exclamationmark.triangle.fill")
                        .font(.appSmall.weight(.medium))
                        .foregroundStyle(.orange)
                }
                Spacer()
                Button {
                    Task { await ingest(m) }
                } label: {
                    Label("Ingest", systemImage: "play.fill")
                }
                .buttonStyle(PrimaryButtonStyle(theme: theme))
                .disabled(isIngesting)
                Button {
                    Task { await reingest(m) }
                } label: {
                    Label("Reingest", systemImage: "arrow.clockwise")
                }
                .buttonStyle(SecondaryButtonStyle(theme: theme))
                .disabled(isIngesting)
                .help("Clear the corpus, then re-ingest from scratch (replaces stale content)")
            }
            if let sources = sourcesByDomain[m.domain] {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(sources) { src in
                        HStack(spacing: 4) {
                            Image(systemName: src.status == "ok" ? "checkmark.circle" : "exclamationmark.triangle")
                                .font(.appMicro)
                                .foregroundStyle(src.status == "ok" ? theme.accent : .orange)
                            Text(src.id)
                                .font(.appMicro)
                                .foregroundStyle(theme.textSecondary)
                                .lineLimit(1)
                            Spacer()
                            Text(src.status == "ok" ? "\(src.chunks) chunks" : src.reason)
                                .font(.appMicro)
                                .foregroundStyle(theme.textTertiary)
                                .lineLimit(1)
                        }
                    }
                }
                .padding(.top, 4)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .cardStyle(theme: theme)
    }

    @MainActor
    private func installDocsManifests() async {
        installingDocs = true
        defer { installingDocs = false }
        if await bridge.installSpireDocsManifests() {
            lastIngestMessage = "Installed — press Ingest on each manifest to build the corpus."
        } else {
            lastIngestMessage = "Install failed — check \(SpireCorePaths.configDir)/logs/spire-scaffold.log."
        }
        await load()
    }

    private func ingest(_ m: RagManifestInfo) async {
        ingestingPath = m.path
        lastIngestMessage = nil
        let report = await bridge.ingestRagManifest(path: m.path)
        ingestingPath = nil
        if let report {
            let skipped = report.sources.filter { $0.status != "ok" }
            if skipped.isEmpty {
                lastIngestMessage = "Ingested \(report.chunks) chunks, \(report.entities) entities, \(report.relationships) relationships."
            } else {
                lastIngestMessage = "Ingested \(report.chunks) chunks; \(skipped.count) source(s) skipped."
            }
        } else {
            lastIngestMessage = "Ingest failed (see log)."
        }
        await load()
    }

    /// Clear-then-ingest: the backend wipes the manifest's domain corpus and
    /// re-ingests from scratch (stale content is replaced, not appended).
    private func reingest(_ m: RagManifestInfo) async {
        ingestingPath = m.path
        lastIngestMessage = nil
        let report = await bridge.reingestRagManifest(path: m.path)
        ingestingPath = nil
        if let report {
            let skipped = report.sources.filter { $0.status != "ok" }
            if skipped.isEmpty {
                lastIngestMessage = "Reingested \\(report.chunks) chunks, \\(report.entities) entities, \\(report.relationships) relationships (stale content cleared)."
            } else {
                lastIngestMessage = "Reingested \\(report.chunks) chunks; \\(skipped.count) source(s) skipped."
            }
        } else {
            lastIngestMessage = "Reingest failed (see log)."
        }
        await load()
    }

    // MARK: - State + search

    private var detailPane: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: ControlMetrics.cardSpacing) {
                SectionHeading("Corpus State")

                if let selected = selectedDomain {
                    domainDetail(selected)
                } else {
                    Text("Select a corpus")
                        .font(.appSmall)
                        .foregroundStyle(theme.textSecondary)
                }

                Divider().overlay(theme.divider)

                SectionHeading("Search")

                // Return asks the corpus. There is no button beside it: a search field is already a
                // control, and a second one only repeated it — the field's `onSubmit` is that button.
                SearchField("Query the corpus…", text: $searchQuery) {
                    Task { await runSearch() }
                }
                .help("Press Return to search the selected corpus.")

                if searching {
                    ProgressView().controlSize(.small)
                        .frame(maxWidth: .infinity)
                } else if selectedDomain != nil, searchResults.isEmpty, !searchQuery.isEmpty {
                    Text("No results")
                        .font(.appSmall)
                        .foregroundStyle(theme.textSecondary)
                } else {
                    resultsList
                }
            }
            .padding(ControlMetrics.cardPadding)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var selectedDomain: RagDomainInfo? {
        guard let id = selectedCorpusId else { return nil }
        return domains.first { $0.id == id }
    }

    private func domainDetail(_ d: RagDomainInfo) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                Image(systemName: d.chunkCount > 0 ? "checkmark.circle.fill" : "circle.dashed")
                    .foregroundStyle(d.chunkCount > 0 ? theme.accent : theme.textTertiary)
                Text(d.id).font(.appBody.weight(.semibold))
                Spacer(minLength: 0)
            }
            statsRow("Chunks", "\(d.chunkCount)")
            statsRow("Sources", "\(d.sourceCount)")
            statsRow("Tokens", "\(d.tokenCount)")
            statsRow("Corpus version", d.corpusVersion.isEmpty ? "—" : d.corpusVersion)
            if !d.description.isEmpty {
                Text(d.description)
                    .font(.appSmall)
                    .foregroundStyle(theme.textSecondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .cardStyle(theme: theme)
    }

    private func statsRow(_ key: String, _ value: String) -> some View {
        HStack {
            Text(key).font(.appSmall).foregroundStyle(theme.textSecondary)
            Spacer()
            Text(value).font(.appSmall.monospaced()).foregroundStyle(theme.textPrimary)
        }
    }

    @ViewBuilder
    private var resultsList: some View {
        if searchResults.isEmpty {
            Text("Results appear here.")
                .font(.appSmall)
                .foregroundStyle(theme.textTertiary)
                .frame(maxWidth: .infinity, alignment: .leading)
        } else {
            // No scroll of their own: the pane scrolls, so a second one would trap the results in a
            // box inside the box.
            ForEach(searchResults) { r in
                resultCard(r)
            }
        }
    }

    private func resultCard(_ r: RagChunkResult) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 4) {
                Text(r.sourcePath).font(.appSmall.weight(.medium))
                    .foregroundStyle(theme.accent)
                    .lineLimit(1)
                Spacer()
                Text(String(format: "%.2f", r.score))
                    .font(.appMicro.monospaced())
                    .foregroundStyle(theme.textTertiary)
            }
            Text(r.text)
                .font(.appSmall)
                .foregroundStyle(theme.textPrimary)
                .lineLimit(4)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .cardStyle(theme: theme)
    }

    private func runSearch() async {
        // Return is the search button now, so it carries the button's disabled state: a second
        // Return while the first answer is still on its way is ignored, not queued.
        guard !searching else { return }
        guard let domainId = selectedCorpusId, !domainId.isEmpty else { return }
        let q = searchQuery.trimmingCharacters(in: .whitespaces)
        guard !q.isEmpty else { return }
        searching = true
        searchResults = await bridge.ragSearch(domain: domainId, query: q)
        searching = false
    }
}

#Preview {
    RagView()
        .frame(width: 1020, height: 700)
}