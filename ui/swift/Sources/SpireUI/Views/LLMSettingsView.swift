import SwiftUI

/// **The app's LLM configuration: the model each role uses, and the web-search key.**
///
/// Three rows and a key, because those are the four decisions that change what the app
/// actually does. Every request the core makes belongs to a role — the agent loop,
/// planning, or source generation — and a role is a *pointer at a named profile*: one
/// model, one endpoint, one key, its own output budget and sampling settings. Choosing
/// a model here re-points the role; everything else travels with the profile, so there
/// is nothing to retype and nothing to Save either. The core re-resolves all three
/// pointers and pushes them into the running actor, which means the next request
/// already uses the new model.
///
/// Defining those profiles is a different job, with its own dialog
/// (`LLMProfileManagerView`), reached from *Manage Profiles…*. Keeping the two apart is
/// the point: this screen is the everyday choice — "which model plans?" — not a form
/// with twelve fields.
struct LLMSettingsView: View {
    @Environment(SpireBridge.self) private var bridge
    @Environment(AppTheme.self) private var theme
    @Environment(\.dismiss) private var dismiss

    /// The web-search key as typed here. Global rather than a property of a profile:
    /// which model answers is not what decides whether search works.
    @State private var tavilyApiKey = ""
    @State private var savingTavily = false
    /// Set for a moment after a successful write, so the button can say so instead of
    /// leaving the user unsure whether the key landed.
    @State private var tavilySaved = false
    /// True while an assignment is in flight: a second change before the first answers
    /// would race for the same pointer.
    @State private var assigning = false
    /// Whether the profile dialog is up. Its contents are the profiles themselves, so
    /// closing it is the moment to re-read them.
    @State private var showProfiles = false

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            // Header
            HStack {
                Image(systemName: "key.horizontal")
                Text("LLM Settings").font(.appTitle2.bold())
            }

            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    // The three roles, each shown by the model it reaches: the model is
                    // what the choice is about, and the profile's name and endpoint
                    // underneath keep a local server and a cloud model apart even when
                    // they serve the same weights.
                    VStack(alignment: .leading, spacing: 14) {
                        ForEach(LLMRole.allCases) { role in
                            roleRow(role)
                        }
                    }

                    if bridge.llmProfiles.isEmpty {
                        Text("No model connections yet. Add one in Manage Profiles…")
                            .font(.appSmall)
                            .foregroundStyle(theme.textSecondary)
                    }

                    Divider()

