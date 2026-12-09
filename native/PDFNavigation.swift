import Cocoa
import PDFKit

final class PDFNavigation: NSView, NSOutlineViewDataSource, NSOutlineViewDelegate {
    private enum Mode: Int { case contents, thumbnails }

    let button = ReaderActionButton(title: L("PDF Navigation"), target: nil, action: nil)
    private let reader: ReaderPDFView
    private let defaultReaderBackground: NSColor
    private let panel = NSBox()
    private let modeLabels = [L("Contents"), L("Thumbnails")]
    private let modes = NSSegmentedControl()
    private let outline = NSOutlineView()
    private let outlineScroll = NSScrollView()
    private let thumbnails = PDFThumbnailView()
    private var outlineRoot: PDFOutline?
    private var preferredMode: Mode = .contents
    private lazy var readingFullWidth = reader.trailingAnchor.constraint(equalTo: trailingAnchor)
    private lazy var readingBesidePanel = reader.trailingAnchor.constraint(equalTo: panel.leadingAnchor)

    init(reader: ReaderPDFView) {
        self.reader = reader
        defaultReaderBackground = reader.backgroundColor
        super.init(frame: .zero)
        updateReaderBackground()

        button.target = self
        button.action = #selector(toggle)
        button.selection = false
        // ReaderActionButton already draws selection. AppKit otherwise dims the
        // unselected symbol even when the button is enabled.
        (button.cell as? NSButtonCell)?.showsStateBy = []
        button.isEnabled = (reader.document?.pageCount ?? 0) > 0
        button.readerAction("pdf-navigation")
        reader.navigationButton = button

        panel.boxType = .custom
        panel.borderType = .noBorder
        panel.contentViewMargins = .zero
        panel.fillColor = .controlBackgroundColor
        panel.setAccessibilityLabel(L("PDF Navigation"))
        panel.isHidden = true
        addSubview(reader)
        addSubview(panel)
        reader.translatesAutoresizingMaskIntoConstraints = false
        panel.translatesAutoresizingMaskIntoConstraints = false
        let preferredWidth = panel.widthAnchor.constraint(equalTo: widthAnchor, multiplier: 0.35)
        preferredWidth.priority = NSLayoutConstraint.Priority(760)
        NSLayoutConstraint.activate([
            reader.leadingAnchor.constraint(equalTo: leadingAnchor),
            reader.topAnchor.constraint(equalTo: topAnchor),
            reader.bottomAnchor.constraint(equalTo: bottomAnchor),
            readingFullWidth,
            panel.topAnchor.constraint(equalTo: topAnchor),
            panel.bottomAnchor.constraint(equalTo: bottomAnchor),
            panel.trailingAnchor.constraint(equalTo: trailingAnchor),
            panel.widthAnchor.constraint(lessThanOrEqualToConstant: 256),
            preferredWidth,
        ])

        let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("pdf-contents"))
        outline.addTableColumn(column)
        outline.outlineTableColumn = column
        outline.columnAutoresizingStyle = .uniformColumnAutoresizingStyle
        outline.headerView = nil
        outline.rowHeight = 25
        outline.indentationPerLevel = 12
        outline.backgroundColor = .clear
        outline.dataSource = self
        outline.delegate = self
        outline.target = self
        outline.action = #selector(openSelectedEntry)
        outline.doubleAction = #selector(openSelectedEntry)
        outline.setAccessibilityLabel(L("Contents"))
        outlineScroll.documentView = outline
        outlineScroll.hasVerticalScroller = true
        outlineScroll.autohidesScrollers = true
        outlineScroll.drawsBackground = false

        thumbnails.maximumNumberOfColumns = 1
        thumbnails.thumbnailSize = NSSize(width: 104, height: 130)
        thumbnails.backgroundColor = .clear
        thumbnails.setAccessibilityLabel(L("Thumbnails"))

