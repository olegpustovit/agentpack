import AppKit
import OSLog
import ServiceManagement
import WebKit
#if SPARKLE_UPDATES
import Sparkle
#endif

@main
@MainActor
final class AgentpackApp: NSObject, NSApplicationDelegate, NSMenuItemValidation, WKNavigationDelegate, WKUIDelegate, WKDownloadDelegate {
    private let service = SMAppService.agent(plistName: "space.microapps.agentpack.desktop.gateway.plist")
    private let logger = Logger(subsystem: "space.microapps.agentpack", category: "desktop")
    private let releaseVersion = Bundle.main.object(forInfoDictionaryKey: "AgentpackReleaseVersion") as? String
    private let registeredVersionKey = "GatewayLoginServiceReleaseVersion"
    private let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1200, height: 800),
                                  styleMask: [.titled, .closable, .miniaturizable, .resizable],
                                  backing: .buffered, defer: false)
    private let status = NSView()
    private let message = NSTextField(wrappingLabelWithString: "Connecting to the gateway…")
    private let button = NSButton()
    private var operation: Task<Void, Never>?
    private var gateway: GatewayOrigin?
    private var waitingForApproval = false
#if SPARKLE_UPDATES
    private lazy var updaterController: SPUStandardUpdaterController? = {
        guard let feed = Bundle.main.object(forInfoDictionaryKey: "SUFeedURL") as? String, !feed.isEmpty,
              let key = Bundle.main.object(forInfoDictionaryKey: "SUPublicEDKey") as? String, !key.isEmpty else { return nil }
        return SPUStandardUpdaterController(startingUpdater: true, updaterDelegate: nil, userDriverDelegate: nil)
    }()
