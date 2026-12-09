import Cocoa
import PDFKit

private final class PDFControlsFixture: NSView {
    override func draw(_ dirtyRect: NSRect) {
        NSColor.white.setFill(); bounds.fill()
        ("Selectable text" as NSString).draw(at: NSPoint(x: 120, y: 160), withAttributes: [.font: NSFont.systemFont(ofSize: 24)])
    }
}

private final class PDFControlsWindow: NSWindow {
    var pointer = NSPoint.zero
    override var mouseLocationOutsideOfEventStream: NSPoint { pointer }
}

private enum PDFUsageRecorder {
    static var events: [(kind: Int32, action: Int32, source: Int32, x: UInt64, y: UInt64, token: UInt64)] = []
}

func readerPDFControls() {
    _ = NSApplication.shared
    let originalCursor = NSCursor.current
    defer { originalCursor.set() }
    PDFUsageRecorder.events = []
    glimSetReaderTelemetry { kind, action, _, source, x, y, token, _ in PDFUsageRecorder.events.append((kind, action, source, x, y, token)) }
    glimSetTelemetryConsent(1, 0)
    defer { glimSetTelemetryConsent(0, 0); glimSetReaderTelemetry(nil) }
    for title in ["Previous", "Next", "Zoom out", "Zoom in", "Fit page", "Fit width", "Actual size",
                  "Play Slideshow", "Copy Preview Text", "Extract Text", "Find in file · ⌘F"] {
        guard let symbol = ReaderMenu.toolbarSymbol(for: L(title)) else { preconditionFailure("Missing icon for \(title)") }
        precondition(NSImage(systemSymbolName: symbol, accessibilityDescription: nil) != nil, "Unavailable icon: \(symbol)")
    }
    precondition(ReaderMenu.toolbarSymbol(for: L("Fit page")) != "arrow.up.left.and.arrow.down.right", "Page fitting must be distinct from entering fullscreen")

    let fixture = PDFControlsFixture(frame: NSRect(x: 0, y: 0, width: 600, height: 800))
    let document = PDFDocument(data: fixture.dataWithPDF(inside: fixture.bounds))!
    let page = document.page(at: 0)!
    precondition(page.numberOfCharacters > 0)
    let link = PDFAnnotation(bounds: NSRect(x: 350, y: 350, width: 90, height: 30), forType: .link, withProperties: nil)
    link.url = URL(string: "https://example.com")!
    page.addAnnotation(link)
    let field = PDFAnnotation(bounds: NSRect(x: 350, y: 450, width: 90, height: 30), forType: .widget, withProperties: nil)
    field.widgetFieldType = .text
    page.addAnnotation(field)

    let window = PDFControlsWindow(contentRect: NSRect(x: 0, y: 0, width: 700, height: 500), styleMask: [.titled], backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false
    let pdf = ReaderPDFView(frame: window.contentView!.bounds)
    window.contentView!.addSubview(pdf)
    pdf.document = document; pdf.displayMode = .singlePage
    pdf.fitPage(); pdf.layoutSubtreeIfNeeded()
    func settle() { pdf.layoutSubtreeIfNeeded(); RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.05)) }
    settle()
    let clip = pdf.documentView!.enclosingScrollView!.contentView
    func show(_ point: NSPoint) -> NSPoint {
        let target = clip.convert(pdf.convert(point, from: page), from: pdf)
        var proposed = clip.bounds
        proposed.origin = NSPoint(x: target.x - proposed.width / 2, y: target.y - proposed.height / 2)
        clip.scroll(to: clip.constrainBoundsRect(proposed).origin)
        return pdf.convert(point, from: page)
    }
    func hit(_ point: NSPoint) -> NSView? { pdf.hitTest(pdf.superview!.convert(point, from: pdf)) }
    let blank = NSPoint(x: 250, y: 400)
    precondition(hit(pdf.convert(blank, from: page)) !== pdf, "A fitted single page must not capture panning")
    pdf.zoomIn(nil); pdf.scaleFactor = 2; settle()
    let point = show(blank)
    precondition(hit(point) === pdf, "Zoomed blank areas must capture panning")
    window.pointer = pdf.convert(point, to: nil)
    pdf.setCursorFor(pdf.areaOfInterest(for: point))
    precondition(NSCursor.current == .openHand, "Pannable blank areas need an open hand")
    let before = clip.bounds.origin
    func event(_ type: NSEvent.EventType, _ point: NSPoint) -> NSEvent {
        NSEvent.mouseEvent(with: type, location: pdf.convert(point, to: nil), modifierFlags: [], timestamp: 0,
                           windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!
    }
    pdf.mouseDown(with: event(.leftMouseDown, point))
    precondition(NSCursor.current == .closedHand, "Dragging needs a closed hand")
    let dragged = NSPoint(x: point.x + 45, y: point.y - 35)
    let startInClip = clip.convert(point, from: pdf), endInClip = clip.convert(dragged, from: pdf)
    pdf.mouseDragged(with: event(.leftMouseDragged, dragged))
    pdf.mouseUp(with: event(.leftMouseUp, dragged))
    let pans = PDFUsageRecorder.events.filter { $0.action == 38 }
    precondition(pans.count == 1 && pans[0].kind == 2 && pans[0].source == 1 && pans[0].x == 4500 && pans[0].y == 3500,
                 "One completed drag must emit one event with actual viewport movement: \(pans)")
    pdf.setCursorFor(pdf.areaOfInterest(for: point))
    precondition(NSCursor.current == .openHand, "Releasing must leave the dragging cursor")
    precondition(abs(clip.bounds.origin.x - before.x + endInClip.x - startInClip.x) < 1 &&
                 abs(clip.bounds.origin.y - before.y + endInClip.y - startInClip.y) < 1,
                 "Panning must follow the pointer at viewport speed on both axes: \(before) → \(clip.bounds.origin)")
    let again = show(blank)
    pdf.mouseDown(with: event(.leftMouseDown, again))
    glimSetTelemetryConsent(0, 0); glimSetTelemetryConsent(1, 0)
    pdf.mouseDragged(with: event(.leftMouseDragged, NSPoint(x: again.x + 10, y: again.y)))
    pdf.mouseUp(with: event(.leftMouseUp, again))
    precondition(PDFUsageRecorder.events.filter { $0.action == 38 }.count == 1, "Consent changes must discard an unfinished interaction")
    let shortcutEvent = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [.command, .shift], timestamp: 0,
                                        windowNumber: window.windowNumber, context: nil, characters: "C", charactersIgnoringModifiers: "c", isARepeat: false, keyCode: 8)!
    ReaderTelemetry.shortcut(2, 7, event: shortcutEvent)
    let shortcut = PDFUsageRecorder.events.last!
    precondition(shortcut.action == 107 && shortcut.source == 2 && shortcut.y == 8 && shortcut.token == 99 && shortcut.x == UInt64(NSEvent.ModifierFlags([.command, .shift]).rawValue),
                 "Shortcut metadata must come from the handled event without relying on NSApp.currentEvent")
    let alternateLayout = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [.command, .shift], timestamp: 0,
                                          windowNumber: window.windowNumber, context: nil, characters: "I", charactersIgnoringModifiers: "i", isARepeat: false, keyCode: 8)!
    ReaderTelemetry.shortcut(2, 8, event: alternateLayout)
    precondition(PDFUsageRecorder.events.last!.token == 105 && PDFUsageRecorder.events.last!.y == 8,
                 "Recognized commands must retain their meaning when physical and logical keys differ")
    precondition(ReaderTelemetry.action("fit") == 40 && ReaderTelemetry.action("fitToWidth") == 40 && ReaderTelemetry.action("actualSize") == 39)
    let character = page.characterBounds(at: 0)
    let textPoint = show(NSPoint(x: character.midX, y: character.midY))
    precondition(hit(textPoint) !== pdf, "Selectable text must remain with PDFKit")
    window.pointer = pdf.convert(textPoint, to: nil)
    pdf.setCursorFor(pdf.areaOfInterest(for: textPoint))
    precondition(NSCursor.current == .iBeam, "Selectable text needs the text cursor")
    for annotation in [link, field] {
        let rect = annotation.bounds
        precondition(hit(show(NSPoint(x: rect.midX, y: rect.midY))) !== pdf, "Links and forms must remain interactive")
    }
    let control = NSButton(frame: NSRect(x: point.x - 10, y: point.y - 10, width: 30, height: 30))
    pdf.addSubview(control)
    precondition(hit(point) === control, "Reader controls must not start a page drag")
    control.removeFromSuperview()
    page.rotation = 90; pdf.scaleFactor = 2; settle()
    precondition(hit(show(blank)) === pdf, "Rotated pages must still support panning")
    let image = NSImage(size: NSSize(width: 600, height: 800), flipped: false) { rect in NSColor.white.setFill(); rect.fill(); return true }
    let scanned = PDFDocument(); scanned.insert(PDFPage(image: image)!, at: 0)
    pdf.document = scanned; pdf.scaleFactor = 2; settle()
    precondition(hit(NSPoint(x: pdf.bounds.midX, y: pdf.bounds.midY)) === pdf, "Scanned pages must support panning")
    let wheel = NSEvent(cgEvent: CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1,
                                       wheel1: -100, wheel2: 0, wheel3: 0)!)!
    NSApp.postEvent(wheel, atStart: true)
    let received = NSApp.nextEvent(matching: .scrollWheel, until: Date(timeIntervalSinceNow: 1), inMode: .default, dequeue: true)!
    let scrollHit = hit(NSPoint(x: pdf.bounds.midX, y: pdf.bounds.midY))!
    precondition(scrollHit !== pdf, "Wheel events over scanned/blank pages must reach PDFKit's scroll view")
    let scrollClip = pdf.documentView!.enclosingScrollView!.contentView
    let scrollBefore = scrollClip.bounds.origin
    scrollHit.scrollWheel(with: received)
    precondition(scrollClip.bounds.origin != scrollBefore, "Wheel input must actually move the PDF viewport")

    let host = window.contentView!
    var sensitive = false
    let subviewCount = host.subviews.count
    var lateResult: ((String, Bool) -> Void)?
    let find = ReaderFindSession(host: host, content: pdf, telemetryKind: 2, search: { _, matchCase, _, _, completion in
        sensitive = matchCase; lateResult = completion; completion("1/3", true)
    })
    defer { find.close() }
    find.button.performClick(nil)
    precondition(find.isOpen && find.button.selection == true, "The toolbar must open and select Find")
    find.show()
    precondition(find.isOpen, "Repeated Command-F must keep Find open")
    precondition(host.subviews.count == subviewCount, "The native backend must not create another search UI")
    precondition(find.takeEvent()?["command"] as? Int == 1)
    find.run("text", sensitive: true, backwards: false, changed: true)
    precondition(sensitive && find.takeEvent()?["label"] as? String == "1/3")
    find.run("text", sensitive: false, backwards: true, changed: false)
    precondition(!sensitive && find.takeEvent()?["found"] as? Bool == true)
    find.button.performClick(nil)
    precondition(!find.isOpen && find.button.selection == false, "The second toolbar click must close Find")
    precondition(find.takeEvent()?["command"] as? Int == 2)
    find.show(); find.hide()
    precondition(find.takeEvent()?["command"] as? Int == 0, "Hiding a reader must discard a queued open request")
    lateResult?("stale", true)
    precondition(find.takeEvent() == nil, "A late backend result must not reopen or update closed Find")
    let nativeHost = NativePreviewHost(frame: host.bounds)
    nativeHost.wantsLayer = true; host.addSubview(nativeHost)
    nativeHost.findCornerRadius = 6
    nativeHost.findOverlay = NSRect(x: 100, y: 100, width: 200, height: 40)
    let mask = nativeHost.layer!.mask as! CAShapeLayer
    precondition(mask.frame == nativeHost.bounds, "The mask must cover the native viewport")
    precondition(!mask.path!.contains(NSPoint(x: 150, y: 120), using: .evenOdd), "The shared GPUI panel must remain visible above native content")
    precondition(mask.path!.contains(NSPoint(x: 50, y: 50), using: .evenOdd), "Document content outside Find must stay visible")
    precondition(nativeHost.hitTest(host.convert(NSPoint(x: 150, y: 120), from: nativeHost)) == nil,
                 "Search input must reach the shared GPUI controls")
    nativeHost.findOverlay = nil
    precondition(nativeHost.layer!.mask == nil)
    nativeHost.removeFromSuperview()
    pdf.removeFromSuperview()
    let widthPDF = ReaderPDFView(frame: window.contentView!.bounds)
    window.contentView!.addSubview(widthPDF)
    page.rotation = 0
    widthPDF.document = document; widthPDF.displayMode = .singlePageContinuous
    let recorded = PDFUsageRecorder.events.count
    widthPDF.fitInitialWidth()
    func checkWidthFit(_ width: CGFloat) {
        widthPDF.frame.size.width = width
        widthPDF.layoutSubtreeIfNeeded(); RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.05))
        let displayed = widthPDF.convert(page.bounds(for: widthPDF.displayBox), from: page)
        let widthClip = widthPDF.documentView!.enclosingScrollView!.contentView
        let viewport = widthPDF.convert(widthClip.bounds, from: widthClip)
        precondition(displayed.width > viewport.width * 0.9 && displayed.width <= viewport.width,
                     "Width fitting must fill the viewport horizontally: \(displayed) in \(viewport)")
        precondition(displayed.height > viewport.height, "Width fitting must allow vertical scrolling on a tall page")
    }
    checkWidthFit(700); checkWidthFit(520); checkWidthFit(700)
    precondition(PDFUsageRecorder.events.count == recorded, "Initial and automatic width fitting are not user actions")

    let continuous = PDFDocument()
    let pageData = document.dataRepresentation()!
    for index in 0..<5 {
        continuous.insert(PDFDocument(data: pageData)!.page(at: 0)!, at: index)
    }
    widthPDF.document = continuous
    widthPDF.fitInitialWidth()
    checkWidthFit(700)
    let widthScroll = widthPDF.documentView!.enclosingScrollView!
    let widthClip = widthScroll.contentView
    for zoom in [0.75, 1.5] {
        widthPDF.goToFirstPage(nil)
        widthPDF.fitInitialWidth()
        widthPDF.layoutSubtreeIfNeeded()
        let fitted = widthPDF.scaleFactor
        let anchor = NSPoint(x: widthClip.bounds.midX, y: widthClip.bounds.midY)
        NotificationCenter.default.post(name: NSScrollView.willStartLiveMagnifyNotification, object: widthScroll)
        widthScroll.setMagnification(fitted * zoom, centeredAt: anchor)
        let magnified = widthPDF.scaleFactor
        precondition(abs(magnified - fitted) > 0.01, "The scroll view must apply the manual magnification")
        widthPDF.go(to: continuous.page(at: 3)!)
        widthPDF.needsLayout = true
        widthPDF.layoutSubtreeIfNeeded()
        precondition(widthPDF.currentPage === continuous.page(at: 3), "The reader must advance across pages")
        precondition(abs(widthPDF.scaleFactor - magnified) < 0.0001, "Crossing pages and laying out must preserve native magnification")
    }
    widthPDF.removeFromSuperview(); widthPDF.document = nil; window.close()
    print("PDF controls, scrolling, native search backend and shared Find overlay routing: passed")
}