        modes.controlSize = .small
        modes.segmentDistribution = .fillEqually
        modes.segmentCount = modeLabels.count
        modes.trackingMode = .selectOne
        modes.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        for (index, label) in modeLabels.enumerated() {
            modes.setToolTip(label, forSegment: index)
        }
        modes.target = self
        modes.action = #selector(selectNavigationMode)
        let body = panel.contentView!
        let separator = NSBox()
        separator.boxType = .separator
        for view in [separator, modes, outlineScroll, thumbnails] {
            view.translatesAutoresizingMaskIntoConstraints = false
            body.addSubview(view)
        }
        NSLayoutConstraint.activate([
            separator.leadingAnchor.constraint(equalTo: body.leadingAnchor),
            separator.topAnchor.constraint(equalTo: body.topAnchor),
            separator.bottomAnchor.constraint(equalTo: body.bottomAnchor),
            modes.leadingAnchor.constraint(equalTo: body.leadingAnchor, constant: 8),
            modes.trailingAnchor.constraint(equalTo: body.trailingAnchor, constant: -8),
            modes.topAnchor.constraint(equalTo: body.topAnchor, constant: 10),
        ])
        for view in [outlineScroll, thumbnails] {
            NSLayoutConstraint.activate([
                view.leadingAnchor.constraint(equalTo: body.leadingAnchor, constant: 1),
                view.trailingAnchor.constraint(equalTo: body.trailingAnchor),
                view.topAnchor.constraint(equalTo: modes.bottomAnchor, constant: 6),
                // Keep the final row reachable above the floating reader toolbar.
                view.bottomAnchor.constraint(equalTo: body.bottomAnchor, constant: 52),
            ])
        }
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) is unsupported") }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        updateReaderBackground()
    }

    private func updateReaderBackground() {
        let appearances: [NSAppearance.Name] = [.aqua, .darkAqua, .accessibilityHighContrastAqua]
        let white = 250.0 / 255.0
        reader.backgroundColor = effectiveAppearance.bestMatch(from: appearances) == .aqua
            ? NSColor(srgbRed: white, green: white, blue: white, alpha: 1)
            : defaultReaderBackground
    }

    override func layout() {
        super.layout()
        let compact = panel.bounds.width < 185
        let symbols = ["list.bullet.indent", "square.stack"]
        for (index, label) in modeLabels.enumerated() {
            let title = compact ? "" : label
            guard modes.label(forSegment: index) != title || (compact && modes.image(forSegment: index) == nil) else { continue }
            modes.setLabel(title, forSegment: index)
            modes.setImage(compact ? NSImage(systemSymbolName: symbols[index], accessibilityDescription: label) : nil,
                           forSegment: index)
        }
    }

    @objc private func toggle() {
        setOpen(panel.isHidden)
    }

    private func setOpen(_ open: Bool) {
        guard open == panel.isHidden else { return }
        if !open, let focused = window?.firstResponder as? NSView, focused.isDescendant(of: panel) {
            window?.makeFirstResponder(reader)
        }
        let position = reader.currentDestination
        panel.isHidden = !open
        NSLayoutConstraint.deactivate([open ? readingFullWidth : readingBesidePanel])
        NSLayoutConstraint.activate([open ? readingBesidePanel : readingFullWidth])
        button.selection = open
        layoutSubtreeIfNeeded()
        if let position = position { reader.go(to: position) }
        if open {
            reloadDocument()
        } else {
            thumbnails.pdfView = nil
        }
    }

    func reloadDocument() {
        button.isEnabled = (reader.document?.pageCount ?? 0) > 0
        guard !panel.isHidden else { return }
        guard button.isEnabled else {
            setOpen(false)
            return
        }
        let root = reader.document?.outlineRoot
        if outlineRoot !== root {
            outlineRoot = root
            outline.reloadData()
        }
        thumbnails.pdfView = nil
        updateMode()
    }

    @objc private func selectNavigationMode() {
        guard let mode = Mode(rawValue: modes.selectedSegment) else { return }
        preferredMode = mode
        updateMode()
    }

    private func updateMode() {
        let hasContents = (outlineRoot?.numberOfChildren ?? 0) > 0
        let mode = hasContents ? preferredMode : .thumbnails
        modes.setEnabled(hasContents, forSegment: Mode.contents.rawValue)
        modes.selectedSegment = mode.rawValue
        outlineScroll.isHidden = mode != .contents
        thumbnails.isHidden = mode != .thumbnails
        thumbnails.pdfView = mode == .thumbnails ? reader : nil
        if mode == .thumbnails, let page = reader.currentPage, thumbnails.selectedPages?.first !== page {
            // PDFThumbnailView highlights the current page on page-change
            // notifications, including when it is attached mid-document.
            NotificationCenter.default.post(name: .PDFViewPageChanged, object: reader)
        }
    }

    func outlineView(_ outlineView: NSOutlineView, numberOfChildrenOfItem item: Any?) -> Int {
        ((item as? PDFOutline) ?? outlineRoot)?.numberOfChildren ?? 0
    }

    func outlineView(_ outlineView: NSOutlineView, child index: Int, ofItem item: Any?) -> Any {
        // AppKit asks for the indices reported by numberOfChildrenOfItem.
        ((item as? PDFOutline) ?? outlineRoot)?.child(at: index) ?? PDFOutline()
    }

    func outlineView(_ outlineView: NSOutlineView, isItemExpandable item: Any) -> Bool {
        ((item as? PDFOutline)?.numberOfChildren ?? 0) > 0
    }

    func outlineView(_ outlineView: NSOutlineView, viewFor tableColumn: NSTableColumn?, item: Any) -> NSView? {
        guard let item = item as? PDFOutline else { return nil }
        let title = item.label.flatMap { $0.isEmpty ? nil : $0 } ?? L("Untitled")
        let label = NSTextField(labelWithString: title)
        label.font = .systemFont(ofSize: NSFont.smallSystemFontSize)
        label.lineBreakMode = .byTruncatingTail
        label.toolTip = title
        return label
    }

    @objc private func openSelectedEntry() {
        guard outline.selectedRow >= 0, let item = outline.item(atRow: outline.selectedRow) as? PDFOutline,
              let destination = (item.action as? PDFActionGoTo)?.destination ?? item.destination,
              let page = destination.page, page.document === reader.document else { return }
        reader.go(to: destination)
    }
}
