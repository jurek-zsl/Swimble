import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// Settings → Certificate: shows the client identity's fingerprint and lets the user
/// export it (to move it to another device), import a `.p12` (e.g. from the Mac app),
/// or generate a new one. Replacing the identity always asks first.
struct CertificateView: View {
    @Environment(MumbleStore.self) private var store
    @State private var flow: CertificateFlow?

    var body: some View {
        Group {
            if let flow {
                CertificateForm(flow: flow)
            } else {
                ProgressView()
            }
        }
        .navigationTitle("Certificate")
        .navigationBarTitleDisplayMode(.inline)
        .onAppear {
            if flow == nil { flow = CertificateFlow(store: store) }
            flow?.removeStaleExports()
        }
    }
}

private struct CertificateForm: View {
    @Environment(MumbleStore.self) private var store
    @Bindable var flow: CertificateFlow

    @State private var showingImporter = false
    @State private var showingGenerateConfirm = false
    @State private var showingExport = false

    private static let pkcs12Types: [UTType] = [.pkcs12]

    var body: some View {
        Form {
            currentSection
            if let status = flow.status { statusSection(status) }
            actionsSection
        }
        .disabled(flow.isWorking)
        .fileImporter(isPresented: $showingImporter, allowedContentTypes: Self.pkcs12Types) { result in
            switch result {
            case .success(let url):
                Task { await flow.importFile(at: url) }
            case .failure:
                break // Cancelled, or the picker could not open the file; nothing changed.
            }
        }
        .sheet(isPresented: Binding(
            get: { flow.passwordRequest != nil || flow.pendingReplacement != nil },
            set: { if !$0 { flow.cancelImport(); flow.cancelReplacement() } }
        )) {
            ImportSheet(flow: flow)
        }
        .sheet(isPresented: $showingExport, onDismiss: { flow.finishExport() }) {
            ExportSheet(flow: flow) { showingExport = false }
        }
        .confirmationDialog("Generate a New Certificate?", isPresented: $showingGenerateConfirm,
                            titleVisibility: .visible) {
            Button("Generate New Certificate", role: .destructive) {
                Task { await flow.generateNew() }
            }
            if flow.canExport {
                Button("Export Current Certificate First") { showingExport = true }
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("This replaces your identity. Servers where you registered will no longer recognize you. Export your current certificate first if you might need it again.")
        }
    }

    // MARK: Sections

    private var currentSection: some View {
        Section {
            if let error = store.identityError, !store.isIdentityReady {
                Label {
                    Text(error)
                } icon: {
                    Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
                }
                .font(.callout)
            } else {
                VStack(alignment: .leading, spacing: 6) {
                    Text("SHA-1 Fingerprint")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    Text(verbatim: store.certFingerprint)
                        .font(.system(.footnote, design: .monospaced))
                        .textSelection(.enabled)
                }
                .padding(.vertical, 2)
                .accessibilityElement(children: .combine)
                if store.isIdentityReady {
                    Button {
                        UIPasteboard.general.string = store.certFingerprint
                    } label: {
                        Label("Copy Fingerprint", systemImage: "doc.on.doc")
                    }
                }
            }
        } header: {
            Text("Current Identity")
        } footer: {
            Text("Servers recognize your registered account by this certificate. Use the same certificate on every device.")
        }
    }

    private func statusSection(_ status: CertificateStatus) -> some View {
        Section {
            switch status {
            case .success(let message):
                Label {
                    Text(message)
                } icon: {
                    Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
                }
            case .failure(let message):
                Label {
                    Text(message)
                } icon: {
                    Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.red)
                }
            }
        }
        .font(.callout)
    }

    private var actionsSection: some View {
        Section {
            Button {
                flow.clearStatus()
                showingExport = true
            } label: {
                Label("Export…", systemImage: "square.and.arrow.up")
            }
            .disabled(!flow.canExport)
            Button {
                flow.clearStatus()
                showingImporter = true
            } label: {
                Label("Import .p12…", systemImage: "square.and.arrow.down")
            }
            .disabled(!flow.canReplace)
            Button(role: .destructive) {
                flow.clearStatus()
                showingGenerateConfirm = true
            } label: {
                Label("Generate New…", systemImage: "arrow.clockwise")
            }
            .disabled(!flow.canReplace)
        } footer: {
            Text("Export saves a password-protected .p12 file you can import in Swimble or Mumble on another device. Import one from your Mac to keep your registered account.")
        }
    }
}

/// One sheet for the whole import: the password step (if the file has one), then the
/// confirmation that the decoded certificate replaces the current identity.
private struct ImportSheet: View {
    let flow: CertificateFlow

    var body: some View {
        NavigationStack {
            Group {
                if let pending = flow.pendingReplacement {
                    ReplaceConfirmation(flow: flow, pending: pending)
                } else if let request = flow.passwordRequest {
                    ImportPasswordForm(flow: flow, request: request)
                }
            }
            .navigationBarTitleDisplayMode(.inline)
        }
        .presentationDetents([.medium, .large])
        .interactiveDismissDisabled(flow.isWorking)
    }
}

