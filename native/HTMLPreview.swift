import Cocoa
import WebKit
import UniformTypeIdentifiers

// Serve the current editor snapshot at the document's URL, with streamed local
// resources. No temporary HTML files are written into the user's project.
private final class HTMLResources: NSObject, WKURLSchemeHandler {
    private struct Snapshot {
        let data: Data
        let lease: NativeResourceLease

        init(_ text: String) {
            data = Data(text.utf8)
            lease = NativeResourceLease(bytes: UInt64(data.count))
        }
    }

    let document: URL
    private let directory: URL
    private let snapshot: Snapshot?
    // Accessed only by the serial resource worker.
    private var readDirectory: URL?
    private let worker = DispatchQueue(label: "glim.html.resources", qos: .userInitiated)
    private var active: [ObjectIdentifier: WKURLSchemeTask] = [:]
    init(document: URL, contents: String?) {
        self.document = document
        directory = document.deletingLastPathComponent()
        snapshot = contents.map(Snapshot.init)
    }
    private func resourceDirectory() -> URL {
        if let directory = readDirectory { return directory }
        var candidate = directory.standardizedFileURL
        while candidate.path != "/" {
            // Worktrees use a .git file; ordinary checkouts use a directory.
            // Resolve this on the resource worker, never during native layout.
            if FileManager.default.fileExists(atPath: candidate.appendingPathComponent(".git").path) {
                let root = candidate.resolvingSymlinksInPath().standardizedFileURL
                readDirectory = root; return root
            }
            candidate.deleteLastPathComponent()
        }
        let root = directory.resolvingSymlinksInPath().standardizedFileURL
        readDirectory = root; return root
    }
    func webView(_ webView: WKWebView, start task: WKURLSchemeTask) {
        let id = ObjectIdentifier(task)
        active[id] = task
        let requestedURL = task.request.url
        worker.async { [weak self] in
            guard let self = self else { return }
            do {
                guard let url = requestedURL else { throw URLError(.badURL) }
                let path = URL(fileURLWithPath: url.path).standardizedFileURL
                let mainDocument = path.path == self.document.standardizedFileURL.path
                let contents = mainDocument ? self.snapshot?.data : nil
                let file: FileHandle?
                let length: Int
                if let contents = contents {
                    file = nil; length = contents.count
                } else {
                    let resolved = path.resolvingSymlinksInPath()
                    let root = self.resourceDirectory().path
                    guard mainDocument || resolved.path.hasPrefix(root.hasSuffix("/") ? root : root + "/") else {
                        throw URLError(.noPermissionsToReadFile)
                    }
                    file = try FileHandle(forReadingFrom: resolved)
                    length = Int(clamping: try file!.seekToEnd())
                    try file!.seek(toOffset: 0)
                }
                defer { try? file?.close() }
                // The serial worker hands off one fixed-size file chunk at a time.
                let bufferLease = file.map { _ in NativeResourceLease(bytes: UInt64(ReaderLimits.IO_BUFFER_BYTES)) }
                defer { withExtendedLifetime(bufferLease) {} }
                let mime = mainDocument ? "text/html" : (UTType(filenameExtension: path.pathExtension)?.preferredMIMEType ?? "application/octet-stream")
                let response = URLResponse(url: url, mimeType: mime, expectedContentLength: length,
                    textEncodingName: mime.hasPrefix("text/") ? "utf-8" : nil)
                var offset = 0
                let started = DispatchQueue.main.sync { () -> Bool in
                    guard let task = self.active[id] else { return false }
                    task.didReceive(response); return true
                }
                guard started else { return }
                while true {
                    let running = DispatchQueue.main.sync { self.active[id] != nil }
                    guard running else { return }
                    let data: Data
                    if let file = file {
                        data = try file.read(upToCount: ReaderLimits.IO_BUFFER_BYTES) ?? Data()
                    } else if let contents = contents {
                        let end = min(contents.count, offset + ReaderLimits.IO_BUFFER_BYTES)
                        data = contents[offset..<end]; offset = end
                    } else {
                        break
                    }
                    if data.isEmpty { break }
                    // Deliver one chunk at a time so queued callbacks cannot retain
                    // a whole large resource. Cancellation is checked between chunks.
                    DispatchQueue.main.sync { self.active[id]?.didReceive(data) }
                }
                DispatchQueue.main.sync { self.active.removeValue(forKey: id)?.didFinish() }
            } catch {
                DispatchQueue.main.sync { self.active.removeValue(forKey: id)?.didFailWithError(error) }
            }
        }
    }
    func webView(_ webView: WKWebView, stop task: WKURLSchemeTask) {
        active.removeValue(forKey: ObjectIdentifier(task))
    }
    func close() { active.removeAll() }
}