#endif
    private lazy var webView: WKWebView = {
        let configuration = WKWebViewConfiguration()
        configuration.preferences.javaScriptCanOpenWindowsAutomatically = false
        let view = WKWebView(frame: .zero, configuration: configuration)
        view.navigationDelegate = self
        view.uiDelegate = self
        return view
    }()

    static func main() {
        let application = NSApplication.shared
        let delegate = AgentpackApp()
        application.delegate = delegate
        application.setActivationPolicy(.regular)
        withExtendedLifetime(delegate) { application.run() }
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        installMenus()
        window.title = "Agentpack"
        window.minSize = NSSize(width: 440, height: 320)
        window.isReleasedWhenClosed = false
        window.center()
        window.setFrameAutosaveName("Agentpack")

        message.alignment = .center
        button.bezelStyle = .rounded
        let stack = NSStackView(views: [message, button])
        stack.orientation = .vertical
        stack.alignment = .centerX
        stack.spacing = 12
        stack.translatesAutoresizingMaskIntoConstraints = false
        status.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.centerXAnchor.constraint(equalTo: status.centerXAnchor),
            stack.centerYAnchor.constraint(equalTo: status.centerYAnchor),
            message.widthAnchor.constraint(lessThanOrEqualToConstant: 360),
            stack.leadingAnchor.constraint(greaterThanOrEqualTo: status.leadingAnchor, constant: 24),
            stack.trailingAnchor.constraint(lessThanOrEqualTo: status.trailingAnchor, constant: -24),
        ])
        reconnect()
        window.makeKeyAndOrderFront(nil)
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows: Bool) -> Bool {
        window.makeKeyAndOrderFront(nil)
        return false
    }

    func applicationDidBecomeActive(_ notification: Notification) {
        if waitingForApproval { reconnect() }
    }

    private func installMenus() {
        let main = NSMenu()
        let app = NSMenu()
        app.addItem(withTitle: "About Agentpack", action: #selector(NSApplication.orderFrontStandardAboutPanel(_:)), keyEquivalent: "")
        app.addItem(.separator())
        let updates = app.addItem(withTitle: "Download Updates…", action: #selector(downloadUpdates), keyEquivalent: "")
        updates.target = self
#if SPARKLE_UPDATES
        if let updaterController {
            updates.title = "Check for Updates…"
            updates.action = #selector(SPUStandardUpdaterController.checkForUpdates(_:))
            updates.target = updaterController
        }
#endif
        app.addItem(.separator())
        app.addItem(withTitle: "Quit Agentpack", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")

        let gateway = NSMenu(title: "Gateway")
        gateway.addItem(withTitle: "Reconnect", action: #selector(reconnect), keyEquivalent: "r").target = self
        gateway.addItem(withTitle: "Open Login Items Settings…", action: #selector(openLoginItems), keyEquivalent: "").target = self
        gateway.addItem(withTitle: "Remove Gateway Login Service…", action: #selector(removeService), keyEquivalent: "").target = self
        gateway.addItem(.separator())
        gateway.addItem(withTitle: "Close Window", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")

        let edit = NSMenu(title: "Edit")
        for (title, action, key) in [("Undo", "undo:", "z"), ("Redo", "redo:", "Z"),
                                     ("Cut", "cut:", "x"), ("Copy", "copy:", "c"),
                                     ("Paste", "paste:", "v"), ("Select All", "selectAll:", "a")] {
            edit.addItem(withTitle: title, action: NSSelectorFromString(action), keyEquivalent: key)
        }
        for menu in [app, edit, gateway] {
            let item = NSMenuItem()
            item.submenu = menu
            main.addItem(item)
        }
        NSApp.mainMenu = main
    }

    func validateMenuItem(_ item: NSMenuItem) -> Bool {
        if item.action == #selector(removeService) {
            return operation == nil && (service.status == .enabled || service.status == .requiresApproval)
        }
        return item.action != #selector(reconnect) || operation == nil
    }

    @objc private func downloadUpdates() {
        NSWorkspace.shared.open(URL(string: "https://github.com/olegpustovit/agentpack/releases")!)
    }

    @objc private func openLoginItems() {
        SMAppService.openSystemSettingsLoginItems()
    }

    @objc private func reconnect() { connect(start: false) }
    @objc private func startService() { connect(start: true) }

    @objc private func removeService() {
        let alert = NSAlert()
        alert.messageText = "Remove Gateway Login Service?"
        alert.informativeText = "The desktop gateway will stop and will no longer start when you log in. You can start it again from Agentpack."
        alert.addButton(withTitle: "Remove Service")
        alert.addButton(withTitle: "Cancel")
        if !window.isVisible { window.makeKeyAndOrderFront(nil) }
        alert.beginSheetModal(for: window) { response in
            guard response == .alertFirstButtonReturn, self.operation == nil else { return }
            self.waitingForApproval = false
            self.showStatus("Removing the gateway login service…")
            self.operation = Task {
                defer { self.operation = nil }
                do {
                    try await self.service.unregister()
                    UserDefaults.standard.removeObject(forKey: self.registeredVersionKey)
                    self.showStatus("The gateway login service was removed.", "Start Gateway", #selector(self.startService))
                } catch {
                    self.serviceError("Could not remove the gateway login service.", error)
                }
            }
        }
    }

    private func connect(start: Bool) {
        guard operation == nil else { return }
        waitingForApproval = false
        showStatus("Connecting to the gateway…")
        operation = Task {
            defer { operation = nil }
            do { try await connectToGateway(start: start) }
            catch { serviceError("Could not start or connect to the gateway.", error) }
        }
    }

    private func connectToGateway(start: Bool) async throws {
        let (code, output) = try await Self.runCLI("desktop-url")
        let disabled = code == 3
        let canRegister = (try? Bundle.main.bundleURL.resourceValues(forKeys: [.volumeIsReadOnlyKey]))?.volumeIsReadOnly != true
        let versionChanged = releaseVersion.map { $0 != UserDefaults.standard.string(forKey: registeredVersionKey) } ?? false
        if !disabled && canRegister && versionChanged && service.status == .enabled {
            showStatus("Updating the gateway login service…")
            try await service.unregister()
            try registerService()
        } else if code == 0 {
            if let origin = GatewayOrigin(output) { showGateway(origin) }
            else { showStatus("The gateway returned an invalid loopback address.", "Retry", #selector(reconnect)) }
            return
        }
        if !canRegister {
            showStatus("Move Agentpack to Applications, then open it from there to start the gateway.")
            return
        }
        if disabled && !start {
            showStatus("The gateway is stopped.", "Enable Gateway", #selector(startService))
            return
        }
        if start {
            if disabled {
                if service.status == .enabled { try await service.unregister() }
                let (result, _) = try await Self.runCLI("desktop-enable")
                guard result == 0 else {
                    showStatus("Could not enable the gateway.", "Try Again", #selector(startService))
                    return
                }
            }
            if service.status == .notRegistered { try registerService() }
        }
        if service.status == .requiresApproval {
            waitingForApproval = true
            showStatus("Allow Agentpack to run in the background in Login Items, then return here.",
                       "Open Login Items Settings", #selector(openLoginItems))
            return
        }
        if service.status == .notRegistered {
            showStatus("Start the gateway to set up or sign in to Agentpack. It will run in the background when you log in.",
                       "Start Gateway", #selector(startService))
            return
        }
        if service.status == .notFound {
            showStatus("The gateway login service is missing. Reinstall Agentpack.", "Retry", #selector(reconnect))
            return
        }
        showStatus("Waiting for the gateway to start…")
        let deadline = ContinuousClock.now.advanced(by: .seconds(25))
        while ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(500))
            let (code, output) = try await Self.runCLI("desktop-url")
            if code == 0, let origin = GatewayOrigin(output) {
                showGateway(origin)
                return
            }
            if code == 3 {
                showStatus("The gateway is stopped.", "Enable Gateway", #selector(startService))
                return
            }
        }
        showStatus("The gateway did not become ready.", "Retry", #selector(reconnect))
    }

    private func registerService() throws {
        do { try service.register() }
        catch where service.status == .requiresApproval { }
        if let releaseVersion { UserDefaults.standard.set(releaseVersion, forKey: registeredVersionKey) }
    }

    private static func runCLI(_ command: String) async throws -> (Int32, String) {
        let executable = Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/ap")
        return try await withCheckedThrowingContinuation { continuation in
            DispatchQueue.global(qos: .userInitiated).async {
                let process = Process()
                let stdout = Pipe()
                process.executableURL = executable
                process.arguments = ["gateway", command]
                process.standardInput = FileHandle.nullDevice
                process.standardOutput = stdout
                process.standardError = FileHandle.nullDevice
                do {
                    try process.run()
                    let output = stdout.fileHandleForReading.readDataToEndOfFile()
                    process.waitUntilExit()
                    continuation.resume(returning: (process.terminationStatus, String(decoding: output, as: UTF8.self)))
                } catch {
                    continuation.resume(throwing: error)
                }
            }
        }
    }

    private func showStatus(_ text: String, _ title: String = "", _ action: Selector? = nil) {
        window.contentView = status
        message.stringValue = text
        button.title = title
        button.target = self
        button.action = action
        button.isHidden = action == nil
    }

    private func showGateway(_ origin: GatewayOrigin) {
        gateway = origin
        window.contentView = webView
        if let page = webView.url, origin.contains(page) { webView.reload() }
        else { webView.load(URLRequest(url: origin.url)) }
    }

    private func serviceError(_ message: String, _ error: Error) {
        let failure = error as NSError
        logger.error("Gateway service error \(failure.domain, privacy: .public) (\(failure.code, privacy: .public))")
        if service.status == .requiresApproval {
            waitingForApproval = true
            showStatus("Allow Agentpack to run in the background in Login Items, then return here.",
                       "Open Login Items Settings", #selector(openLoginItems))
        } else {
            showStatus(message, "Retry", #selector(reconnect))
        }
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
        guard let url = action.request.url, let gateway else { return .cancel }
        if gateway.contains(url) { return action.shouldPerformDownload ? .download : .allow }
        // WebKit hands new-window requests to the UI delegate. It never gets a second view.
        if action.targetFrame == nil { return GatewayOrigin.canOpenInBrowser(url) ? .allow : .cancel }
        if action.targetFrame?.isMainFrame == true, action.navigationType == .linkActivated {
            openExternal(action)
        }
        return .cancel
    }

    func webView(_ webView: WKWebView, decidePolicyFor response: WKNavigationResponse) async -> WKNavigationResponsePolicy {
        guard let url = response.response.url, gateway?.contains(url) == true else { return .cancel }
        let http = response.response as? HTTPURLResponse
        let disposition = http?.value(forHTTPHeaderField: "Content-Disposition")?.lowercased() ?? ""
        return response.canShowMIMEType && !disposition.hasPrefix("attachment") ? .allow : .download
    }

    func webView(_ webView: WKWebView, navigationAction: WKNavigationAction, didBecome download: WKDownload) {
        download.delegate = self
    }

    func webView(_ webView: WKWebView, navigationResponse: WKNavigationResponse, didBecome download: WKDownload) {
        download.delegate = self
    }

    func download(_ download: WKDownload, decidedPolicyForHTTPRedirection response: HTTPURLResponse,
                  newRequest request: URLRequest) async -> WKDownload.RedirectPolicy {
        guard let url = request.url, gateway?.contains(url) == true else { return .cancel }
        return .allow
    }

    func download(_ download: WKDownload, decideDestinationUsing response: URLResponse,
                  suggestedFilename: String) async -> URL? {
        guard let url = response.url, gateway?.contains(url) == true, window.attachedSheet == nil else { return nil }
        let panel = NSSavePanel()
        panel.nameFieldStringValue = suggestedFilename
        let result = await panel.beginSheetModal(for: window)
        guard result == .OK, let destination = panel.url else { return nil }
        // WebKit requires a new file. Keep an existing file intact even if the panel offered Replace.
        guard !FileManager.default.fileExists(atPath: destination.path) else {
            showAlert("Choose a new filename to save this download.")
            return nil
        }
        return destination
    }

    func download(_ download: WKDownload, didFailWithError error: Error, resumeData: Data?) {
        if (error as NSError).code != NSURLErrorCancelled { showAlert("Could not save the download.") }
    }

    func webView(_ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
                 for navigationAction: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? {
        if let url = navigationAction.request.url, gateway?.contains(url) == true {
            webView.load(navigationAction.request)
        } else {
            openExternal(navigationAction)
        }
        return nil
    }

    private func openExternal(_ action: WKNavigationAction) {
        guard let source = action.sourceFrame.request.url, gateway?.contains(source) == true,
              let url = action.request.url, GatewayOrigin.canOpenInBrowser(url),
              (action.request.httpMethod ?? "GET") == "GET" else { return }
        if !NSWorkspace.shared.open(url) { showAlert("Could not open the link in your browser.") }
    }

    private func showAlert(_ message: String) {
        guard window.attachedSheet == nil else { return }
        let alert = NSAlert()
        alert.messageText = message
        alert.beginSheetModal(for: window)
    }

    func webView(_ webView: WKWebView, runOpenPanelWith parameters: WKOpenPanelParameters,
                 initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping @MainActor @Sendable ([URL]?) -> Void) {
        guard let url = frame.request.url, gateway?.contains(url) == true else {
            completionHandler(nil)
            return
        }
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = parameters.allowsMultipleSelection
        panel.canChooseDirectories = parameters.allowsDirectories
        panel.canChooseFiles = !parameters.allowsDirectories
        panel.beginSheetModal(for: window) { response in
            completionHandler(response == .OK ? panel.urls : nil)
        }
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        let failure = error as NSError
        if failure.domain == NSURLErrorDomain && failure.code != NSURLErrorCancelled { webViewUnavailable() }
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) { webViewUnavailable() }

    private func webViewUnavailable() {
        guard window.contentView === webView else { return }
        showStatus("Could not load the gateway.", "Reconnect", #selector(reconnect))
    }
}