/// Asks for the password of a picked `.p12`. The password lives only in this view's state.
private struct ImportPasswordForm: View {
    let flow: CertificateFlow
    let request: ImportPasswordRequest

    @State private var password = ""
    @FocusState private var focused: Bool

    var body: some View {
        Form {
            Section {
                SecureField("Password", text: $password)
                    .textContentType(.password)
                    .focused($focused)
                    .submitLabel(.go)
                    .onSubmit(submit)
            } header: {
                Text(verbatim: request.fileName)
            } footer: {
                if let error = request.error {
                    Text(error).foregroundStyle(.red)
                } else {
                    Text("Enter the password that was chosen when this certificate was exported.")
                }
            }
        }
        .navigationTitle("Certificate Password")
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel", role: .cancel) { flow.cancelImport() }
            }
            ToolbarItem(placement: .confirmationAction) {
                Button("Open", action: submit)
                    .disabled(flow.isWorking)
            }
        }
        .onAppear { focused = true }
        .onChange(of: request.error) { _, _ in password = "" }
    }

    private func submit() {
        let attempt = password
        password = ""
        Task { await flow.submitImportPassword(attempt) }
    }
}

private struct ReplaceConfirmation: View {
    let flow: CertificateFlow
    let pending: PendingReplacement

    var body: some View {
        Form {
            Section {
                VStack(alignment: .leading, spacing: 6) {
                    Text("SHA-1 Fingerprint")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    Text(verbatim: pending.fingerprint)
                        .font(.system(.footnote, design: .monospaced))
                        .textSelection(.enabled)
                }
                .padding(.vertical, 2)
            } header: {
                Text(verbatim: pending.fileName)
            } footer: {
                Text("This certificate replaces your current identity. Servers that know your current certificate will no longer recognize you. Export it first if you might need it again.")
            }
            Section {
                Button("Use This Certificate", role: .destructive) {
                    Task { await flow.confirmReplacement() }
                }
                .disabled(flow.isWorking)
            }
        }
        .navigationTitle("Replace Certificate?")
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel", role: .cancel) { flow.cancelReplacement() }
            }
        }
    }
}

/// Export in one sheet: choose a password, then share the file. Closing the sheet
/// deletes the temporary file.
private struct ExportSheet: View {
    let flow: CertificateFlow
    let dismiss: () -> Void

    var body: some View {
        NavigationStack {
            Group {
                if let file = flow.exportedFile {
                    ExportReadyView(file: file)
                } else {
                    ExportPasswordForm(flow: flow)
                }
            }
            .navigationTitle("Export Certificate")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    if flow.exportedFile == nil {
                        Button("Cancel", role: .cancel, action: dismiss)
                    }
                }
                ToolbarItem(placement: .confirmationAction) {
                    if flow.exportedFile != nil {
                        Button("Done", action: dismiss)
                    }
                }
            }
        }
        .presentationDetents([.medium, .large])
        .interactiveDismissDisabled(flow.isWorking)
    }
}

/// Asks for the export password twice, so a typo can't make the backup unusable.
/// The password lives only in this view's state and is cleared once used.
private struct ExportPasswordForm: View {
    let flow: CertificateFlow

    @State private var password = ""
    @State private var confirmation = ""
    @State private var problem: String?

    var body: some View {
        Form {
            Section {
                SecureField("Password", text: $password)
                    .textContentType(.newPassword)
                SecureField("Confirm Password", text: $confirmation)
                    .textContentType(.newPassword)
                    .submitLabel(.go)
                    .onSubmit(export)
            } footer: {
                VStack(alignment: .leading, spacing: 6) {
                    if let problem {
                        Text(problem).foregroundStyle(.red)
                    }
                    if case .failure(let message) = flow.status {
                        Text(message).foregroundStyle(.red)
                    }
                    Text("You'll need this password to import the certificate. If you leave it blank, anyone who gets the file can use your identity.")
                }
            }
            Section {
                Button("Export", action: export)
                    .disabled(flow.isWorking)
            }
        }
    }

    private func export() {
        if let problem = CertificateFlow.exportPasswordProblem(password: password, confirmation: confirmation) {
            self.problem = problem
            return
        }
        problem = nil
        let chosen = password
        password = ""; confirmation = ""
        Task { await flow.export(password: chosen) }
    }
}

private struct ExportReadyView: View {
    let file: ExportedCertificate

    var body: some View {
        VStack(spacing: 16) {
            Image(systemName: "checkmark.seal.fill")
                .font(.system(size: 44))
                .foregroundStyle(.tint)
            Text("Certificate Ready")
                .font(.title3.bold())
            Text("Save it to Files or send it to your other device. Keep it private: it is your identity on Mumble servers. The copy here is deleted when you tap Done.")
                .font(.callout)
                .multilineTextAlignment(.center)
                .foregroundStyle(.secondary)
            ShareLink(item: file.url) {
                Label("Share \(file.url.lastPathComponent)", systemImage: "square.and.arrow.up")
                    .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.large)
        }
        .padding()
        .frame(maxHeight: .infinity)
    }
}