private final class ActionRecorder: NSObject {
    var ids: [String] = []
    @objc func invoke(_ sender: ReaderActionButton) {
        precondition(sender.state == (sender.selection == true ? .on : .off))
        ids.append(sender.identifier?.rawValue ?? "command")
    }
}

func readerActionState() throws {
    _ = NSApplication.shared
    let recorder = ActionRecorder()
    let command = ReaderActionButton(title: "Zoom", target: recorder, action: #selector(ActionRecorder.invoke(_:)))
    for type: NSButton.ButtonType in [.momentaryLight, .momentaryPushIn, .toggle] {
        command.setButtonType(type)
        command.isBordered = false
        command.performClick(nil)
        precondition(command.state == .off, "Commands must not latch AppKit's click state")
    }
    command.showCompletion()
    RunLoop.current.run(until: Date(timeIntervalSinceNow: 1.1))
    precondition(command.state == .off)
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1100, height: 800), styleMask: [.titled, .resizable, .fullSizeContentView], backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false
    let parent = NSView(frame: NSRect(x: 0, y: 0, width: 900, height: 600))
    window.contentView!.addSubview(parent)
    let toolbar = WorkspaceReaderToolbar(context: Unmanaged.passUnretained(recorder).toOpaque()) { pointer, id in
        Unmanaged<ActionRecorder>.fromOpaque(pointer).takeUnretainedValue().ids.append(String(cString: id))
    }
    defer { toolbar.detach() }
    func update(preview: Bool, enabled: Bool = true, extra: Bool = false) throws {
        var items: [[String: Any]] = [
            ["id": "reader-preview", "label": "Preview", "symbol": "eye", "selection": preview],
            ["id": "reader-source", "label": "Source", "symbol": "chevron.left.forwardslash.chevron.right", "selection": !preview, "enabled": enabled],
            ["id": "word-wrap", "label": "Wrap", "selection": true],
            ["id": "find-in-file", "label": "Find"],
        ]
        if extra { items.append(["id": "hide-reader-toolbar", "label": "Hide"]) }
        toolbar.update(parent: parent, rect: NSRect(x: 130, y: 6, width: 700, height: 540), data: try JSONSerialization.data(withJSONObject: items), visible: true, collapsed: false)
    }
    func button(_ id: String) -> ReaderActionButton {
        func find(_ view: NSView) -> ReaderActionButton? {
            if let button = view as? ReaderActionButton, button.identifier?.rawValue == id { return button }
            return view.subviews.lazy.compactMap { find($0) }.first
        }
        return find(toolbar)!
    }
    try update(preview: true)
    let preview = button("reader-preview"), source = button("reader-source"), wrap = button("word-wrap")
    let point = source.convert(NSPoint(x: source.bounds.midX, y: source.bounds.midY), to: parent)
    let hit = parent.hitTest(point)
    precondition(hit === source, "A physical click must hit the visible source button")
    let rootPoint = source.convert(NSPoint(x: source.bounds.midX, y: source.bounds.midY), to: window.contentView!.superview)
    precondition(window.contentView!.hitTest(rootPoint) === source)
    precondition(toolbar.hitTest(NSPoint(x: 150, y: 400)) == nil, "Transparent space belongs to the document")
    // Glass can install a decorative child above its content. It must never
    // become the target of a click on a live toolbar control.
    func capsule(_ view: NSView) -> FloatingReaderToolbar? {
        if let value = view as? FloatingReaderToolbar { return value }
        return view.subviews.lazy.compactMap { capsule($0) }.first
    }
    let material = capsule(toolbar)!.subviews.first!
    let decoration = NSView(frame: material.bounds)
    material.addSubview(decoration, positioned: .above, relativeTo: nil)
    precondition(window.contentView!.hitTest(rootPoint) === source)
    decoration.removeFromSuperview()
    let inactive = WorkspaceReaderToolbar(context: Unmanaged.passUnretained(recorder).toOpaque()) { _, _ in
        preconditionFailure("An inactive workspace must not receive mouse input")
    }
    inactive.update(parent: parent, rect: parent.bounds, data: Data("[]".utf8), visible: false, collapsed: false)
    precondition(window.contentView!.hitTest(rootPoint) === source)
    inactive.detach()
    var hiddenTransitions = 0
    let observation = source.superview!.observe(\.isHidden, options: [.new]) { _, change in
        if change.newValue == true { hiddenTransitions += 1 }
    }
    let buttonFrame = source.convert(source.bounds, to: parent)
    for index in 0..<8 {
        try update(preview: index.isMultiple(of: 2))
        capsule(toolbar)!.needsLayout = true
        toolbar.layoutSubtreeIfNeeded()
        precondition(source.convert(source.bounds, to: parent) == buttonFrame)
    }
    try update(preview: true)
    precondition(hiddenTransitions == 0, "State refresh must not hide a control during mouse tracking")
    observation.invalidate()
    let menuControls = ReaderControls([ReaderControl("reader-preview", preview), ReaderControl("reader-source", source)])
    for _ in 0..<4 {
        source.performClick(nil)
        precondition(recorder.ids.last == "reader-source")
        precondition(source.state == .off && preview.state == .on, "Dispatch must wait for the document's mode")
        try update(preview: false)
        precondition(source === button("reader-source") && preview === button("reader-preview"))
        precondition(source.state == .on && preview.state == .off)
        precondition(menuControls.menu().items.map { $0.state } == [.off, .on])
        source.performClick(nil)
        precondition(source.state == .on, "Clicking the active mode cannot deselect it")
        preview.performClick(nil)
        try update(preview: true)
        precondition(preview.state == .on && source.state == .off && wrap.state == .on)
    }
    try update(preview: true, enabled: false, extra: true)
    precondition(source === button("reader-source"), "Changing capabilities must retain surviving controls")
    let count = recorder.ids.count
    source.performClick(nil)
    precondition(recorder.ids.count == count, "Disabled actions cannot execute")
    let find = button("find-in-file")
    find.performClick(nil)
    precondition(find.state == .off && find.selection == nil)
    precondition(ReaderControls([ReaderControl("find-in-file", find)]).menu().items[0].state == .off)
    print("Reader action state: passed")
}
