import SwiftUI

/// **The dialog where model connections are defined**: create, edit, delete.
///
/// A profile is one model served by one endpoint with one key, plus the output budget
/// and sampling settings that belong to that model. The settings screen only ever
/// *points* roles at these, so this is the one place an endpoint or a key is typed and
/// the one place a profile is removed.
///
/// Master–detail because a profile is a list of them plus a form: the left column
/// answers "what do I have?", the right one "what is this one?", and a delete is a
/// decision taken while looking at the list it leaves behind. A profile a role points
/// at cannot be deleted — the core refuses it, and the button mirrors that, so the LLM
/// is never left without a configuration.
struct LLMProfileManagerView: View {
    @Environment(SpireBridge.self) private var bridge
    @Environment(AppTheme.self) private var theme
    @Environment(\.dismiss) private var dismiss

    /// The stored profile the form edits. `nil` means a new one that has not been saved
    /// yet: nothing is written until Save, so closing the dialog changes nothing.
    @State private var selection: String?
    @State private var name = ""
    @State private var apiUrl = LLMConfig().apiUrl
    @State private var apiKey = ""
    @State private var model = LLMConfig().model
    @State private var maxTokens = LLMConfig().maxTokens
    @State private var temperature = LLMConfig().temperature
    @State private var disableThinking = false
    @State private var disableRepetitionPenalties = false
    @State private var saving = false
    /// Set by Delete, which asks before removing a stored profile.
    @State private var confirmingDelete = false

    var body: some View {
        VStack(spacing: 0) {
            // Header
            HStack {
                Image(systemName: "square.stack.3d.up")
                Text("Model Profiles").font(.appTitle2.bold())
                Spacer()
            }
            .padding(20)

            Divider()

            HStack(spacing: 0) {
                profileList
                Divider()
                profileForm
            }

            Divider()

            // Buttons
            HStack {
                Button("New Profile") { startNewProfile() }
                    .disabled(saving)
                Button("Delete") { confirmingDelete = true }
                    .disabled(saving || !isDeletable)
                Spacer()
                Button("Close") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button(saving ? "Saving…" : "Save") { save() }
                    .buttonStyle(PrimaryButtonStyle(theme: theme))
                    .disabled(saving || trimmedName.isEmpty || apiKey.isEmpty)
                    .keyboardShortcut(.defaultAction)
            }
            .padding(20)
        }
        .frame(width: 780, height: 600)
        .alert("Delete \"\(trimmedName)\"?", isPresented: $confirmingDelete) {
            Button("Delete", role: .destructive) { deleteSelected() }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("The profile is removed from the store. A profile assigned to a role cannot "
                 + "be deleted — point that role at another one first, so the LLM is never left "
                 + "without a configuration.")
        }
        .onAppear {
            Task { await reload(selecting: bridge.llmAssignment.base) }
        }
        .onChange(of: selection) { _, selected in
            // Picking another profile is what puts it in the form; a name that is no
            // longer stored leaves the form alone, so a half-typed edit is not wiped.
            if let profile = bridge.llmProfiles.first(where: { $0.name == selected }) {
                load(profile)
            }
        }
    }

    // MARK: - List