final class HTMLPreview: NSObject, WKNavigationDelegate {
    let view = NSView()
    private let web: WKWebView
    func zoom(_ step: Int32) {
        let current = web.pageZoom * web.magnification
        if web.magnification != 1 {
            web.setMagnification(1, centeredAt: NSPoint(x: web.bounds.midX, y: web.bounds.midY))
        }
        web.pageZoom = step == 0 ? 1 : min(4, max(0.5, current + CGFloat(step) * 0.1))
    }
    private let resources: HTMLResources?
    private let apiResources: OpenAPIResources?
    private let document: URL
    private let documentURL: URL
    private let loading = NSTextField(labelWithString: L("Loading preview…"))
    private var escapeMonitor: Any?
    private var loaded = false
    private var anchor: String?
    var pendingNavigation: String?
    var didLoad: (() -> Void)?
    private(set) var findBar: ReaderFindSession?
    init(document: URL, contents: String?, apiDatabase: String? = nil) {
        self.document = document.standardizedFileURL
        var components = URLComponents()
        components.scheme = apiDatabase == nil ? "glim-html" : "glim-api"; components.host = "local"; components.path = document.path
        documentURL = components.url!
        resources = apiDatabase == nil ? HTMLResources(document: document, contents: contents) : nil
        apiResources = apiDatabase.map { OpenAPIResources(database: $0, document: document) }
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .nonPersistent()
        configuration.defaultWebpagePreferences.allowsContentJavaScript = true
        if let resources = resources { configuration.setURLSchemeHandler(resources, forURLScheme: "glim-html") }
        if let resources = apiResources { configuration.setURLSchemeHandler(resources, forURLScheme: "glim-api") }
        // WebKit may keep the outgoing 3D slide visible during Reveal transitions.
        // Scope the compatibility rule to presentation mode; overview/printing
        // still show all slides. This decorates the preview, not the source file.
        configuration.userContentController.addUserScript(WKUserScript(source: """
        (() => {
          const style = document.createElement('style');
          style.textContent = `
            html:not(.print-pdf) .reveal:not(.overview) .slides > section:not(.present),
            html:not(.print-pdf) .reveal:not(.overview) .slides > section.present > section:not(.present) {
              visibility: hidden !important;
              pointer-events: none !important;
            }
            .reveal .slides section {
              -webkit-backface-visibility: hidden;
              backface-visibility: hidden;
            }
          `;
          (document.head || document.documentElement).appendChild(style);
        })();
        """, injectionTime: .atDocumentEnd, forMainFrameOnly: true))
        web = WKWebView(frame: .zero, configuration: configuration)
        super.init()
        web.allowsMagnification = true
        web.navigationDelegate = self
        web.translatesAutoresizingMaskIntoConstraints = false; view.addSubview(web)
        loading.translatesAutoresizingMaskIntoConstraints = false
        loading.textColor = .secondaryLabelColor; view.addSubview(loading)
        NSLayoutConstraint.activate([
            web.leadingAnchor.constraint(equalTo: view.leadingAnchor), web.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            web.topAnchor.constraint(equalTo: view.topAnchor), web.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            loading.centerXAnchor.constraint(equalTo: view.centerXAnchor), loading.centerYAnchor.constraint(equalTo: view.centerYAnchor)
        ])
        escapeMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            guard let self = self, event.keyCode == 53,
                  self.findBar?.isOpen != true,
                  event.window === self.view.window, !self.view.isHiddenOrHasHiddenAncestor,
                  let host = self.view.superview as? NativePreviewHost,
                  let parent = host.superview, host.frame == parent.bounds,
                  let gpui = host.gpuiView else { return event }
            // Native WebKit focus bypasses GPUI's capture_key_down. Send this
            // Escape directly to the owning GPUI view so it restores the reader.
            DispatchQueue.main.async { [weak gpui] in gpui?.keyDown(with: event) }
            return nil
        }
        findBar = ReaderFindSession.web(host: view, web: web)
        web.load(URLRequest(url: documentURL))
    }
    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction, decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        guard let url = action.request.url else { decisionHandler(.cancel); return }
        if action.navigationType == .linkActivated || action.targetFrame == nil {
            ReaderTelemetry.record(7, 28)
            if url.scheme == documentURL.scheme, url.path == document.path, let fragment = URLComponents(url: url, resolvingAgainstBaseURL: false)?.fragment {
                reveal(fragment); decisionHandler(.cancel); return
            }
            if url.scheme == "glim-html" {
                var file = URLComponents(url: URL(fileURLWithPath: url.path), resolvingAgainstBaseURL: false)!
                file.fragment = URLComponents(url: url, resolvingAgainstBaseURL: false)?.fragment
                pendingNavigation = file.url?.absoluteString
            } else if ["file", "http", "https", "mailto"].contains(url.scheme ?? "") {
                pendingNavigation = url.absoluteString
            }
            decisionHandler(.cancel); return
        }
        // Keep the preview tied to its source document; ordinary document links
        // are dispatched to Glim rather than silently replacing the editor's page.
        decisionHandler(action.targetFrame?.isMainFrame == false || url.path == documentURL.path ? .allow : .cancel)
    }
    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        ReaderTelemetry.record(7, 26); loaded = true; loading.isHidden = true
        didLoad?()
        if let anchor = anchor { reveal(anchor) }
    }
    private func failed(_ error: Error) {
        guard (error as NSError).code != NSURLErrorCancelled else { return }
        ReaderTelemetry.record(7, 0, 1)
        loading.stringValue = error.localizedDescription; loading.isHidden = false
    }
    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) { failed(error) }
    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) { failed(error) }
    func reveal(_ anchor: String) {
        self.anchor = anchor
        guard loaded, let data = try? JSONSerialization.data(withJSONObject: [anchor]), let argument = String(data: data, encoding: .utf8) else { return }
        web.evaluateJavaScript("(()=>{const id=\(argument)[0];const target=document.getElementById(id)||document.getElementsByName(id)[0];if(target)target.scrollIntoView();else if(!id)window.scrollTo(0,0);})()", completionHandler: nil)
    }
    // Commands are provided by Glim's static image wrapper, never by user SVG.
    func imageCommand(_ command: String, completion: @escaping (Double?, Bool) -> Void) {
        guard loaded, let data = try? JSONSerialization.data(withJSONObject: [command]),
              let argument = String(data: data, encoding: .utf8) else { completion(nil, true); return }
        web.evaluateJavaScript("window.glimImageViewer?.command(\(argument)[0])") { result, _ in
            let state = result as? [String: Any]
            completion((state?["scale"] as? NSNumber)?.doubleValue, state?["horizontalScrollable"] as? Bool ?? true)
        }
    }
    // Snapshot the rendered SVG image, excluding the viewer's controls and margins.
    func copyableImage(completion: @escaping (NSImage?) -> Void) {
        guard loaded else { completion(nil); return }
        web.evaluateJavaScript("(()=>{const r=document.getElementById('image')?.getBoundingClientRect();return r ? [r.x,r.y,r.width,r.height] : null})()") { [weak self] value, _ in
            guard let self = self, let values = value as? [Double], values.count == 4 else { completion(nil); return }
            let rect = NSRect(x: values[0], y: values[1], width: values[2], height: values[3]).intersection(self.web.bounds)
            guard !rect.isEmpty else { completion(nil); return }
            let configuration = WKSnapshotConfiguration()
            configuration.rect = rect
            self.web.takeSnapshot(with: configuration) { image, _ in completion(image) }
        }
    }
    deinit { if let monitor = escapeMonitor { NSEvent.removeMonitor(monitor) } }
    func close() {
        findBar?.close()
        if let monitor = escapeMonitor { NSEvent.removeMonitor(monitor); escapeMonitor = nil }
        web.stopLoading(); web.navigationDelegate = nil
        resources?.close(); apiResources?.close(); web.removeFromSuperview()
    }
}
