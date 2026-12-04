import SwiftUI

/// Asks for the server or account password after the server turned it down.
struct PasswordPromptSheet: View {
    @Environment(ConnectFlow.self) private var flow
    let prompt: PasswordPrompt

    @State private var password = ""
    @State private var remember = true
    @FocusState private var fieldFocused: Bool

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    SecureField("Password", text: $password)
                        .textContentType(.password)
                        .focused($fieldFocused)
                        .submitLabel(.go)
                        .onSubmit(submit)
                    if prompt.canRemember {
                        Toggle("Save in Keychain", isOn: $remember)
                    }
                } header: {
                    Text(verbatim: prompt.bookmark.name)
                } footer: {
                    Text(prompt.reason)
                }
            }
            .navigationTitle("Password Required")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel", role: .cancel) { flow.cancelPasswordPrompt() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Connect", role: .confirm, action: submit)
                        .disabled(password.isEmpty)
                }
            }
            .onAppear { fieldFocused = true }
        }
        .presentationDetents([.medium])
    }

    private func submit() {
        guard !password.isEmpty else { return }
        flow.submitPassword(password, remember: remember)
    }
}
