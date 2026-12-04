import SwiftUI

/// Editable fields of a server bookmark, validated before saving.
struct ServerDraft: Equatable {
    private var original: ServerBookmark?
    var name = ""
    var host = ""
    var port = "64738"
    var username = ""
    var password = ""

    init() {}

    init(bookmark: ServerBookmark, password: String) {
        original = bookmark
        name = bookmark.name
        host = bookmark.host
        port = String(bookmark.port)
        username = bookmark.username
        self.password = password
    }

    var isNew: Bool { original == nil }

    private var trimmedHost: String { host.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var trimmedUsername: String { username.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var parsedPort: UInt16? {
        guard let value = UInt16(port.trimmingCharacters(in: .whitespacesAndNewlines)), value > 0 else { return nil }
        return value
    }

    var isValid: Bool { !trimmedHost.isEmpty && !trimmedUsername.isEmpty && parsedPort != nil }

    /// The bookmark to save, carrying the password for the store to put in the Keychain.
    func makeBookmark() -> ServerBookmark? {
        guard isValid, let port = parsedPort else { return nil }
        let trimmedName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        var bookmark = original ?? ServerBookmark(name: "", host: "", username: "")
        bookmark.name = trimmedName.isEmpty ? trimmedHost : trimmedName
        bookmark.host = trimmedHost
        bookmark.port = port
        bookmark.username = trimmedUsername
        bookmark.password = password.isEmpty ? nil : password
        return bookmark
    }
}

/// Add or edit a saved server. The password is stored in the Keychain by the store.
struct ServerEditView: View {
    @Environment(MumbleStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    @State private var draft: ServerDraft
    @FocusState private var focusedField: Field?

    private enum Field { case name, host, port, username, password }

    init(bookmark: ServerBookmark? = nil) {
        if let bookmark {
            let password = KeychainHelper.loadServerPassword(bookmarkId: bookmark.id) ?? ""
            _draft = State(initialValue: ServerDraft(bookmark: bookmark, password: password))
        } else {
            _draft = State(initialValue: ServerDraft())
        }
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    LabeledContent("Name") {
                        TextField("Name", text: $draft.name, prompt: Text("Optional"))
                            .multilineTextAlignment(.trailing)
                            .focused($focusedField, equals: .name)
                    }
                    LabeledContent("Address") {
                        TextField("Address", text: $draft.host, prompt: Text("mumble.example.com"))
                            .keyboardType(.URL)
                            .textContentType(.URL)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .multilineTextAlignment(.trailing)
                            .focused($focusedField, equals: .host)
                    }
                    LabeledContent("Port") {
                        TextField("Port", text: $draft.port, prompt: Text("64738"))
                            .keyboardType(.numberPad)
                            .multilineTextAlignment(.trailing)
                            .focused($focusedField, equals: .port)
                    }
                } header: {
                    Text("Server")
                }

                Section {
                    LabeledContent("Username") {
                        TextField("Username", text: $draft.username, prompt: Text("Required"))
                            .textContentType(.username)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .multilineTextAlignment(.trailing)
                            .focused($focusedField, equals: .username)
                    }
                    LabeledContent("Password") {
                        SecureField("Password", text: $draft.password, prompt: Text("Optional"))
                            .textContentType(.password)
                            .multilineTextAlignment(.trailing)
                            .focused($focusedField, equals: .password)
                    }
                } header: {
                    Text("Account")
                } footer: {
                    Text("The password is kept in the Keychain. Your certificate identifies you on servers that register users.")
                }
            }
            .navigationTitle(draft.isNew ? "Add Server" : "Edit Server")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel", role: .cancel) { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save", role: .confirm) { save() }
                        .disabled(!draft.isValid)
                }
            }
            .onAppear {
                if draft.isNew { focusedField = .host }
            }
        }
    }

    private func save() {
        guard let bookmark = draft.makeBookmark() else { return }
        if draft.isNew {
            store.addBookmark(bookmark)
        } else {
            store.saveBookmark(bookmark)
        }
        Task { await store.pingBookmark(bookmark) }
        dismiss()
    }
}