                    // Tavily web-search API key (for the search/web tools). Global: it
                    // is not a property of a chosen model.
                    labeled("Tavily API Key (web search)") {
                        HStack {
                            SecureField("tvly-...", text: $tavilyApiKey)
                                .textFieldStyle(.roundedBorder)
                            Button(tavilyButtonTitle) { saveTavilyKey() }
                                .fixedSize()
                                .disabled(
                                    savingTavily
                                        || tavilyApiKey == bridge.llmConfig.tavilyApiKey)
                        }
                        Text("Shared by every role — a web-search key is not tied to a model.")
                            .font(.appSmall)
                            .foregroundStyle(theme.textSecondary)
                    }
                }
            }

            Divider()

            // Buttons. Only the web-search key is written from this screen, and it has
            // its own Save, so the sheet's way out is just Done.
            HStack {
                Button("Manage Profiles…") { showProfiles = true }
                Spacer()
                Button("Done") { dismiss() }
                    .buttonStyle(PrimaryButtonStyle(theme: theme))
                    .keyboardShortcut(.defaultAction)
            }
        }
        .padding(24)
        .frame(width: 640, height: 620)
        .sheet(isPresented: $showProfiles) {
            LLMProfileManagerView()
                .environment(bridge)
                .environment(theme)
        }
        .onAppear {
            Task {
                await bridge.fetchLlmProfiles()
                await bridge.fetchLlmConfig()
                tavilyApiKey = bridge.llmConfig.tavilyApiKey
            }
        }
        .onChange(of: showProfiles) { _, showing in
            // The dialog can add a profile, re-model one, or point roles around, so the
            // rows are re-read when it closes rather than assumed current.
            guard !showing else { return }
            Task { await bridge.fetchLlmProfiles() }
        }
    }

    // MARK: - Rows

    /// One role: the model it reaches, and the profile that provides it.
    ///
    /// The picker writes straight through to the store — an assignment is a pointer,
    /// not a setting, so it needs no Save and is undone by picking another profile.
    @ViewBuilder
    private func roleRow(_ role: LLMRole) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack {
                Text(role.modelTitle)
                    .font(.appBody)
                    .fixedSize()
                Spacer(minLength: 12)
                Picker("", selection: roleBinding(role)) {
                    Text("Not assigned").tag("")
                    ForEach(bridge.llmProfiles) { profile in
                        Text(modelLabel(for: profile)).tag(profile.name)
                    }
                }
                .labelsHidden()
                .pickerStyle(.menu)
                // Long model names (and the profile name appended when a model is
                // served twice) truncate rather than push the row out of the sheet.
                .frame(maxWidth: 380, alignment: .trailing)
                .disabled(assigning || bridge.llmProfiles.isEmpty)
            }
            Text(roleCaption(role))
                .font(.appSmall)
                .foregroundStyle(theme.textSecondary)
        }
    }

    /// What the row says under the picker: the profile, and the endpoint its requests
    /// will POST to — the two facts that tell apart two profiles serving one model.
    /// With nothing assigned, the role's own description stands in.
    private func roleCaption(_ role: LLMRole) -> String {
        guard let profile = bridge.profile(for: role) else { return role.detail }
        if trimmed(bridge.model(for: role)).isEmpty {
            return "\(profile.name) has no model set — fix it in Manage Profiles…"
        }
        return "\(profile.name) · \(profile.config.apiUrl)"
    }

    /// A profile as the pickers show it: its model, because that is the choice being
    /// made. The name is appended only when another profile serves the same model —
    /// otherwise three entries for one model would be indistinguishable.
    private func modelLabel(for profile: LLMProfile) -> String {
        let model = trimmed(profile.config.model)
        let shown = model.isEmpty ? profile.name : model
        let shared = bridge.llmProfiles.filter { trimmed($0.config.model) == model }.count > 1
        guard shared, shown != profile.name else { return shown }
        return "\(shown) · \(profile.name)"
    }

    private func trimmed(_ value: String) -> String {
        value.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    // MARK: - Assignment

    /// The picker's selection for a role, assigning on change.
    ///
    /// "Not assigned" is a placeholder rather than a state the core can hold — the
    /// core always resolves all three roles — so choosing it writes nothing.
    private func roleBinding(_ role: LLMRole) -> Binding<String> {
        Binding(
            get: { bridge.llmAssignment.name(for: role) },
            set: { name in
                guard !name.isEmpty, name != bridge.llmAssignment.name(for: role) else {
                    return
                }
                assigning = true
                Task {
                    _ = await bridge.setLlmAssignment(role: role, name: name)
                    await bridge.fetchLlmProfiles()
                    assigning = false
                }
            }
        )
    }

    // MARK: - Web-search key

    private var tavilyButtonTitle: String {
        if savingTavily { return "Saving…" }
        if tavilySaved { return "Saved" }
        return "Save"
    }

    /// Write the web-search key through `config/set` — the store's one global key — and
    /// re-read the cache the field opens on, so reopening the sheet shows the key that
    /// was actually stored.
    private func saveTavilyKey() {
        savingTavily = true
        tavilySaved = false
        Task {
            let saved = await bridge.saveLlmConfigKey("tavily.api_key", tavilyApiKey)
            if saved {
                await bridge.fetchLlmConfig()
                tavilySaved = true
                // Confirmation is a moment, not a state: the button goes back to
                // "Save" so a second edit is not mistaken for a no-op.
                try? await Task.sleep(for: .seconds(2))
                tavilySaved = false
            }
            savingTavily = false
        }
    }

    // MARK: - Layout helpers

    /// A titled field group, optionally followed by caption text.
    @ViewBuilder
    private func labeled<Content: View>(
        _ title: String,
        @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title).font(.appHeading)
            content()
        }
    }
}

