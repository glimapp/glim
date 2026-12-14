import Cocoa
import PDFKit

@main
struct EmbeddedPreviewTests {
    static func pump() {
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.15))
    }
    static func create(_ path: URL) throws -> UnsafeMutableRawPointer {
        let data = try JSONSerialization.data(withJSONObject: ["version": 1, "localizations": [:], "content": path.pathExtension == "pdf" ? ["kind": "pdf", "source": path.path] : ["kind": "media", "files": [path.path], "shuffle": false, "autoplay": true]])
        return data.withUnsafeBytes { glimPreviewCreate($0.bindMemory(to: UInt8.self).baseAddress!, data.count) }
    }
    static func controller(_ handle: UnsafeMutableRawPointer) -> NativePreviewController {
        Unmanaged<NativePreviewController>.fromOpaque(handle).takeUnretainedValue()
    }
    static func requestContract() throws {
        let fixture = URL(fileURLWithPath: "native/tests/fixtures/preview-requests.json")
        let entries = try JSONSerialization.jsonObject(with: Data(contentsOf: fixture)) as! [[String: Any]]
        precondition(entries.count == 9)
        for entry in entries {
            let request = try NativePreviewRequest.decode(JSONSerialization.data(withJSONObject: entry))
            switch request.content {
            case .pdf(let file): precondition(file.source == "/documents/read me.pdf")
            case .image(let image): precondition(image.source == "/documents/图片.png" && image.size?.width == 640 && image.prepared == "/cache/image.png")
            case .font(let file): precondition(file.source == "/documents/font.otf")
            case .office(let office): precondition(office.imagePages && office.reading == "/cache/reading.html")
            case .workbook(let workbook): precondition(workbook.database == "/cache/index.sqlite" && workbook.cache == "/cache/sheets")
            case .html(let html): precondition(html.text == "<p>中文</p>")
            case .openApi(let api): precondition(api.source == "/documents/openapi.json" && api.database == "/cache/api/index.sqlite")
            case .media(let media): precondition(!media.autoplay && media.preparation?.directory == "/cache/media" && media.files == ["/documents/movie.mkv"])
            case .associations(let associations): precondition(associations.bundle == "/Applications/Glim.app")
            }
        }
        for invalid: [String: Any] in [
            ["version": 2, "localizations": [:], "content": ["kind": "pdf", "source": "/document.pdf"]],
            ["version": 1, "localizations": [:], "content": ["kind": "unknown"]],
            ["version": 1, "localizations": [:], "content": ["kind": "workbook", "source": "/table.xlsx"]],
            ["version": 1, "localizations": [:], "content": ["kind": "open_api", "source": "/openapi.json"]],
        ] {
            let data = try JSONSerialization.data(withJSONObject: invalid)
            precondition((try? NativePreviewRequest.decode(data)) == nil)
        }
    }
    static func sameNamePDFReplacement() throws {
        _ = NSApplication.shared
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("report.pdf")
        let fixture = NSView(frame: NSRect(x: 0, y: 0, width: 300, height: 400))
        let pdf = PDFDocument(data: fixture.dataWithPDF(inside: fixture.bounds))!
        let first = pdf.dataRepresentation()!
        pdf.insert(pdf.page(at: 0)!.copy() as! PDFPage, at: 1)
        let second = pdf.dataRepresentation()!
        let length = max(first.count, second.count)
        let date = Date(timeIntervalSince1970: 1_700_000_000)
        func write(_ data: Data) throws {
            try (data + Data(repeating: 32, count: length - data.count)).write(to: url)
            try FileManager.default.setAttributes([.modificationDate: date], ofItemAtPath: url.path)
        }
        try write(first)
        let handle = try create(url)
        defer { glimPreviewRelease(handle) }
        let reader = controller(handle)
        pump()
        precondition(reader.pdfView.document?.pageCount == 1)
        func reload() {
            var applied = false
            reader.startPDFReload { applied = $0 == .applied }
            let deadline = Date().addingTimeInterval(5)
            while !applied && Date() < deadline { pump() }
            precondition(applied)
        }
        try FileManager.default.removeItem(at: url)
        try write(second)
        reload()
        let replaced = reader.pdfView.document
        precondition(replaced?.pageCount == 2)
        reload()
        precondition(reader.pdfView.document === replaced)
    }
    static func main() throws {
        if CommandLine.arguments.contains("--contracts-only") {
            try requestContract()
            readerResourceOwnership()
            return
        }
        if CommandLine.arguments.contains("--request-contract-only") {
            try requestContract()
            return
        }
        if CommandLine.arguments.contains("--quicklook-lifecycle-only") { try quickLookLifecycle(); return }
        if CommandLine.arguments.contains("--pdf-controls-only") { readerPDFControls(); try sameNamePDFReplacement(); return }
        try readerActionState()
        if CommandLine.arguments.contains("--toolbar-only") { return }
        readerPDFControls()
        try sameNamePDFReplacement()
        readerResourceOwnership()
        try requestContract()
        _ = NSApplication.shared
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let short = NSButton(title: "SQL", target: nil, action: nil).readerAction("sheet")
        let long = NSButton(title: "A deliberately long reader action label", target: nil, action: nil).readerAction("more-sheets")
        let capsule = FloatingReaderToolbar(profile: "workbook", items: NSStackView(views: [short, long]))
        capsule.frame = NSRect(x: 0, y: 0, width: 180, height: 72)
        capsule.layoutSubtreeIfNeeded()
        precondition(long.superview?.isHidden == true, "Overflow controls move into the More menu")
        capsule.frame.size.width = 600
        capsule.needsLayout = true; capsule.layoutSubtreeIfNeeded()
        precondition(short.frame.width == 130 && long.frame.width == 100)
        long.title = "A longer localized label must not resize the toolbar"
        capsule.needsLayout = true; capsule.layoutSubtreeIfNeeded()
        precondition(long.frame.width == 100)

        let pdfURL = directory.appendingPathComponent("two pages.pdf")
        let document = PDFDocument()
        let image = NSImage(size: NSSize(width: 300, height: 400), flipped: false) { rect in
            NSColor.white.setFill(); rect.fill(); return true
        }
        document.insert(PDFPage(image: image)!, at: 0)
        document.insert(PDFPage(image: image)!, at: 1)
        precondition(document.write(to: pdfURL))

        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 900, height: 600),
            styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let gpui = NSView(frame: window.contentView!.bounds)
        window.contentView!.addSubview(gpui)
        window.setAccessibilityChildren([gpui])
        let parent = Unmanaged.passUnretained(gpui).toOpaque()
        let visibleWindows = NSApp.windows.filter { $0.isVisible }.count

        let pdf = try create(pdfURL)
        weak var pdfOwner = controller(pdf)
        glimPreviewLayout(pdf, parent, 20, 30, 600, 400)
        pump()
        precondition(controller(pdf).host.superview === gpui.superview)
        precondition(controller(pdf).host.frame == NSRect(x: 20, y: 170, width: 600, height: 400))
        precondition(controller(pdf).pdfView.document?.pageCount == 2)
        controller(pdf).next()
        precondition(controller(pdf).pdfView.document?.index(for: controller(pdf).pdfView.currentPage!) == 1)
        glimPreviewHide(pdf)
        precondition(controller(pdf).host.isHidden)
        precondition(window.accessibilityChildren()?.count == 1)
        precondition(window.accessibilityChildren()?.first as? NSView === gpui)
        glimPreviewLayout(pdf, parent, 40, 60, 700, 450)
        precondition(!controller(pdf).host.isHidden)
        precondition(window.accessibilityChildren()?.count == 2)
        precondition(controller(pdf).pdfView.document?.index(for: controller(pdf).pdfView.currentPage!) == 1)
        controller(pdf).close()
        precondition(controller(pdf).pdfView.document == nil)
        precondition(controller(pdf).pdfView.currentSelection == nil)
        glimPreviewRelease(pdf)
        pump()
        precondition(pdfOwner == nil)
        precondition(window.contentView!.subviews.count == 1)
        precondition(window.accessibilityChildren()?.count == 1)

        // A tab closed before its queued load must neither create UI nor retain its owner.
        let pending = try create(pdfURL)
        weak var pendingOwner = controller(pending)
        glimPreviewRelease(pending)
        pump()
        precondition(pendingOwner == nil)

        // Loading before the first layout still autoplays once shown. Hiding
        // pauses without losing the item, and returning never restarts playback.
        let audioURL = directory.appendingPathComponent("audio.wav")
        var wave = Data()
        func bytes(_ text: String) { wave.append(contentsOf: text.utf8) }
        func little(_ value: UInt32, count: Int = 4) {
            for index in 0..<count { wave.append(UInt8((value >> (index * 8)) & 255)) }
        }
        bytes("RIFF"); little(160036); bytes("WAVEfmt "); little(16)
        little(1, count: 2); little(1, count: 2); little(8000); little(16000)
        little(2, count: 2); little(16, count: 2); bytes("data"); little(160000)
        wave.append(Data(repeating: 0, count: 160000)); try wave.write(to: audioURL)
        let audio = try create(audioURL)
        pump()
        precondition(controller(audio).pendingPlayback)
        precondition(controller(audio).host.isHidden)
        glimPreviewLayout(audio, parent, 0, 0, 600, 400)
        precondition(!controller(audio).pendingPlayback)
        pump()
        let item = controller(audio).player.currentItem
        precondition(item != nil)
        glimPreviewHide(audio)
        precondition(controller(audio).player.rate == 0)
        glimPreviewLayout(audio, parent, 0, 0, 700, 500)
        precondition(controller(audio).player.currentItem === item)
        precondition(controller(audio).player.rate == 0)
        controller(audio).host.layoutSubtreeIfNeeded()
        precondition(abs(controller(audio).playerView.frame.width - 700) < 1)
        weak var audioOwner = controller(audio)
        glimPreviewRelease(audio)
        pump()
        precondition(audioOwner == nil)
        precondition(window.accessibilityChildren()?.count == 1)

        // Update session restoration must not start media in the background.
        let restoredData = try JSONSerialization.data(withJSONObject: ["version": 1, "localizations": [:], "content": ["kind": "media", "files": [audioURL.path], "shuffle": false, "autoplay": false]])
        let restoredAudio = restoredData.withUnsafeBytes { glimPreviewCreate($0.bindMemory(to: UInt8.self).baseAddress!, restoredData.count) }
        glimPreviewLayout(restoredAudio, parent, 0, 0, 700, 500)
        pump()
        precondition(controller(restoredAudio).player.currentItem != nil)
        precondition(controller(restoredAudio).player.rate == 0)
        precondition(!controller(restoredAudio).pendingPlayback)
        glimPreviewRelease(restoredAudio)

        // A failed preview stays inside the same tab instead of terminating the app.
        let invalidURL = directory.appendingPathComponent("invalid.pdf")
        try Data("invalid".utf8).write(to: invalidURL)
        let invalid = try create(invalidURL)
        glimPreviewLayout(invalid, parent, 0, 0, 600, 400)
        pump()
        precondition(controller(invalid).host.subviews.contains { $0 is NSTextField })
        glimPreviewRelease(invalid)
        precondition(NSApp.windows.filter { $0.isVisible }.count == visibleWindows)
        print("Embedded preview: layout, page retention, accessibility, playback lifecycle, release, cancelled load and error isolation passed")
    }

    static func quickLookLifecycle() throws {
        _ = NSApplication.shared
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("preview.pdf")
        let document = PDFDocument()
        let image = NSImage(size: NSSize(width: 300, height: 400), flipped: false) { rect in
            NSColor.white.setFill(); rect.fill(); return true
        }
        document.insert(PDFPage(image: image)!, at: 0)
        precondition(document.write(to: url))

        for windowClosesFirst in [false, true] {
            let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 600, height: 400),
                                  styleMask: [.titled, .closable], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            let reader = NativePreviewController()
            reader.urls = [url]
            reader.host.frame = window.contentView!.bounds
            window.contentView!.addSubview(reader.host)
            // Exercise the Office Quick Look path with a local, generated document.
            reader.showOffice(url)
            guard let preview = reader.officeView else { preconditionFailure("Quick Look preview was not created") }
            precondition(!preview.shouldCloseWithWindow, "The reader must be the sole owner of Quick Look cleanup")
            pump()
            guard let viewport = preview.enclosingScrollView as? OfficeViewport else {
                preconditionFailure("Office preview needs its own zoom viewport")
            }
            let original = preview.frame.size
            precondition(original.width > 0 && original.height > 0)
            precondition(reader.zoomContent(1))
            pump()
            precondition(viewport.magnification > 1 && preview.frame.size == original)
            precondition(reader.zoomContent(-1))
            precondition(abs(viewport.magnification - 1) < 0.001)
            precondition(reader.zoomContent(1) && reader.zoomContent(0))
            precondition(viewport.magnification == 1)
            if windowClosesFirst { window.close(); pump() }
            reader.close()
            precondition(reader.closed && reader.officeView == nil)
            reader.close()
            if !windowClosesFirst { window.close() }
            pump()
        }
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 600, height: 400),
                              styleMask: [.titled, .closable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let reader = NativePreviewController()
        reader.urls = [url]
        window.contentView!.addSubview(reader.host)
        reader.showOffice(url)
        pump()
        guard let preview = reader.officeView else { preconditionFailure("Missing Office preview") }
        preview.close()
        beginNativePreviewShutdown()
        window.close()
        reader.close()
        precondition(reader.closed && reader.officeView == nil)
        pump()
        print("Quick Look lifecycle: tab-first, window-first, repeated cleanup and app termination passed")
    }
}