    /// The profiles there are, each with the roles it serves.
    private var profileList: some View {
        List(selection: $selection) {
            ForEach(bridge.llmProfiles) { profile in
                VStack(alignment: .leading, spacing: 1) {
                    Text(profile.name).font(.appBody)
                    Text(listCaption(profile))
                        .font(.appSmall)
                        .foregroundStyle(theme.textSecondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
                .tag(profile.name)
            }
        }
        .listStyle(.sidebar)
        .frame(width: 250)
    }

    /// A row's second line: the model, and who uses it. "unused" is worth saying out
    /// loud — a profile nothing points at costs nothing but changes nothing either.
    private func listCaption(_ profile: LLMProfile) -> String {
        let model = profile.config.model.trimmingCharacters(in: .whitespacesAndNewlines)
        let shown = model.isEmpty ? "no model set" : model
        let roles = bridge.llmAssignment.roles(using: profile.name)
        guard !roles.isEmpty else { return "\(shown) · unused" }
        return "\(shown) · \(roles.map(\.rawValue).joined(separator: ", "))"
    }

    // MARK: - Form

    @ViewBuilder
    private var profileForm: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                // The name is the key the store is written under, and the thing roles
                // point at. It is fixed once saved: renaming is a new profile plus a
                // delete, which keeps a role from being left pointing at a name that
                // used to exist.
                labeled("Name") {
                    TextField("local-27b", text: $name)
                        .textFieldStyle(.roundedBorder)
                        .disabled(selection != nil)
                    Text(nameHint)
                        .font(.appSmall)
                        .foregroundStyle(theme.textSecondary)
                }

                // Endpoint — the core POSTs straight to this URL (it does not append a
                // path), so it must include the full `/v1/chat/completions` suffix.
                labeled("API Base URL") {
                    TextField(
                        "https://api.deepseek.com/v1/chat/completions",
                        text: $apiUrl
                    )
                    .textFieldStyle(.roundedBorder)
                    Text("Any OpenAI-compatible endpoint, e.g. http://10.0.10.131:8000/v1/chat/completions")
                        .font(.appSmall)
                        .foregroundStyle(theme.textSecondary)
                }

                // API key — DeepSeek's real key, or any non-empty placeholder for a
                // local server (the core rejects an empty key before it ever dials out).
                labeled("API Key") {
                    SecureField("sk-... (any non-empty value works for a local server)", text: $apiKey)
                        .textFieldStyle(.roundedBorder)
                }

                // The model is free text: any name the endpoint serves.
                modelField("Model", $model)

                // The output ceiling belongs to the profile: a planning entry needs far
                // more room than a chat turn, and a local server caps output near 10,000
                // tokens.
                HStack(alignment: .top, spacing: 16) {
                    labeled("Max Tokens") {
                        TextField("4096", text: $maxTokens)
                            .textFieldStyle(.roundedBorder)
                        Text("Output ceiling. 4096 for chat, 8192+ for plans and files.")
                            .font(.appSmall)
                            .foregroundStyle(theme.textSecondary)
                    }
                    labeled("Temperature") {
                        TextField("0.7", text: $temperature)
                            .textFieldStyle(.roundedBorder)
                        Text("0.7 for conversation, 0.2 for planning and code.")
                            .font(.appSmall)
                            .foregroundStyle(theme.textSecondary)
                    }
                }

                // Reasoning models (Qwen3 family, e.g. the local 27B) write their chain
                // of thought into `content`, so a JSON plan prompt spends the whole
                // budget thinking and returns no plan. Turn this on for such a model.
                Toggle("Disable model thinking (Qwen3 local models)", isOn: $disableThinking)
                    .toggleStyle(.switch)
                Text("Sends enable_thinking=false. Leave off for providers that do not support it (DeepSeek).")
                    .font(.appSmall)
                    .foregroundStyle(theme.textSecondary)

                // Planning requests carry frequency/presence penalties of 0.3 that were
                // added to stop DeepSeek looping. A local Qwen3 does the opposite with
                // them: it repeats one line into JSON that will not parse. Measured, so
                // it is a switch rather than a hardcoded choice.
                Toggle("Disable repetition penalties (Qwen3 local models)",
                       isOn: $disableRepetitionPenalties)
                    .toggleStyle(.switch)
                Text("Omits frequency_penalty/presence_penalty from this profile's requests. Leave off for DeepSeek.")
                    .font(.appSmall)
                    .foregroundStyle(theme.textSecondary)

                Text(saveHint)
                    .font(.appSmall)
                    .foregroundStyle(theme.textSecondary)
            }
            .padding(20)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    // MARK: - Derived state

    /// The name in the field, without the whitespace a paste may carry.
    private var trimmedName: String {
        name.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// Whether the selected profile is free to delete: it is stored, no role points at
    /// it, and it is not the last one — an empty store would leave every request
    /// without a configuration.
    private var isDeletable: Bool {
        guard let selection, bridge.llmProfiles.count > 1 else { return false }
        return bridge.llmAssignment.roles(using: selection).isEmpty
    }

    /// What the Name row says about the selection.
    private var nameHint: String {
        guard let selection else {
            return "A name to point roles at. Saving adds the profile."
        }
        let roles = bridge.llmAssignment.roles(using: selection)
        let used = roles.isEmpty
            ? "not used by any role"
            : "used by \(roles.map(\.rawValue).joined(separator: ", "))"
        return "Stored as \"\(selection)\" — \(used). The name is fixed once saved; "
            + "New Profile to add another."
    }

    /// What Save does to the running actor, which depends on who uses this profile.
    private var saveHint: String {
        guard let selection else { return "Saving adds this profile to the store." }
        if bridge.llmAssignment.roles(using: selection).isEmpty {
            return "No role uses this profile, so saving changes no request — point a role at it "
                + "in LLM Settings."
        }
        return "Saving hot-swaps the running model for the roles that use this profile — no restart."
    }

    // MARK: - Load and write

    /// Load a stored profile into the form.
    ///
    /// The store is the source: `llmProfiles` is what `config/listProfiles` answered,
    /// so a profile that was just saved reads back as saved.
    private func load(_ profile: LLMProfile) {
        name = profile.name
        apiUrl = profile.config.apiUrl
        apiKey = profile.config.apiKey
        model = profile.config.model
        maxTokens = profile.config.maxTokens
        temperature = profile.config.temperature
        disableThinking = profile.config.disableThinking == "true"
        disableRepetitionPenalties = profile.config.disableRepetitionPenalties == "true"
    }

    /// Clear the form for a profile that does not exist yet. Nothing is written until
    /// Save, so a closed dialog leaves the store untouched.
    private func startNewProfile() {
        let defaults = LLMConfig()
        selection = nil
        name = ""
        apiUrl = defaults.apiUrl
        apiKey = ""
        model = defaults.model
        maxTokens = defaults.maxTokens
        temperature = defaults.temperature
        disableThinking = false
        disableRepetitionPenalties = false
    }

    /// Re-read the store and put a profile in the form: the named one when it is still
    /// there, otherwise the base role's, otherwise the first, otherwise a blank new one.
    private func reload(selecting wanted: String?) async {
        await bridge.fetchLlmProfiles()
        let target = [wanted, bridge.llmAssignment.base]
            .compactMap { $0 }
            .first { candidate in bridge.llmProfiles.contains { $0.name == candidate } }
            ?? bridge.llmProfiles.first?.name
        guard let target,
              let profile = bridge.llmProfiles.first(where: { $0.name == target })
        else {
            startNewProfile()
            return
        }
        selection = target
        load(profile)
    }

    /// Save the form into the profile named in the field.
    ///
    /// The web-search key is global, so it is not part of a profile: it is carried
    /// through only because `LLMConfig` holds it, and `corePayload` drops it.
    private func save() {
        let target = trimmedName
        guard !target.isEmpty else { return }
        saving = true
        Task {
            let config = LLMConfig(
                apiUrl: apiUrl,
                apiKey: apiKey,
                model: model,
                maxTokens: maxTokens,
                temperature: temperature,
                disableThinking: disableThinking ? "true" : "false",
                disableRepetitionPenalties: disableRepetitionPenalties ? "true" : "false",
                tavilyApiKey: bridge.llmConfig.tavilyApiKey
            )
            let saved = await bridge.saveLlmProfile(name: target, config: config)
            // Re-read first, then select: selecting is what puts a profile back in the
            // form, so doing it after the fetch means the form shows what was stored
            // rather than the values from before the save.
            await bridge.fetchLlmProfiles()
            if saved {
                selection = target
            }
            saving = false
        }
    }

    /// Remove the selected profile. The core refuses one a role uses, so the button is
    /// already disabled in that case; re-reading afterwards covers a store that changed
    /// under us.
    private func deleteSelected() {
        guard let target = selection else { return }
        saving = true
        Task {
            _ = await bridge.deleteLlmProfile(name: target)
            selection = nil
            await reload(selecting: bridge.llmAssignment.base)
            saving = false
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

    /// Free-text model entry with a preset menu for the known DeepSeek names.
    private func modelField(_ title: String, _ binding: Binding<String>) -> some View {
        labeled(title) {
            HStack {
                TextField("model-name", text: binding)
                    .textFieldStyle(.roundedBorder)
                Menu("Presets") {
                    ForEach(LLMConfig.modelChoices, id: \.self) { choice in
                        Button(choice) { binding.wrappedValue = choice }
                    }
                }
                .fixedSize()
            }
        }
    }
}

