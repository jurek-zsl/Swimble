import SwiftUI
import UniformTypeIdentifiers

/// One certificate's names, validity and fingerprints.
struct CertificateDetailsView: View {
    let certificate: CertificateInfo

    private func date(_ seconds: Int64?) -> String? {
        seconds.map { Date(timeIntervalSince1970: Double($0)).formatted(date: .long, time: .shortened) }
    }
    private var validityProblem: String? {
        let now = Int64(Date.now.timeIntervalSince1970)
        if let end = certificate.notAfter, end < now { return String(localized: "This certificate has expired.") }
        if let start = certificate.notBefore, start > now { return String(localized: "This certificate isn't valid yet.") }
        return nil
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            FactRow("Name", certificate.subjectCommonName ?? certificate.subject)
            FactRow("Issued by", certificate.isSelfIssued ? String(localized: "Itself (self-signed)") : certificate.issuerCommonName ?? certificate.issuer)
            if !certificate.emails.isEmpty { FactRow("Email", certificate.emails.joined(separator: ", ")) }
            if !certificate.dnsNames.isEmpty { FactRow("Server names", certificate.dnsNames.joined(separator: ", ")) }
            FactRow("Valid from", date(certificate.notBefore))
            FactRow("Valid until", date(certificate.notAfter))
            if let validityProblem { ProblemLabel(validityProblem) }
            fingerprint("SHA-256", certificate.sha256)
            fingerprint("SHA-1", certificate.sha1)
        }
    }

    private func fingerprint(_ name: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(verbatim: name).foregroundStyle(.secondary)
            Text(verbatim: value).font(.callout.monospaced()).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// A certificate and, folded away, the ones that vouch for it.
struct CertificateChainView: View {
    let certificates: [CertificateInfo]

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let first = certificates.first { CertificateDetailsView(certificate: first) }
            ForEach(certificates.dropFirst(), id: \.sha256) { issuer in
                DisclosureGroup("Issuer: \(issuer.subjectCommonName ?? issuer.subject)") { CertificateDetailsView(certificate: issuer).padding(.top, 4) }
            }
        }
    }
}

/// Our own certificate: details, backup, import and replacing it. Used by the
/// settings and by the certificate dialog.
struct ClientCertificateView: View {
    let store: MumbleStore
    @State private var flow: CertificateFlow
    @State private var isAskingExport = false
    @State private var isAskingGenerate = false

    init(store: MumbleStore) {
        self.store = store
        _flow = State(initialValue: CertificateFlow(store: store))
    }

    private var identity: IdentityStore { .shared }

    var body: some View {
        @Bindable var flow = flow
        VStack(alignment: .leading, spacing: 16) {
            switch identity.state {
            case .loading:
                HStack { ProgressView().controlSize(.small); Text("Loading your certificate…") }
            case .failed(let message):
                ProblemLabel(message)
                Text("Nothing was replaced. Unlock the Keychain and try again, or import a backup.").foregroundStyle(.secondary)
                Button("Try Again") { Task { await identity.load() } }
            case .ready:
                GroupBox("Your Certificate") { CertificateChainView(certificates: identity.certificates).padding(4) }
                if store.usesReplacedCertificate {
                    ProblemLabel(String(localized: "The current connection still uses your previous certificate. Reconnect to use this one."))
                }
                if identity.isBackedUp {
                    Label("Backed up", systemImage: "checkmark.circle.fill").foregroundStyle(.green)
                } else {
                    ProblemLabel(String(localized: "Not backed up. If this Mac is lost, servers where you registered won't recognize you any more."))
                }
            }
            switch flow.status {
            case .success(let text): Label { Text(verbatim: text) } icon: { Image(systemName: "checkmark.circle.fill").foregroundStyle(.green) }
            case .failure(let text): ProblemLabel(text)
            case nil: EmptyView()
            }
            HStack {
                Button("Back Up…") { isAskingExport = true }.disabled(!flow.canExport)
                Button("Import…", action: chooseFile).disabled(!flow.canReplace)
                Spacer()
                if flow.isWorking { ProgressView().controlSize(.small) }
                Button("Create New…", role: .destructive) { isAskingGenerate = true }.disabled(!flow.canReplace)
            }
        }
        .confirmationDialog("Replace your certificate with a new one?", isPresented: $isAskingGenerate) {
            Button("Create New Certificate", role: .destructive) { Task { await flow.generateNew() } }
        } message: {
            Text("Servers where you registered won't recognize you any more. Back up the current certificate first if you may need it again.")
        }
        .confirmationDialog("Use the imported certificate?", isPresented: Binding(get: { flow.pendingReplacement != nil }, set: { if !$0 { flow.cancelReplacement() } }),
                            presenting: flow.pendingReplacement) { _ in
            Button("Use This Certificate", role: .destructive) { Task { await flow.confirmReplacement() } }
        } message: { pending in
            Text("\(pending.fileName) replaces your current certificate.\nSHA-1: \(pending.fingerprint)")
        }
        .sheet(item: $flow.passwordRequest) { ImportPasswordSheet(flow: flow, request: $0) }
        .sheet(isPresented: $isAskingExport) { ExportPasswordSheet(flow: flow) }
    }

    private func chooseFile() {
        flow.clearStatus()
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.pkcs12]
        panel.allowsMultipleSelection = false
        panel.canChooseDirectories = false
        guard panel.runModal() == .OK, let url = panel.url else { return }
        Task { await flow.importFile(at: url) }
    }
}

private struct ImportPasswordSheet: View {
    let flow: CertificateFlow
    let request: ImportPasswordRequest
    @State private var password = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Password for \(request.fileName)").font(.headline)
            Text("Enter the password that was chosen when this certificate was exported.").foregroundStyle(.secondary)
            SecureField("Password", text: $password).onSubmit(submit)
            // The request is a copy; the flow's own one has the latest error.
            if let error = flow.passwordRequest?.error { ProblemLabel(error) }
            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { flow.cancelImport() }.keyboardShortcut(.cancelAction)
                Button("Open", action: submit).keyboardShortcut(.defaultAction).disabled(flow.isWorking)
            }
        }
        .padding(20)
        .frame(width: 400)
    }

    private func submit() {
        let attempt = password
        password = ""
        Task { await flow.submitImportPassword(attempt) }
    }
}

private struct ExportPasswordSheet: View {
    let flow: CertificateFlow
    @Environment(\.dismiss) private var dismiss
    @State private var password = ""
    @State private var confirmation = ""

    private var problem: String? {
        confirmation.isEmpty && !password.isEmpty ? nil : CertificateFlow.exportPasswordProblem(password: password, confirmation: confirmation)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Back Up Your Certificate").font(.headline)
            Text("The file contains your private key. Without a password, anyone who gets it can use your identity.").foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            SecureField("Password", text: $password)
            SecureField("Repeat the password", text: $confirmation)
            if let problem { ProblemLabel(problem) }
            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Save…", action: save).keyboardShortcut(.defaultAction).disabled(password != confirmation)
            }
        }
        .padding(20)
        .frame(width: 400)
    }

    private func save() {
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.pkcs12]
        panel.nameFieldStringValue = CertificateFlow.exportFileName
        guard panel.runModal() == .OK, let url = panel.url else { return }
        let chosen = password
        dismiss()
        Task { await flow.export(password: chosen, to: url) }
    }
}
