import AppKit
import Darwin
import Foundation

/// Native AppKit GUI for the M177fw scanner.
///
/// Add and scan go through the `hp-m177` CLI (same functions the tests drive).
/// `HP_M177_BIN` overrides the binary path.
///
/// Headless:
///   HP-M177-Scan --exec add --host <printer-ip>
///   HP-M177-Scan --exec scan --source platen --color color --dpi 300 --format jpeg --output ~/Documents/scan.jpg
///   HP-M177-Scan --button-smoke --host 127.0.0.1:PORT --output /tmp/gui.jpg
///
/// `--appearance dark|light` forces the window appearance (for screenshots).

let productName = "HP Color LaserJet Pro MFP M177fw"
let appName = "HP Color LaserJet Pro MFP M177fw Scanner"

let args = CommandLine.arguments
if args.contains("--smoke") {
    exit(AppDelegate.smoke(args))
}

if let idx = args.firstIndex(of: "--exec"), args.index(after: idx) < args.endIndex {
    exit(AppDelegate.exec(Array(args[(idx + 1)...])))
}

let delegate = AppDelegate()
let app = NSApplication.shared
app.setActivationPolicy(.regular)
if let idx = args.firstIndex(of: "--appearance"), args.index(after: idx) < args.endIndex {
    app.appearance = NSAppearance(named: args[idx + 1] == "dark" ? .darkAqua : .aqua)
}
app.delegate = delegate
app.run()

/// Same drawing path as PreviewView, which the user can see. The window
/// content view's draw(_:) is not composited on layer-backed macOS.
func paintPrepare(_ v: NSView) {
    v.wantsLayer = true
    v.layerContentsRedrawPolicy = .onSetNeedsDisplay
    v.translatesAutoresizingMaskIntoConstraints = true
    v.autoresizingMask = []
}

/// Colors and symbols that follow light and dark appearance.
/// Preview resolution. The M177fw scans 75/150/300/600/1200 dpi over WSD;
/// 75 is the quickest and still sharper than the preview well.
enum Preview {
    /// Top-level `let`s in this script-style file start empty until their
    /// line runs; a static is initialised on first use.
    static let dpi = "75"
}

enum Theme {
    static func dynamic(light: NSColor, dark: NSColor) -> NSColor {
        NSColor(name: nil) { appearance in
            appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? dark : light
        }
    }

    /// Recessed surface behind the scanned page.
    static let well = dynamic(
        light: NSColor(white: 0, alpha: 0.055),
        dark: NSColor(white: 0, alpha: 0.30)
    )
    /// Raised surface for grouped settings and plain buttons.
    static let raised = dynamic(
        light: NSColor(white: 1, alpha: 1),
        dark: NSColor(white: 1, alpha: 0.09)
    )
    static let raisedPressed = dynamic(
        light: NSColor(white: 0.90, alpha: 1),
        dark: NSColor(white: 1, alpha: 0.18)
    )
    static let hairline = dynamic(
        light: NSColor(white: 0, alpha: 0.14),
        dark: NSColor(white: 1, alpha: 0.16)
    )
    static let hover = dynamic(
        light: NSColor(white: 0, alpha: 0.05),
        dark: NSColor(white: 1, alpha: 0.07)
    )

    /// SF Symbol tinted with one color. Returns nil when the symbol is missing.
    /// `glyph` colors the inner mark of a filled badge (the check in
    /// `checkmark.circle.fill`).
    static func symbol(
        _ name: String, size: CGFloat, weight: NSFont.Weight = .regular,
        color: NSColor, glyph: NSColor? = nil
    ) -> NSImage? {
        guard let base = NSImage(systemSymbolName: name, accessibilityDescription: nil) else { return nil }
        let palette = glyph.map { [$0, color] } ?? [color]
        let cfg = NSImage.SymbolConfiguration(pointSize: size, weight: weight)
            .applying(NSImage.SymbolConfiguration(paletteColors: palette))
        return base.withSymbolConfiguration(cfg)
    }

    @discardableResult
    static func drawSymbol(
        _ name: String, centeredAt c: NSPoint, size: CGFloat,
        weight: NSFont.Weight = .regular, color: NSColor, glyph: NSColor? = nil
    ) -> Bool {
        guard let img = symbol(name, size: size, weight: weight, color: color, glyph: glyph) else { return false }
        let s = img.size
        img.draw(
            in: NSRect(x: c.x - s.width / 2, y: c.y - s.height / 2, width: s.width, height: s.height),
            from: .zero, operation: .sourceOver, fraction: 1
        )
        return true
    }
}

final class ChromeButton: NSView {
    enum Kind { case accent, plain, link }
    var title: String
    var key: String
    var kind: Kind
    var enabled = true {
        didSet { if oldValue != enabled { needsDisplay = true } }
    }
    weak var owner: RootView?
    var pressed = false
    var hovering = false
    private var tracking: NSTrackingArea?

    init(title: String, key: String, kind: Kind = .accent) {
        self.title = title
        self.key = key
        self.kind = kind
        super.init(frame: .zero)
        paintPrepare(self)
    }

    required init?(coder: NSCoder) { fatalError() }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .button }
    override func accessibilityLabel() -> String? { title }
    override func isAccessibilityEnabled() -> Bool { enabled }
    override func accessibilityPerformPress() -> Bool {
        guard enabled else { return false }
        owner?.activate(key)
        return true
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let tracking { removeTrackingArea(tracking) }
        let t = NSTrackingArea(rect: bounds, options: [.mouseEnteredAndExited, .activeInKeyWindow], owner: self)
        addTrackingArea(t)
        tracking = t
    }

    override func mouseEntered(with event: NSEvent) {
        hovering = true
        needsDisplay = true
    }

    override func mouseExited(with event: NSEvent) {
        hovering = false
        needsDisplay = true
    }

    override func draw(_ dirtyRect: NSRect) {
        let radius: CGFloat = min(7, bounds.height / 2)
        let path = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: radius, yRadius: radius)
        var fg: NSColor
        var font = NSFont.systemFont(ofSize: 13, weight: .medium)
        switch kind {
        case .accent:
            let accent = NSColor.controlAccentColor
            var fill = accent
            if !enabled {
                fill = accent.withAlphaComponent(0.35)
            } else if pressed {
                fill = accent.blended(withFraction: 0.22, of: .black) ?? accent
            } else if hovering {
                fill = accent.blended(withFraction: 0.10, of: .white) ?? accent
            }
            fill.setFill()
            path.fill()
            fg = enabled ? .white : NSColor.white.withAlphaComponent(0.8)
            font = NSFont.systemFont(ofSize: 13, weight: .semibold)
        case .plain:
            (pressed && enabled ? Theme.raisedPressed : Theme.raised).setFill()
            path.fill()
            if hovering && enabled && !pressed {
                Theme.hover.setFill()
                path.fill()
            }
            Theme.hairline.setStroke()
            path.lineWidth = 1
            path.stroke()
            fg = enabled ? .labelColor : .tertiaryLabelColor
        case .link:
            if hovering && enabled {
                Theme.hover.setFill()
                path.fill()
            }
            fg = enabled ? .controlAccentColor : .tertiaryLabelColor
            font = NSFont.systemFont(ofSize: 12, weight: .regular)
        }
        let paragraph = NSMutableParagraphStyle()
        paragraph.lineBreakMode = .byTruncatingTail
        let attrs: [NSAttributedString.Key: Any] = [
            .foregroundColor: fg,
            .font: font,
            .paragraphStyle: paragraph,
        ]
        let size = title.size(withAttributes: attrs)
        let w = min(ceil(size.width), bounds.width - 8)
        title.draw(
            in: NSRect(x: (bounds.width - w) / 2, y: (bounds.height - size.height) / 2 + 0.5, width: w, height: size.height),
            withAttributes: attrs
        )
    }

    override func mouseDown(with event: NSEvent) {
        guard enabled else { return }
        pressed = true
        needsDisplay = true
    }

    override func mouseUp(with event: NSEvent) {
        let inside = bounds.contains(convert(event.locationInWindow, from: nil))
        let wasPressed = pressed
        pressed = false
        needsDisplay = true
        if inside && wasPressed && enabled { owner?.activate(key) }
    }
}

final class ChromeLabel: NSView {
    enum Style { case caption, hint }
    var text: String
    var style: Style

    init(_ text: String, style: Style) {
        self.text = text
        self.style = style
        super.init(frame: .zero)
        paintPrepare(self)
    }

    required init?(coder: NSCoder) { fatalError() }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func draw(_ dirtyRect: NSRect) {
        let paragraph = NSMutableParagraphStyle()
        paragraph.lineBreakMode = .byWordWrapping
        var attrs: [NSAttributedString.Key: Any] = [.paragraphStyle: paragraph]
        var shown = text
        switch style {
        case .caption:
            shown = text.uppercased()
            attrs[.font] = NSFont.systemFont(ofSize: 11, weight: .semibold)
            attrs[.foregroundColor] = NSColor.secondaryLabelColor
            attrs[.kern] = 0.5
        case .hint:
            attrs[.font] = NSFont.systemFont(ofSize: 11)
            attrs[.foregroundColor] = NSColor.secondaryLabelColor
        }
        shown.draw(with: bounds, options: [.usesLineFragmentOrigin], attributes: attrs)
    }
}

/// Rounded surface behind the grouped settings rows.
final class ChromeCard: NSView {
    init() {
        super.init(frame: .zero)
        paintPrepare(self)
    }

    required init?(coder: NSCoder) { fatalError() }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func draw(_ dirtyRect: NSRect) {
        let path = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: 9, yRadius: 9)
        Theme.raised.setFill()
        path.fill()
        Theme.hairline.setStroke()
        path.lineWidth = 1
        path.stroke()
    }
}

/// One settings row: caption on the left, current value on the right. A click
/// opens a real dropdown menu.
final class ChromeCycle: NSView {
    var caption: String
    var key: String
    var value: String
    var showsSeparator = true
    var enabled = true {
        didSet { if oldValue != enabled { needsDisplay = true } }
    }
    weak var owner: RootView?
    var hovering = false
    private var tracking: NSTrackingArea?

    init(caption: String, key: String, value: String) {
        self.caption = caption
        self.key = key
        self.value = value
        super.init(frame: .zero)
        paintPrepare(self)
    }

    required init?(coder: NSCoder) { fatalError() }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .popUpButton }
    override func accessibilityLabel() -> String? { caption }
    override func accessibilityValue() -> Any? { value }
    override func accessibilityPerformPress() -> Bool {
        guard enabled else { return false }
        owner?.showDropdown(self)
        return true
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let tracking { removeTrackingArea(tracking) }
        let t = NSTrackingArea(rect: bounds, options: [.mouseEnteredAndExited, .activeInKeyWindow], owner: self)
        addTrackingArea(t)
        tracking = t
    }

    override func mouseEntered(with event: NSEvent) {
        hovering = true
        needsDisplay = true
    }

    override func mouseExited(with event: NSEvent) {
        hovering = false
        needsDisplay = true
    }

    override func draw(_ dirtyRect: NSRect) {
        if hovering && enabled {
            Theme.hover.setFill()
            NSBezierPath(roundedRect: bounds.insetBy(dx: 4, dy: 3), xRadius: 6, yRadius: 6).fill()
        }
        if showsSeparator {
            Theme.hairline.setFill()
            NSRect(x: 12, y: 0, width: bounds.width - 13, height: 1).fill()
        }
        let capAttrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 13),
            .foregroundColor: enabled ? NSColor.labelColor : NSColor.tertiaryLabelColor,
        ]
        let valAttrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 13),
            .foregroundColor: enabled ? NSColor.secondaryLabelColor : NSColor.tertiaryLabelColor,
        ]
        let capSize = caption.size(withAttributes: capAttrs)
        caption.draw(at: NSPoint(x: 12, y: (bounds.height - capSize.height) / 2), withAttributes: capAttrs)
        let chevronX = bounds.width - 17
        let drewChevron = Theme.drawSymbol(
            "chevron.up.chevron.down",
            centeredAt: NSPoint(x: chevronX, y: bounds.height / 2),
            size: 10, weight: .semibold,
            color: enabled ? .secondaryLabelColor : .tertiaryLabelColor
        )
        if !drewChevron {
            "▾".draw(at: NSPoint(x: chevronX - 4, y: (bounds.height - capSize.height) / 2), withAttributes: valAttrs)
        }
        let valSize = value.size(withAttributes: valAttrs)
        value.draw(
            at: NSPoint(x: chevronX - 10 - valSize.width, y: (bounds.height - valSize.height) / 2),
            withAttributes: valAttrs
        )
    }

    override func mouseUp(with event: NSEvent) {
        guard enabled, bounds.contains(convert(event.locationInWindow, from: nil)) else { return }
        owner?.showDropdown(self)
    }
}

/// Scanner identity at the top left of the window.
final class HeaderView: NSView {
    var title = productName
    var subtitle = ""

    init() {
        super.init(frame: .zero)
        paintPrepare(self)
    }

    required init?(coder: NSCoder) { fatalError() }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func draw(_ dirtyRect: NSRect) {
        let tile = NSRect(x: 0, y: (bounds.height - 34) / 2, width: 34, height: 34)
        NSColor.controlAccentColor.withAlphaComponent(0.14).setFill()
        NSBezierPath(roundedRect: tile, xRadius: 8, yRadius: 8).fill()
        Theme.drawSymbol(
            "scanner", centeredAt: NSPoint(x: tile.midX, y: tile.midY),
            size: 17, weight: .medium, color: .controlAccentColor
        )
        let paragraph = NSMutableParagraphStyle()
        paragraph.lineBreakMode = .byTruncatingTail
        let titleAttrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 14, weight: .semibold),
            .foregroundColor: NSColor.labelColor,
            .paragraphStyle: paragraph,
        ]
        let subAttrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 11),
            .foregroundColor: NSColor.secondaryLabelColor,
            .paragraphStyle: paragraph,
        ]
        let x = tile.maxX + 10
        let w = max(bounds.width - x, 10)
        title.draw(in: NSRect(x: x, y: bounds.midY - 1, width: w, height: 18), withAttributes: titleAttrs)
        subtitle.draw(in: NSRect(x: x, y: bounds.midY - 16, width: w, height: 14), withAttributes: subAttrs)
    }
}

/// Live status under the preview: icon or spinner, one plain sentence, an
/// optional detail line, and a progress bar while a command runs.
final class StatusView: NSView {
    enum Kind { case info, busy, success, error }
    var kind: Kind = .info
    var text = ""
    var detail = ""
    /// 0...1 while the phase has an estimate; nil draws an indeterminate bar.
    var progress: Double?
    var blinkPhase: CGFloat = 0
    var trailingInset: CGFloat = 0

    init() {
        super.init(frame: .zero)
        paintPrepare(self)
    }

    required init?(coder: NSCoder) { fatalError() }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .staticText }
    override func accessibilityValue() -> Any? { detail.isEmpty ? text : "\(text) \(detail)" }

    override func draw(_ dirtyRect: NSRect) {
        let barH: CGFloat = 4
        let body = NSRect(x: 0, y: 0, width: bounds.width, height: bounds.height - barH - 6)
        if kind == .busy {
            let track = NSRect(x: 0, y: bounds.height - barH, width: bounds.width, height: barH)
            let trackPath = NSBezierPath(roundedRect: track, xRadius: barH / 2, yRadius: barH / 2)
            Theme.hairline.setFill()
            trackPath.fill()
            NSGraphicsContext.saveGraphicsState()
            trackPath.addClip()
            NSColor.controlAccentColor.setFill()
            if let p = progress {
                let w = max(track.width * CGFloat(min(max(p, 0), 1)), barH)
                NSBezierPath(
                    roundedRect: NSRect(x: 0, y: track.minY, width: w, height: barH),
                    xRadius: barH / 2, yRadius: barH / 2
                ).fill()
                // A soft highlight travels along the filled part so a slow
                // phase still looks alive.
                let glowW: CGFloat = 70
                let travel = (blinkPhase / 7).truncatingRemainder(dividingBy: 1)
                let gx = -glowW + (w + glowW) * travel
                NSGradient(colors: [
                    NSColor.white.withAlphaComponent(0),
                    NSColor.white.withAlphaComponent(0.5),
                    NSColor.white.withAlphaComponent(0),
                ])?.draw(in: NSRect(x: gx, y: track.minY, width: glowW, height: barH), angle: 0)
            } else {
                let segW = track.width * 0.28
                let travel = (blinkPhase / 8).truncatingRemainder(dividingBy: 1)
                let x = -segW + (track.width + segW) * travel
                NSBezierPath(
                    roundedRect: NSRect(x: x, y: track.minY, width: segW, height: barH),
                    xRadius: barH / 2, yRadius: barH / 2
                ).fill()
            }
            NSGraphicsContext.restoreGraphicsState()
        }

        let iconC = NSPoint(x: 10, y: body.midY)
        switch kind {
        case .busy:
            let spin = NSBezierPath()
            let start = -blinkPhase * 180 / .pi * 1.2
            spin.appendArc(withCenter: iconC, radius: 7, startAngle: start, endAngle: start + 270)
            spin.lineWidth = 2
            spin.lineCapStyle = .round
            NSColor.controlAccentColor.setStroke()
            spin.stroke()
        case .success:
            Theme.drawSymbol("checkmark.circle.fill", centeredAt: iconC, size: 16, weight: .medium, color: .systemGreen, glyph: .white)
        case .error:
            Theme.drawSymbol("exclamationmark.triangle.fill", centeredAt: iconC, size: 15, weight: .medium, color: .systemRed, glyph: .white)
        case .info:
            Theme.drawSymbol("info.circle", centeredAt: iconC, size: 15, weight: .regular, color: .secondaryLabelColor)
        }

        let paragraph = NSMutableParagraphStyle()
        paragraph.lineBreakMode = .byTruncatingTail
        var titleColor: NSColor = kind == .error ? .systemRed : .labelColor
        if kind == .busy {
            // Waiting status pulses until the command returns.
            let a = 0.6 + 0.4 * CGFloat((sin(Double(blinkPhase)) + 1) / 2)
            titleColor = titleColor.withAlphaComponent(a)
        }
        let titleAttrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 13, weight: .medium),
            .foregroundColor: titleColor,
            .paragraphStyle: paragraph,
        ]
        let detailAttrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.monospacedDigitSystemFont(ofSize: 11, weight: .regular),
            .foregroundColor: NSColor.secondaryLabelColor,
            .paragraphStyle: paragraph,
        ]
        let x: CGFloat = 28
        let w = max(bounds.width - x - trailingInset, 20)
        if detail.isEmpty {
            text.draw(in: NSRect(x: x, y: body.midY - 9, width: w, height: 18), withAttributes: titleAttrs)
        } else {
            text.draw(in: NSRect(x: x, y: body.midY - 1, width: w, height: 18), withAttributes: titleAttrs)
            detail.draw(in: NSRect(x: x, y: body.midY - 16, width: w, height: 14), withAttributes: detailAttrs)
        }
    }
}

/// Choices behind the settings dropdowns: CLI value, short label for the
/// row, and the longer menu title.
struct ScanOption {
    let value: String
    let short: String
    let menu: String

    static let all: [String: [ScanOption]] = [
        "source": [
            ScanOption(value: "platen", short: "Flatbed", menu: "Flatbed"),
            ScanOption(value: "adf", short: "Document Feeder", menu: "Document Feeder"),
        ],
        "color": [
            ScanOption(value: "color", short: "Color", menu: "Color"),
            ScanOption(value: "gray", short: "Grayscale", menu: "Grayscale"),
            ScanOption(value: "lineart", short: "Black & White", menu: "Black & White"),
        ],
        "dpi": [
            ScanOption(value: "150", short: "150 dpi", menu: "150 dpi — draft, about 10 s"),
            ScanOption(value: "300", short: "300 dpi", menu: "300 dpi — documents, about 10 s"),
            ScanOption(value: "600", short: "600 dpi", menu: "600 dpi — finest detail, about 40 s"),
        ],
        "format": [
            ScanOption(value: "jpeg", short: "JPEG", menu: "JPEG"),
            ScanOption(value: "pdf", short: "PDF", menu: "PDF"),
            ScanOption(value: "tiff", short: "TIFF", menu: "TIFF"),
        ],
    ]

    static func short(_ key: String, _ value: String) -> String {
        all[key]?.first { $0.value == value }?.short ?? value
    }
}

final class RootView: NSView {
    weak var app: AppDelegate!
    var frames: [String: NSRect] = [:]
    var chrome: [String: NSView] = [:]

    override var isOpaque: Bool { true }
    override var wantsUpdateLayer: Bool { true }

    override func updateLayer() {
        layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor
    }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        needsDisplay = true
        for v in subviews { v.needsDisplay = true }
    }

    override func layout() {
        super.layout()
        layoutChrome()
    }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(nil)
    }

    func layoutChrome() {
        let b = bounds
        guard b.width > 80, b.height > 80, app != nil else { return }
        let pad: CGFloat = 20
        let logH: CGFloat = app.logVisible ? 120 : 0
        let bottom: CGFloat = app.logVisible ? 16 + logH + 14 : 16

        // Top action bar: scanner identity on the left, actions on the right
        // with the primary Scan button last.
        let barH: CGFloat = 34
        let topY = b.height - 12 - barH
        let scanW: CGFloat = 132
        let secW: CGFloat = 92
        let gap: CGFloat = 10
        let scanX = b.width - pad - scanW
        frames["scan"] = NSRect(x: scanX, y: topY, width: scanW, height: barH)
        frames["scanAll"] = NSRect(x: scanX - gap - secW, y: topY, width: secW, height: barH)
        frames["preview"] = NSRect(x: scanX - 2 * (gap + secW), y: topY, width: secW, height: barH)
        frames["header"] = NSRect(
            x: pad, y: topY - 3,
            width: max(scanX - 2 * (gap + secW) - pad - 16, 120), height: barH + 6
        )

        // Settings column.
        let colX = pad
        let colW: CGFloat = 280
        var y = topY - 22
        func row(_ key: String, _ height: CGFloat, gapAfter: CGFloat = 8) {
            y -= height
            frames[key] = NSRect(x: colX, y: y, width: colW, height: height)
            y -= gapAfter
        }
        row("scannerHead", 14, gapAfter: 6)
        row("hostField", 24, gapAfter: 8)
        y -= 28
        let half = (colW - 8) / 2
        frames["add"] = NSRect(x: colX, y: y, width: half, height: 28)
        frames["discover"] = NSRect(x: colX + half + 8, y: y, width: half, height: 28)
        y -= 8
        row("addToMacOS", 28, gapAfter: 22)
        row("settingsHead", 14, gapAfter: 6)
        let cardTop = y
        row("source", 36, gapAfter: 0)
        row("color", 36, gapAfter: 0)
        row("dpi", 36, gapAfter: 0)
        row("format", 36, gapAfter: 8)
        frames["settingsCard"] = NSRect(x: colX, y: cardTop - 144, width: colW, height: 144)
        row("dpiHint", 28, gapAfter: 18)
        row("saveHead", 14, gapAfter: 6)
        row("outputField", 24, gapAfter: 0)
        frames["logToggle"] = NSRect(x: colX - 6, y: bottom - 2, width: 76, height: 22)

        // Preview with the live status directly underneath.
        let px = colX + colW + 24
        let pw = max(b.width - px - pad, 200)
        let statusH: CGFloat = 50
        frames["status"] = NSRect(x: px, y: bottom, width: pw, height: statusH)
        let previewY = bottom + statusH + 8
        let previewTop = topY - 14
        app.preview.frame = NSRect(x: px, y: previewY, width: pw, height: max(previewTop - previewY, 200))
        app.sweep.frame = app.preview.frame

        placeView("header") { HeaderView() }
        placeButton("preview", "Preview", kind: .plain)
        placeButton("scanAll", "Scan All", kind: .plain)
        placeButton("scan", "Scan")
        placeLabel("scannerHead", "Scanner", style: .caption)
        placeButton("add", "Add Scanner", kind: .plain)
        placeButton("discover", "Discover", kind: .plain)
        placeButton("addToMacOS", "Add Scanner to macOS", kind: .plain)
        placeLabel("settingsHead", "Settings", style: .caption)
        placeView("settingsCard") { ChromeCard() }
        placeCycle("source", "Source", app.source)
        placeCycle("color", "Color", app.color)
        placeCycle("dpi", "Resolution", app.dpi)
        placeCycle("format", "Format", app.format, separator: false)
        placeLabel("dpiHint", app.resolutionHint(), style: .hint)
        placeLabel("saveHead", "Save As", style: .caption)
        placeButton("logToggle", app.logVisible ? "Hide Log" : "Show Log", kind: .link)
        placeView("status") { StatusView() }
        placeButton("cancel", "Cancel", kind: .plain)
        placeButton("reveal", "Show in Finder", kind: .plain)
        placeButton("open", "Open", kind: .plain)
        placeButton("statusLog", "Show Log", kind: .plain)

        app.hostField.frame = frames["hostField"] ?? .zero
        app.outputField.frame = frames["outputField"] ?? .zero
        app.scroll.isHidden = !app.logVisible
        if app.logVisible {
            app.scroll.frame = NSRect(x: pad, y: 16, width: b.width - 2 * pad, height: logH)
        }
        refresh()
    }

    func placeView(_ key: String, _ make: () -> NSView) {
        let v: NSView
        if let existing = chrome[key] {
            v = existing
        } else {
            v = make()
            addSubview(v)
            chrome[key] = v
        }
        v.frame = frames[key] ?? .zero
        v.needsDisplay = true
    }

    func placeButton(_ key: String, _ title: String, kind: ChromeButton.Kind = .accent) {
        let v: ChromeButton
        if let existing = chrome[key] as? ChromeButton {
            v = existing
            v.title = title
            v.kind = kind
        } else {
            v = ChromeButton(title: title, key: key, kind: kind)
            v.owner = self
            addSubview(v)
            chrome[key] = v
        }
        v.frame = frames[key] ?? .zero
        v.needsDisplay = true
    }

    func placeLabel(_ key: String, _ text: String, style: ChromeLabel.Style) {
        let v: ChromeLabel
        if let existing = chrome[key] as? ChromeLabel {
            v = existing
            v.text = text
            v.style = style
        } else {
            v = ChromeLabel(text, style: style)
            addSubview(v)
            chrome[key] = v
        }
        v.frame = frames[key] ?? .zero
        v.needsDisplay = true
    }

    func placeCycle(_ key: String, _ caption: String, _ value: String, separator: Bool = true) {
        let v: ChromeCycle
        if let existing = chrome[key] as? ChromeCycle {
            v = existing
        } else {
            v = ChromeCycle(caption: caption, key: key, value: ScanOption.short(key, value))
            v.owner = self
            addSubview(v)
            chrome[key] = v
        }
        v.showsSeparator = separator
        v.frame = frames[key] ?? .zero
        v.needsDisplay = true
    }

    /// Push the app state into every custom-drawn control.
    func refresh() {
        guard let app else { return }
        if let header = chrome["header"] as? HeaderView {
            header.subtitle = app.headerSubtitle()
            header.needsDisplay = true
        }
        for (key, value) in [("source", app.source), ("color", app.color), ("dpi", app.dpi), ("format", app.format)] {
            if let c = chrome[key] as? ChromeCycle {
                c.value = ScanOption.short(key, value)
                c.enabled = !app.busy
                c.needsDisplay = true
            }
        }
        if let hint = chrome["dpiHint"] as? ChromeLabel {
            hint.text = app.resolutionHint()
            hint.needsDisplay = true
        }
        for key in ["discover", "add", "preview", "scanAll", "scan", "addToMacOS"] {
            if let button = chrome[key] as? ChromeButton {
                button.enabled = !app.busy
                button.needsDisplay = true
            }
        }
        if let scan = chrome["scan"] as? ChromeButton {
            scan.title = app.regionThousandths() != nil ? "Scan Selection" : "Scan"
        }
        if let log = chrome["logToggle"] as? ChromeButton {
            log.title = app.logVisible ? "Hide Log" : "Show Log"
            log.needsDisplay = true
        }
        layoutStatusActions()
        app.pushStatus()
    }

    /// Cancel shows only while a command runs; Show in Finder / Open only
    /// after a scan was saved; Show Log only next to an error.
    func layoutStatusActions() {
        guard let app, let bar = frames["status"] else { return }
        var visible: [(String, CGFloat)] = []
        if app.busy {
            if app.canCancel { visible = [("cancel", 84)] }
        } else if app.lastSavedPath != nil {
            visible = [("open", 68), ("reveal", 122)]
        } else if app.statusIsError && !app.logVisible {
            visible = [("statusLog", 92)]
        }
        let h: CGFloat = 28
        let bodyH = bar.height - 10
        var x = bar.maxX
        var used: CGFloat = 0
        for key in ["cancel", "open", "reveal", "statusLog"] {
            guard let button = chrome[key] as? ChromeButton else { continue }
            if let (_, w) = visible.first(where: { $0.0 == key }) {
                x -= w
                button.frame = NSRect(x: x, y: bar.minY + (bodyH - h) / 2, width: w, height: h)
                button.isHidden = false
                button.enabled = true
                x -= 8
                used += w + 8
            } else {
                button.isHidden = true
                button.pressed = false
                button.hovering = false
            }
            button.needsDisplay = true
        }
        (chrome["status"] as? StatusView)?.trailingInset = used > 0 ? used + 8 : 0
    }

    func showDropdown(_ cycle: ChromeCycle) {
        guard let options = ScanOption.all[cycle.key] else { return }
        let current = app.value(forSetting: cycle.key)
        let menu = NSMenu()
        menu.autoenablesItems = false
        for opt in options {
            let item = NSMenuItem(title: opt.menu, action: #selector(AppDelegate.chooseCycle(_:)), keyEquivalent: "")
            item.target = app
            item.representedObject = "\(cycle.key)=\(opt.value)"
            item.state = current == opt.value ? .on : .off
            menu.addItem(item)
        }
        let x = max(cycle.bounds.width - menu.size.width - 4, 0)
        menu.popUp(positioning: nil, at: NSPoint(x: x, y: 0), in: cycle)
    }

    func activate(_ key: String) {
        guard let app else { return }
        switch key {
        case "discover": app.discoverLan()
        case "add": app.addScanner()
        case "preview": app.runPreview()
        case "scanAll": app.runScanAll()
        case "scan": app.runScan()
        case "addToMacOS": app.addToMacOS()
        case "addPrinter": app.addPrinter()
        case "cancel": app.cancelScan()
        case "reveal": app.revealLastScan()
        case "open": app.openLastScan()
        case "logToggle", "statusLog":
            app.toggleLog()
        default: break
        }
        refresh()
    }
}

final class PreviewView: NSView {
    var image: NSImage? {
        didSet {
            displayImage = PreviewView.screenSized(image)
            needsDisplay = true
            display()
        }
    }
    /// Headline of the empty state.
    var message: String = "Place your document on the glass" {
        didSet {
            needsDisplay = true
            display()
        }
    }
    /// Second line of the empty state.
    var detail: String = "" {
        didSet { needsDisplay = true }
    }
    var selection: NSRect? {
        didSet {
            needsDisplay = true
            if oldValue != selection { onSelectionChange?() }
        }
    }
    /// True while the image shows the whole glass, so a dragged rectangle
    /// maps onto the scan area.
    var selectable = false
    var onSelectionChange: (() -> Void)?
    var dragStart: NSPoint?
    var emptyArt: NSImage?
    var waiting = false
    var blinkPhase: CGFloat = 0
    private var displayImage: NSImage?

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = false
        translatesAutoresizingMaskIntoConstraints = true
        autoresizingMask = []
        emptyArt = PreviewView.loadEmptyArt()
    }

    required init?(coder: NSCoder) { fatalError() }
    override var isFlipped: Bool { false }
    override var acceptsFirstResponder: Bool { true }

    /// A 600 dpi page is tens of megapixels; draw a screen-sized copy so
    /// redraws while dragging a selection stay smooth.
    static func screenSized(_ image: NSImage?) -> NSImage? {
        guard let image, let rep = image.representations.first as? NSBitmapImageRep else { return image }
        let pw = CGFloat(rep.pixelsWide)
        let ph = CGFloat(rep.pixelsHigh)
        let maxSide: CGFloat = 2400
        guard max(pw, ph) > maxSide else { return image }
        let scale = maxSide / max(pw, ph)
        let tw = Int(pw * scale)
        let th = Int(ph * scale)
        guard tw > 0, th > 0, let small = NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: tw, pixelsHigh: th,
            bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
            colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0
        ), let gc = NSGraphicsContext(bitmapImageRep: small) else { return image }
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = gc
        gc.imageInterpolation = .high
        image.draw(in: NSRect(x: 0, y: 0, width: tw, height: th), from: .zero, operation: .copy, fraction: 1)
        NSGraphicsContext.restoreGraphicsState()
        let out = NSImage(size: NSSize(width: tw, height: th))
        out.addRepresentation(small)
        return out
    }

    func fittedImageRect() -> NSRect {
        guard let image = image, image.size.width > 0, image.size.height > 0 else {
            return .zero
        }
        let bounds = self.bounds.insetBy(dx: 28, dy: 28)
        let sx = bounds.width / image.size.width
        let sy = bounds.height / image.size.height
        let scale = min(sx, sy)
        let w = image.size.width * scale
        let h = image.size.height * scale
        return NSRect(
            x: (bounds.midX - w / 2).rounded(),
            y: (bounds.midY - h / 2).rounded(),
            width: w.rounded(),
            height: h.rounded()
        )
    }

    func artRect() -> NSRect {
        let side = min(max(min(bounds.width, bounds.height) * 0.36, 110), 210)
        return NSRect(x: bounds.midX - side / 2, y: bounds.midY - side / 2 + 34, width: side, height: side)
    }

    /// Area the scan-head animation travels over.
    func contentRect() -> NSRect {
        image != nil ? fittedImageRect() : artRect()
    }

    func imagePoint(from viewPoint: NSPoint) -> NSPoint? {
        guard let image = image else { return nil }
        let r = fittedImageRect()
        if r.width <= 0 || r.height <= 0 || !r.contains(viewPoint) { return nil }
        let x = (viewPoint.x - r.minX) / r.width * image.size.width
        let y = (viewPoint.y - r.minY) / r.height * image.size.height
        return NSPoint(x: x, y: y)
    }

    override func draw(_ dirtyRect: NSRect) {
        NSColor.windowBackgroundColor.setFill()
        dirtyRect.fill()
        let well = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: 12, yRadius: 12)
        Theme.well.setFill()
        well.fill()
        Theme.hairline.setStroke()
        well.lineWidth = 1
        well.stroke()
        if let image = image {
            let r = fittedImageRect()
            // The page lies on the well like a sheet of paper.
            NSGraphicsContext.saveGraphicsState()
            let shadow = NSShadow()
            shadow.shadowColor = NSColor.black.withAlphaComponent(0.28)
            shadow.shadowBlurRadius = 14
            shadow.shadowOffset = NSSize(width: 0, height: -4)
            shadow.set()
            NSColor.white.setFill()
            r.fill()
            NSGraphicsContext.restoreGraphicsState()
            (displayImage ?? image).draw(in: r, from: .zero, operation: .sourceOver, fraction: 1)
            NSColor.black.withAlphaComponent(0.12).setStroke()
            let edge = NSBezierPath(rect: r.insetBy(dx: 0.5, dy: 0.5))
            edge.lineWidth = 1
            edge.stroke()
            if let sel = selection {
                let sx = r.width / image.size.width
                let sy = r.height / image.size.height
                let vr = NSRect(
                    x: r.minX + sel.minX * sx,
                    y: r.minY + sel.minY * sy,
                    width: sel.width * sx,
                    height: sel.height * sy
                )
                // Dim what will be left out; the selection stays bright.
                let dim = NSBezierPath(rect: r)
                dim.appendRect(vr)
                dim.windingRule = .evenOdd
                NSColor.black.withAlphaComponent(0.42).setFill()
                dim.fill()
                NSColor.controlAccentColor.setStroke()
                let p = NSBezierPath(rect: vr)
                p.lineWidth = 2
                p.stroke()
                drawSelectionSize(sel, image: image, near: vr, within: r)
            }
        } else {
            let tile = artRect()
            if let art = emptyArt, art.size.width > 1, art.size.height > 1 {
                NSGraphicsContext.saveGraphicsState()
                NSBezierPath(roundedRect: tile, xRadius: tile.width * 0.14, yRadius: tile.width * 0.14).addClip()
                art.draw(in: tile, from: .zero, operation: .sourceOver, fraction: 1)
                NSGraphicsContext.restoreGraphicsState()
            } else {
                Theme.drawSymbol(
                    "scanner", centeredAt: NSPoint(x: tile.midX, y: tile.midY),
                    size: 64, weight: .light, color: .tertiaryLabelColor
                )
            }
            let paragraph = NSMutableParagraphStyle()
            paragraph.alignment = .center
            paragraph.lineBreakMode = .byWordWrapping
            let headAttrs: [NSAttributedString.Key: Any] = [
                .foregroundColor: NSColor.labelColor,
                .font: NSFont.systemFont(ofSize: 17, weight: .semibold),
                .paragraphStyle: paragraph,
            ]
            let subAttrs: [NSAttributedString.Key: Any] = [
                .foregroundColor: NSColor.secondaryLabelColor,
                .font: NSFont.systemFont(ofSize: 13),
                .paragraphStyle: paragraph,
            ]
            let textW = min(bounds.width - 48, 440)
            let textX = bounds.midX - textW / 2
            message.draw(
                with: NSRect(x: textX, y: tile.minY - 22 - 24, width: textW, height: 24),
                options: [.usesLineFragmentOrigin], attributes: headAttrs
            )
            detail.draw(
                with: NSRect(x: textX, y: tile.minY - 22 - 24 - 6 - 36, width: textW, height: 36),
                options: [.usesLineFragmentOrigin], attributes: subAttrs
            )
        }
    }

    /// Small "148 × 210 mm" tag under the selection (the glass is
    /// 8.5 × 11.69 inches).
    func drawSelectionSize(_ sel: NSRect, image: NSImage, near vr: NSRect, within r: NSRect) {
        let wmm = sel.width / image.size.width * 8.5 * 25.4
        let hmm = sel.height / image.size.height * 11.69 * 25.4
        let label = "\(Int(wmm.rounded())) × \(Int(hmm.rounded())) mm"
        let attrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.monospacedDigitSystemFont(ofSize: 11, weight: .medium),
            .foregroundColor: NSColor.white,
        ]
        let size = label.size(withAttributes: attrs)
        let w = size.width + 12
        let h = size.height + 4
        var x = vr.maxX - w
        var y = vr.minY - h - 6
        if y < r.minY + 2 { y = vr.minY + 6 }
        x = min(max(x, r.minX + 2), r.maxX - w - 2)
        let pill = NSRect(x: x, y: y, width: w, height: h)
        NSColor.black.withAlphaComponent(0.7).setFill()
        NSBezierPath(roundedRect: pill, xRadius: h / 2, yRadius: h / 2).fill()
        label.draw(at: NSPoint(x: pill.minX + 6, y: pill.minY + 2), withAttributes: attrs)
    }

    static func loadEmptyArt() -> NSImage? {
        var paths: [String] = []
        if let r = Bundle.main.resourcePath {
            paths.append(r + "/EmptyPreview.png")
        }
        let here = Bundle.main.bundlePath
        paths.append(here + "/Contents/Resources/EmptyPreview.png")
        paths.append((here as NSString).deletingLastPathComponent + "/gui/EmptyPreview.png")
        paths.append((here as NSString).deletingLastPathComponent + "/EmptyPreview.png")
        paths.append(FileManager.default.currentDirectoryPath + "/gui/EmptyPreview.png")
        paths.append(NSHomeDirectory() + "/Applications/\(appName).app/Contents/Resources/EmptyPreview.png")
        for p in paths {
            if let img = NSImage(contentsOfFile: p), img.size.width > 16 {
                img.isTemplate = false
                return img
            }
        }
        return nil
    }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(nil)
        let p = convert(event.locationInWindow, from: nil)
        dragStart = selectable ? imagePoint(from: p) : nil
        selection = nil
    }

    override func mouseDragged(with event: NSEvent) {
        guard let start = dragStart, let image = image else { return }
        // Clamp to the page so a drag that leaves the image still ends at
        // its edge.
        let r = fittedImageRect()
        var p = convert(event.locationInWindow, from: nil)
        p.x = min(max(p.x, r.minX), r.maxX - 0.01)
        p.y = min(max(p.y, r.minY), r.maxY - 0.01)
        guard r.width > 0, r.height > 0 else { return }
        let cur = NSPoint(
            x: (p.x - r.minX) / r.width * image.size.width,
            y: (p.y - r.minY) / r.height * image.size.height
        )
        selection = NSRect(
            x: min(start.x, cur.x),
            y: min(start.y, cur.y),
            width: abs(cur.x - start.x),
            height: abs(cur.y - start.y)
        )
    }
}

/// Scan-head light that travels down the page while the scanner reports the
/// `scanning` phase. Its own small view, so the page underneath is not
/// redrawn on every animation frame.
final class SweepView: NSView {
    var target: NSRect = .zero
    var fraction: CGFloat? {
        didSet { if oldValue != fraction { needsDisplay = true } }
    }

    init() {
        super.init(frame: .zero)
        paintPrepare(self)
    }

    required init?(coder: NSCoder) { fatalError() }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func draw(_ dirtyRect: NSRect) {
        guard let f = fraction, target.width > 8, target.height > 8 else { return }
        let y = target.maxY - target.height * min(max(f, 0), 1)
        NSGraphicsContext.saveGraphicsState()
        NSBezierPath(rect: target).addClip()
        let accent = NSColor.controlAccentColor
        let trail: CGFloat = 46
        NSGradient(colors: [accent.withAlphaComponent(0.30), accent.withAlphaComponent(0)])?
            .draw(in: NSRect(x: target.minX, y: y, width: target.width, height: trail), angle: 90)
        accent.setFill()
        NSRect(x: target.minX, y: y - 1, width: target.width, height: 2).fill()
        NSColor.white.withAlphaComponent(0.7).setFill()
        NSRect(x: target.minX, y: y - 0.5, width: target.width, height: 1).fill()
        NSGraphicsContext.restoreGraphicsState()
    }
}

/// Output of one `hp-m177` run, filled from two reader threads.
final class ProcessOutput {
    private let lock = NSLock()
    private var out = Data()
    private var err = ""

    func setOut(_ data: Data) {
        lock.lock()
        out = data
        lock.unlock()
    }

    func appendErr(_ line: String) {
        lock.lock()
        err += line
        lock.unlock()
    }

    func text() -> String {
        lock.lock()
        defer { lock.unlock() }
        // Progress and errors (stderr) come before the final `Wrote …` line.
        return err + (String(data: out, encoding: .utf8) ?? "")
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate, NSWindowDelegate, NSMenuItemValidation {
    var window: NSWindow!
    var root: RootView!
    let hostField = NSTextField(string: "")
    let outputField = NSTextField(string: "")
    let logView = NSTextView()
    let preview = PreviewView()
    let sweep = SweepView()
    let scroll = NSScrollView()
    var source = "platen"
    var color = "color"
    var dpi = "300"
    var format = "jpeg"
    var statusText = "Enter the printer IP, then Add Scanner."
    var statusDetail = ""
    var statusIsError = false
    var statusIsSuccess = false
    var lastExit: Int32 = 0
    var busy = false
    var waitTimer: Timer?
    var waitPhase: CGFloat = 0
    var logVisible = false
    var logMenuItem: NSMenuItem!
    var bridgeProcess: Process?
    let bridgePort: UInt16 = 8087
    var pendingOpen: String?

    /// Host of the scanner saved in the device list, if any.
    var knownHost: String?
    /// File written by the last successful scan (or opened from Finder).
    var lastSavedPath: String?

    // Live state of the running command.
    var opIsScan = false
    var opIsPreview = false
    var opDpi = "300"
    var opCancellable = false
    var cancelling = false
    var scanPhase: String?
    var phaseStart = Date()
    var progressValue: Double?
    let procLock = NSLock()
    var runningProcess: Process?
    var cancelRequested = false
    /// Progress phases seen by `--button-smoke`, in order, without repeats.
    var smokePhases: [String] = []

    var canCancel: Bool { busy && opCancellable && !cancelling }

    func applicationWillFinishLaunching(_ notification: Notification) {
        buildMainMenu()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1080, height: 720),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.title = appName
        // Room for the settings column plus the log at the smallest size.
        window.contentMinSize = NSSize(width: 920, height: 660)
        window.delegate = self
        window.center()
        root = RootView(frame: NSRect(x: 0, y: 0, width: 1080, height: 720))
        root.app = self
        root.wantsLayer = true
        window.contentView = root

        knownHost = Self.savedHost()
        styleField(hostField)
        hostField.placeholderString = "IP address or name.local"
        hostField.stringValue = knownHost ?? ""
        hostField.target = self
        hostField.action = #selector(addScanner)
        // Return adds the scanner; merely leaving the field must not.
        hostField.cell?.sendsActionOnEndEditing = false
        hostField.setAccessibilityLabel("Scanner address")
        statusIsError = false
        statusText = readyStatus()
        statusDetail = readyDetail()
        styleField(outputField)
        outputField.stringValue = Self.displayPath(Self.defaultDocumentsPath(ext: "jpg"))
        outputField.placeholderString = "~/Documents/scan-<timestamp>.jpg"
        outputField.lineBreakMode = .byTruncatingHead
        outputField.setAccessibilityLabel("Save scan as")

        logView.isEditable = false
        logView.font = NSFont.monospacedSystemFont(ofSize: 11, weight: .regular)
        logView.backgroundColor = NSColor.textBackgroundColor
        logView.textColor = NSColor.textColor
        logView.textContainerInset = NSSize(width: 4, height: 6)
        logView.minSize = NSSize(width: 0, height: 0)
        logView.maxSize = NSSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)
        logView.isHorizontallyResizable = false
        logView.isVerticallyResizable = true
        logView.autoresizingMask = [.width]
        logView.textContainer?.widthTracksTextView = true
        scroll.documentView = logView
        scroll.hasVerticalScroller = true
        scroll.borderType = .lineBorder
        scroll.isHidden = true

        preview.onSelectionChange = { [weak self] in self?.root?.refresh() }
        resetPreviewHint()
        root.addSubview(preview)
        root.addSubview(sweep)
        root.addSubview(scroll)
        root.addSubview(hostField)
        root.addSubview(outputField)
        root.layoutChrome()
        appendLog("Using \(hpBinary())\n")

        NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            guard let self else { return event }
            let resp = self.window?.firstResponder
            let typing = resp is NSTextView || resp is NSTextField
            if event.keyCode == 36 || event.keyCode == 76 {
                // Return scans unless a text field wants it.
                if typing { return event }
                self.runScan()
                return nil
            }
            if event.keyCode == 53, !typing, self.preview.selection != nil {
                // Escape drops the crop rectangle.
                self.preview.selection = nil
                return nil
            }
            return event
        }

        if CommandLine.arguments.contains("--layout-check") {
            exit(runLayoutCheck())
        }
        if CommandLine.arguments.contains("--button-smoke") {
            exit(runButtonSmoke())
        }

        window.makeKeyAndOrderFront(nil)
        // With a scanner already saved, Return should scan right away; only
        // a first run starts in the address field.
        window.makeFirstResponder(knownHost == nil ? hostField : nil)
        NSApp.activate(ignoringOtherApps: true)
        consumePendingOpen()
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }

    func application(_ sender: NSApplication, openFile filename: String) -> Bool {
        pendingOpen = filename
        if window != nil { consumePendingOpen() }
        return true
    }

    func application(_ application: NSApplication, open urls: [URL]) {
        pendingOpen = urls.first?.path
        if window != nil { consumePendingOpen() }
    }

    func consumePendingOpen() {
        guard let path = pendingOpen else { return }
        pendingOpen = nil
        loadOpenedScan(path)
    }

    func loadOpenedScan(_ path: String) {
        window?.makeKeyAndOrderFront(nil)
        let name = URL(fileURLWithPath: path).lastPathComponent
        if let img = Self.imageFromScan(path) {
            preview.selectable = false
            preview.image = img
            preview.selection = nil
            lastSavedPath = path
            statusIsError = false
            statusIsSuccess = false
            statusText = "Opened \(name)"
            statusDetail = Self.fileSummary(path, image: img)
            if !path.isEmpty { outputField.stringValue = Self.displayPath(path) }
            root?.refresh()
            appendLog("Opened \(path)\n")
        } else if path.lowercased().hasSuffix(".pdf") {
            NSWorkspace.shared.open(URL(fileURLWithPath: path))
            statusIsError = false
            statusIsSuccess = false
            statusText = "Opened PDF in Preview."
            statusDetail = ""
            root?.refresh()
        } else {
            statusIsError = true
            statusIsSuccess = false
            statusText = "Could not open \(name)."
            statusDetail = ""
            root?.refresh()
        }
    }

    func buildMainMenu() {
        let main = NSMenu()

        let appMenu = NSMenu()
        appMenu.addItem(menuItem("About \(appName)", #selector(showAbout(_:))))
        appMenu.addItem(NSMenuItem.separator())
        let ver = NSMenuItem(title: "Version \(versionString())", action: nil, keyEquivalent: "")
        ver.isEnabled = false
        appMenu.addItem(ver)
        appMenu.addItem(NSMenuItem.separator())
        appMenu.addItem(withTitle: "Hide \(appName)", action: #selector(NSApplication.hide(_:)), keyEquivalent: "h")
        let hideOthers = NSMenuItem(title: "Hide Others", action: #selector(NSApplication.hideOtherApplications(_:)), keyEquivalent: "h")
        hideOthers.keyEquivalentModifierMask = [.command, .option]
        appMenu.addItem(hideOthers)
        appMenu.addItem(withTitle: "Show All", action: #selector(NSApplication.unhideAllApplications(_:)), keyEquivalent: "")
        appMenu.addItem(NSMenuItem.separator())
        appMenu.addItem(withTitle: "Quit \(appName)", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        let appItem = NSMenuItem()
        appItem.title = appName
        appItem.submenu = appMenu
        main.addItem(appItem)

        // Standard Edit menu so the address and file fields take ⌘V, ⌘C, ⌘A.
        let editMenu = NSMenu(title: "Edit")
        editMenu.addItem(withTitle: "Undo", action: Selector(("undo:")), keyEquivalent: "z")
        let redo = NSMenuItem(title: "Redo", action: Selector(("redo:")), keyEquivalent: "z")
        redo.keyEquivalentModifierMask = [.command, .shift]
        editMenu.addItem(redo)
        editMenu.addItem(NSMenuItem.separator())
        editMenu.addItem(withTitle: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        editMenu.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        editMenu.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        editMenu.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        let editItem = NSMenuItem(title: "Edit", action: nil, keyEquivalent: "")
        editItem.submenu = editMenu
        main.addItem(editItem)

        let scanMenu = NSMenu(title: "Scan")
        scanMenu.addItem(menuItem("Scan", #selector(runScan), "r"))
        let scanAll = menuItem("Scan All", #selector(runScanAll), "r")
        scanAll.keyEquivalentModifierMask = [.command, .shift]
        scanMenu.addItem(scanAll)
        scanMenu.addItem(menuItem("Preview", #selector(runPreview), "p"))
        scanMenu.addItem(menuItem("Cancel", #selector(cancelScan), "."))
        scanMenu.addItem(NSMenuItem.separator())
        scanMenu.addItem(menuItem("Open Scan", #selector(openLastScan), "o"))
        let reveal = menuItem("Show in Finder", #selector(revealLastScan), "r")
        reveal.keyEquivalentModifierMask = [.command, .option]
        scanMenu.addItem(reveal)
        scanMenu.addItem(NSMenuItem.separator())
        scanMenu.addItem(menuItem("Add Scanner", #selector(addScanner)))
        scanMenu.addItem(menuItem("Discover", #selector(discoverLan), "d"))
        scanMenu.addItem(NSMenuItem.separator())
        scanMenu.addItem(menuItem("Add Scanner to macOS", #selector(addToMacOS)))
        scanMenu.addItem(menuItem("Add Printer if Missing", #selector(addPrinter)))
        let scanItem = NSMenuItem(title: "Scan", action: nil, keyEquivalent: "")
        scanItem.submenu = scanMenu
        main.addItem(scanItem)

        let viewMenu = NSMenu(title: "View")
        logMenuItem = menuItem("Show Log", #selector(toggleLog), "l")
        viewMenu.addItem(logMenuItem)
        let viewItem = NSMenuItem(title: "View", action: nil, keyEquivalent: "")
        viewItem.submenu = viewMenu
        main.addItem(viewItem)

        let windowMenu = NSMenu(title: "Window")
        windowMenu.addItem(withTitle: "Minimize", action: #selector(NSWindow.performMiniaturize(_:)), keyEquivalent: "m")
        windowMenu.addItem(withTitle: "Zoom", action: #selector(NSWindow.performZoom(_:)), keyEquivalent: "")
        let windowItem = NSMenuItem(title: "Window", action: nil, keyEquivalent: "")
        windowItem.submenu = windowMenu
        main.addItem(windowItem)

        let helpMenu = NSMenu(title: "Help")
        helpMenu.addItem(menuItem("\(appName) Help", #selector(showHelp(_:)), "?"))
        let helpItem = NSMenuItem(title: "Help", action: nil, keyEquivalent: "")
        helpItem.submenu = helpMenu
        main.addItem(helpItem)

        NSApp.mainMenu = main
        NSApp.windowsMenu = windowMenu
        NSApp.helpMenu = helpMenu
    }

    func menuItem(_ title: String, _ sel: Selector, _ key: String = "") -> NSMenuItem {
        let i = NSMenuItem(title: title, action: sel, keyEquivalent: key)
        i.target = self
        return i
    }

    func validateMenuItem(_ menuItem: NSMenuItem) -> Bool {
        switch menuItem.action {
        case #selector(cancelScan):
            return canCancel
        case #selector(openLastScan), #selector(revealLastScan):
            return lastSavedPath != nil && !busy
        case #selector(runScan), #selector(runScanAll), #selector(runPreview),
             #selector(addScanner), #selector(discoverLan), #selector(addToMacOS), #selector(addPrinter):
            return !busy
        default:
            return true
        }
    }

    func versionString() -> String {
        let short = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.3.0"
        let build = Bundle.main.infoDictionary?["CFBundleVersion"] as? String ?? "16"
        return "\(short) (\(build))"
    }

    @objc func showAbout(_ sender: Any?) {
        let credits = NSAttributedString(
            string: "Scanner client for the HP Color LaserJet Pro MFP M177fw.\nNot an HP product. No affiliation with HP Inc.",
            attributes: [.font: NSFont.systemFont(ofSize: 11)]
        )
        NSApp.orderFrontStandardAboutPanel(options: [
            .applicationName: appName,
            .version: versionString(),
            .credits: credits,
        ])
    }

    @objc func showHelp(_ sender: Any?) {
        let alert = NSAlert()
        alert.messageText = appName
        alert.informativeText = """
        1. Enter the printer IP and click Add Scanner (skipped if the address is already filled).
        2. Scan (Return or ⌘R) scans the whole page. No preview needed.
        3. To crop, click Preview, drag a rectangle on the page, then Scan. Scan All ignores the rectangle.
        4. Cancel (⌘.) stops a running scan and frees the scanner.
        5. Add Scanner to macOS lists \(appName) in Image Capture.

        Source, Color, Resolution, and Format are dropdown menus. 600 dpi takes about 40 seconds.
        View → Show Log (⌘L) reveals hp-m177 command output.

        This is not an HP product.
        """
        alert.addButton(withTitle: "OK")
        alert.runModal()
    }

    @objc func toggleLog() {
        logVisible.toggle()
        logMenuItem?.title = logVisible ? "Hide Log" : "Show Log"
        logMenuItem?.state = logVisible ? .on : .off
        root.layoutChrome()
        if logVisible { logView.scrollToEndOfDocument(nil) }
    }

    func windowDidResize(_ notification: Notification) {
        root.needsLayout = true
        root.layoutChrome()
    }

    func cycle(_ value: inout String, _ items: [String]) {
        if let i = items.firstIndex(of: value) {
            value = items[(i + 1) % items.count]
        } else {
            value = items[0]
        }
    }

    func runLayoutCheck() -> Int32 {
        root.layoutChrome()
        window.layoutIfNeeded()
        root.layoutSubtreeIfNeeded()
        window.makeKeyAndOrderFront(nil)
        window.displayIfNeeded()
        RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.25))
        root.layoutChrome()
        window.displayIfNeeded()

        let hf = hostField.frame
        let pv = preview.frame
        let scan = root.frames["scan"] ?? .zero
        let disc = root.frames["discover"] ?? .zero
        var painted = 0
        var png = ""
        let scale: CGFloat = 2
        let pxW = max(Int(root.bounds.width * scale), 1)
        let pxH = max(Int(root.bounds.height * scale), 1)
        if let rep = NSBitmapImageRep(
            bitmapDataPlanes: nil,
            pixelsWide: pxW,
            pixelsHigh: pxH,
            bitsPerSample: 8,
            samplesPerPixel: 4,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: NSColorSpaceName.deviceRGB,
            bytesPerRow: 0,
            bitsPerPixel: 0
        ) {
            NSGraphicsContext.saveGraphicsState()
            if let gc = NSGraphicsContext(bitmapImageRep: rep) {
                NSGraphicsContext.current = gc
                gc.cgContext.translateBy(x: 0, y: CGFloat(pxH))
                gc.cgContext.scaleBy(x: scale, y: -scale)
                NSColor.windowBackgroundColor.setFill()
                NSBezierPath(rect: root.bounds).fill()
                for v in root.subviews where !v.isHidden {
                    gc.cgContext.saveGState()
                    gc.cgContext.translateBy(x: v.frame.minX, y: v.frame.minY)
                    v.draw(v.bounds)
                    gc.cgContext.restoreGState()
                }
            }
            NSGraphicsContext.restoreGraphicsState()
            var y = 0
            while y < rep.pixelsHigh {
                var x = 0
                while x < rep.pixelsWide {
                    if let c = rep.colorAt(x: x, y: y)?.usingColorSpace(NSColorSpace.deviceRGB) {
                        let lum = 0.2126 * c.redComponent + 0.7152 * c.greenComponent + 0.0722 * c.blueComponent
                        let accent = c.blueComponent > 0.35 && c.blueComponent > c.redComponent + 0.05
                        let light = lum > 0.7
                        if accent || light { painted += 1 }
                    }
                    x += 3
                }
                y += 3
            }
            if let data = rep.representation(using: .png, properties: [:]) {
                let path = NSTemporaryDirectory() + "hp-m177-layout-check.png"
                try? data.write(to: URL(fileURLWithPath: path))
                png = path
            }
        }
        let report = "hostField=\(Int(hf.minX)),\(Int(hf.minY)) \(Int(hf.width))x\(Int(hf.height)) preview=\(Int(pv.minX)),\(Int(pv.minY)) \(Int(pv.width))x\(Int(pv.height)) scan=\(Int(scan.minX)),\(Int(scan.minY)) \(Int(scan.width))x\(Int(scan.height)) discover=\(Int(disc.minX)),\(Int(disc.minY)) \(Int(disc.width))x\(Int(disc.height)) window=\(Int(root.bounds.width))x\(Int(root.bounds.height)) nonWhite=\(painted) png=\(png)\n"
        FileHandle.standardOutput.write(Data(report.utf8))
        let topBand = root.bounds.height * 0.7
        let hasScan = root.chrome["scan"] is ChromeButton
        let hasDisc = root.chrome["discover"] is ChromeButton
        let ok = hf.height >= 20 && hf.width >= 80 && hf.minX < 80
            && pv.minX >= 280
            && scan.height >= 20 && scan.width >= 40
            && disc.height >= 20 && disc.width >= 40
            && scan.minY > topBand
            && disc.minY > topBand
            && painted >= 30
            && hasScan && hasDisc
        if !ok {
            fputs("layout-check failed (buttons missing or not drawn)\n", stderr)
        }
        return ok ? 0 : 1
    }

    func runButtonSmoke() -> Int32 {
        var host = ""
        var output = Self.defaultDocumentsPath(ext: "jpg")
        let argv = CommandLine.arguments
        var i = 0
        while i < argv.count {
            if argv[i] == "--host", i + 1 < argv.count { host = argv[i + 1] }
            if argv[i] == "--output", i + 1 < argv.count { output = argv[i + 1] }
            i += 1
        }
        if host.isEmpty {
            fputs("hp-m177-gui --button-smoke needs --host\n", stderr)
            return 2
        }
        root.layoutChrome()
        hostField.stringValue = host
        outputField.stringValue = output
        root.activate("add")
        if lastExit != 0 { return lastExit }
        root.activate("preview")
        if lastExit != 0 { return lastExit }
        if preview.image == nil {
            fputs("button-smoke: preview produced no image\n", stderr)
            return 1
        }
        root.activate("scan")
        if lastExit != 0 { return lastExit }
        if preview.selection != nil {
            fputs("button-smoke: crop overlay still set after scan\n", stderr)
            return 1
        }
        if !FileManager.default.isReadableFile(atPath: output) {
            fputs("button-smoke: missing output \(output)\n", stderr)
            return 1
        }
        procLock.lock()
        let phases = smokePhases
        procLock.unlock()
        if !phases.contains("scanning") || phases.last != "saving" {
            fputs("button-smoke: scan reported no live progress (\(phases))\n", stderr)
            return 1
        }
        FileHandle.standardOutput.write(Data("gui-button-smoke-ok \(output) phases=\(phases.joined(separator: ","))\n".utf8))
        return 0
    }

    @objc func formatChanged() {
        let mapped = format == "jpeg" ? "jpg" : format
        let path = outputField.stringValue.trimmingCharacters(in: .whitespaces)
        if path.isEmpty { return }
        outputField.stringValue = ((path as NSString).deletingPathExtension as NSString)
            .appendingPathExtension(mapped) ?? path
    }

    static func exec(_ argv: [String]) -> Int32 {
        var host = ""
        var source = "platen"
        var color = "color"
        var dpi = "300"
        var format = "jpeg"
        var output = defaultDocumentsPath(ext: "jpg")
        var region = ""
        var i = 0
        let verb = argv.first ?? ""
        while i < argv.count {
            let a = argv[i]
            func next() -> String {
                i += 1
                return i < argv.count ? argv[i] : ""
            }
            switch a {
            case "--host": host = next()
            case "--source": source = next()
            case "--color": color = next()
            case "--dpi": dpi = next()
            case "--format": format = next()
            case "--output": output = next()
            case "--region": region = next()
            default: break
            }
            i += 1
        }
        let d = AppDelegate()
        switch verb {
        case "discover":
            return d.runHpStatus(["discover", "--timeout", "3"])
        case "add":
            if host.isEmpty { fputs("hp-m177-gui --exec add needs --host\n", stderr); return 2 }
            return d.runHpStatus(["add", host])
        case "scan":
            var args = [
                "scan", "--source", source, "--color", color,
                "--dpi", dpi, "--format", format, "--output", output,
            ]
            if !region.isEmpty { args += ["--region", region] }
            return d.runHpStatus(args)
        case "preview":
            let dest = output.isEmpty ? defaultDocumentsPath(ext: "jpg") : output
            return d.runHpStatus([
                "scan", "--source", "platen", "--color", color,
                "--dpi", Preview.dpi, "--format", "jpeg", "--output", dest,
            ])
        case "add-printer":
            var args = ["add-printer"]
            if !host.isEmpty { args.append(host) }
            return d.runHpStatus(args)
        case "scan-all":
            let args = [
                "scan", "--source", source, "--color", color,
                "--dpi", dpi, "--format", format, "--output", output,
            ]
            return d.runHpStatus(args)
        case "macos", "add-to-macos":
            return d.execAddToMacOS(openCapture: false)
        default:
            fputs("unknown --exec verb '\(verb)' (use add|scan|scan-all|preview|discover|add-printer|macos)\n", stderr)
            return 2
        }
    }

    static func defaultDocumentsPath(ext: String) -> String {
        let docs = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first
            ?? URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Documents")
        let ts = Int(Date().timeIntervalSince1970)
        return docs.appendingPathComponent("scan-\(ts).\(ext)").path
    }

    /// Home-relative form for the Save As field ("~/Documents/scan-1.jpg").
    static func displayPath(_ path: String) -> String {
        (path as NSString).abbreviatingWithTildeInPath
    }

    static func savedHost() -> String? {
        let dir = ProcessInfo.processInfo.environment["HP_M177_HOME"]
            ?? (NSHomeDirectory() + "/Library/Application Support/hp-m177")
        let url = URL(fileURLWithPath: dir).appendingPathComponent("devices.json")
        guard let data = try? Data(contentsOf: url),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let devices = obj["devices"] as? [[String: Any]]
        else { return nil }
        let def = obj["default_id"] as? String
        let rec = devices.first { $0["id"] as? String == def } ?? devices.first
        return rec?["host"] as? String
    }

    static func runningStatus(for args: [String]) -> String {
        switch args.first {
        case "add": return "Adding scanner…"
        case "discover": return "Looking for scanners…"
        case "add-printer": return "Checking print queue…"
        case "scan":
            if args.contains(Preview.dpi) { return "Starting preview…" }
            return "Starting scan…"
        default: return "Working…"
        }
    }

    static func shortSuccess(for args: [String]) -> String {
        switch args.first {
        case "add": return "Scanner added. Press Scan for a full page, or Preview to crop."
        case "discover": return "Discover finished."
        case "add-printer": return "Print queue checked."
        case "scan": return "Scan complete."
        default: return "Done."
        }
    }

    static func shortFailure(for args: [String]) -> String {
        switch args.first {
        case "add": return "Could not add the scanner. Open Show Log for details."
        case "discover": return "Discover failed. Open Show Log for details."
        case "add-printer": return "Could not add a print queue. Open Show Log for details."
        case "scan": return "Scan failed. Open Show Log for details."
        default: return "Failed. Open Show Log for details."
        }
    }

    /// Plain words for the failures people actually meet. The raw command
    /// output stays in the hideable log.
    static func friendlyFailure(for args: [String], output: String) -> (String, String) {
        let t = output.lowercased()
        if t.contains("the scanner is busy with another job") {
            return ("The printer is busy with another job.", "Try again in a moment.")
        }
        if t.contains("adf is empty") {
            return ("The document feeder is empty.", "Load your pages, or set Source to Flatbed.")
        }
        if t.contains("no scanners added yet") || t.contains("is not in the local device list") {
            return ("No scanner has been added yet.", "Enter the printer's IP address, then click Add Scanner.")
        }
        if t.contains("could not write") {
            return ("Could not save the file.", "Check the Save As location and try again.")
        }
        if t.contains("connect error") || t.contains("connection refused") || t.contains("no usable scan protocol")
            || t.contains("failed to lookup") || t.contains("no route to host") || t.contains("dns") {
            return ("Could not reach the printer.", "It may be asleep or switched off. Wake it, check the network, then try again.")
        }
        if t.contains("timed out") {
            return ("The printer did not answer in time.", "Check that it is switched on and awake, then try again.")
        }
        if t.contains("transport error") {
            return ("Lost contact with the printer.", "Check that it is switched on and on the same network as this Mac.")
        }
        return (shortFailure(for: args), "")
    }

    /// "~/Documents · 2550 × 3507 px · 1.2 MB" for the saved file.
    static func fileSummary(_ path: String, image: NSImage?) -> String {
        var parts: [String] = []
        let dir = (URL(fileURLWithPath: path).deletingLastPathComponent().path as NSString).abbreviatingWithTildeInPath
        parts.append(dir)
        if let rep = image?.representations.first as? NSBitmapImageRep, rep.pixelsWide > 0 {
            parts.append("\(rep.pixelsWide) × \(rep.pixelsHigh) px")
        }
        if let attrs = try? FileManager.default.attributesOfItem(atPath: path),
           let size = attrs[.size] as? NSNumber {
            parts.append(ByteCountFormatter.string(fromByteCount: size.int64Value, countStyle: .file))
        }
        return parts.joined(separator: " · ")
    }

    static func imageFromScan(_ path: String) -> NSImage? {
        guard let data = try? Data(contentsOf: URL(fileURLWithPath: path)), data.count > 128 else {
            return nil
        }
        if let img = NSImage(data: data), img.size.width >= 1, img.size.height >= 1 {
            img.isTemplate = false
            return img
        }
        guard let rep = NSBitmapImageRep(data: data) else { return nil }
        let img = NSImage(size: NSSize(width: CGFloat(rep.pixelsWide), height: CGFloat(rep.pixelsHigh)))
        img.addRepresentation(rep)
        return img
    }

    static func smoke(_ argv: [String]) -> Int32 {
        var host = ""
        var output = defaultDocumentsPath(ext: "jpg")
        var i = 0
        while i < argv.count {
            let a = argv[i]
            if a == "--host", i + 1 < argv.count { host = argv[i + 1] }
            if a == "--output", i + 1 < argv.count { output = argv[i + 1] }
            i += 1
        }
        if host.isEmpty {
            fputs("hp-m177-gui --smoke needs --host\n", stderr)
            return 2
        }
        let d = AppDelegate()
        let add = d.runHpStatus(["add", host])
        if add != 0 { return add }
        let scan = d.runHpStatus([
            "scan", "--source", "platen", "--color", "color",
            "--dpi", "300", "--format", "jpeg", "--output", output,
        ])
        if scan == 0 {
            FileHandle.standardOutput.write(Data("gui-native-smoke-ok \(output)\n".utf8))
        }
        return scan
    }

    @discardableResult
    func runHpStatus(_ args: [String]) -> Int32 {
        let (code, text) = spawnHp(args)
        lastExit = code
        if !text.isEmpty {
            FileHandle.standardOutput.write(Data(text.utf8))
        }
        return code
    }

    func readyStatus() -> String {
        let host = hostField.stringValue.trimmingCharacters(in: .whitespaces)
        if !host.isEmpty {
            return "Ready to scan."
        }
        return "Enter the printer IP, then Add Scanner."
    }

    func readyDetail() -> String {
        let host = hostField.stringValue.trimmingCharacters(in: .whitespaces)
        if !host.isEmpty {
            return "Press Return for the whole page, or Preview first to choose an area."
        }
        return "Discover looks for scanners on your network."
    }

    func headerSubtitle() -> String {
        if let host = knownHost, !host.isEmpty { return "Scanner at \(host)" }
        return "No scanner added yet"
    }

    func resolutionHint() -> String {
        switch dpi {
        case "150": return "150 dpi is a quick draft with small files. About 10 seconds."
        case "600": return "600 dpi captures the finest detail. A scan takes about 40 seconds."
        default: return "300 dpi suits most documents and photos. About 10 seconds."
        }
    }

    func value(forSetting key: String) -> String {
        switch key {
        case "source": return source
        case "color": return color
        case "dpi": return dpi
        case "format": return format
        default: return ""
        }
    }

    /// Empty-state copy in the preview pane.
    func resetPreviewHint() {
        if knownHost == nil && hostField.stringValue.trimmingCharacters(in: .whitespaces).isEmpty {
            preview.message = "Add your scanner to get started"
            preview.detail = "Enter the printer's IP address on the left, or click Discover to look for it on your network."
        } else {
            preview.message = "Place your document on the glass"
            preview.detail = "Scan captures the whole page. Preview lets you drag out just the part you want."
        }
    }

    @objc func chooseCycle(_ sender: NSMenuItem) {
        guard let raw = sender.representedObject as? String,
              let eq = raw.firstIndex(of: "=") else { return }
        let key = String(raw[..<eq])
        let value = String(raw[raw.index(after: eq)...])
        switch key {
        case "source": source = value
        case "color": color = value
        case "dpi": dpi = value
        case "format":
            format = value
            formatChanged()
        default: break
        }
        root?.refresh()
    }

    @objc func addScanner() {
        let host = hostField.stringValue.trimmingCharacters(in: .whitespaces)
        guard !host.isEmpty else {
            statusIsError = true
            statusIsSuccess = false
            statusText = "Enter a host or IP first."
            statusDetail = ""
            root?.refresh()
            return
        }
        runHpAsync(["add", host]) { [weak self] code, text in
            guard let self else { return }
            if code == 0 {
                self.knownHost = Self.savedHost() ?? host
                self.resetPreviewHint()
                self.window?.makeFirstResponder(nil)
                self.setBusy(
                    false, status: "Scanner added.",
                    detail: "Press Return for the whole page, or Preview first to choose an area.",
                    success: true
                )
            } else {
                let (title, detail) = Self.friendlyFailure(for: ["add"], output: text)
                self.setBusy(false, status: title, detail: detail, error: true)
            }
        }
    }

    @objc func discoverLan() {
        runHpAsync(["discover", "--timeout", "3"]) { [weak self] code, text in
            guard let self else { return }
            if code != 0 {
                self.setBusy(false, status: Self.shortFailure(for: ["discover"]), error: true)
                return
            }
            let empty = text.contains("No IPP/scanner advertisements") || text.contains("No IPP")
            if empty {
                if !self.hostField.stringValue.trimmingCharacters(in: .whitespaces).isEmpty {
                    self.setBusy(false, status: self.readyStatus(), detail: "No other scanners answered on the network.")
                } else {
                    self.setBusy(false, status: "No scanners answered.", detail: "Enter the printer's IP address, then click Add Scanner.")
                }
                return
            }
            if !self.logVisible { self.toggleLog() }
            self.setBusy(false, status: "Found scanners.", detail: "They are listed in the log below. Enter one as the address, then click Add Scanner.")
        }
    }

    @objc func runPreview() {
        let dest = NSTemporaryDirectory() + "hp-m177-preview-\(Int(Date().timeIntervalSince1970)).jpg"
        if busy { return }
        preview.message = "Scanning preview…"
        preview.detail = ""
        preview.image = nil
        runHpAsync([
            "scan",
            "--source", "platen",
            "--color", color,
            "--dpi", Preview.dpi,
            "--format", "jpeg",
            "--output", dest,
        ]) { [weak self] code, text in
            guard let self else { return }
            self.resetPreviewHint()
            let loaded = code == 0 ? Self.imageFromScan(dest) : nil
            // The preview lives in memory now; do not leave pages in /tmp.
            try? FileManager.default.removeItem(atPath: dest)
            if let img = loaded {
                self.setBusy(
                    false, status: "Preview ready.",
                    detail: "Drag a rectangle over the part you want, then Scan. Scan All takes the whole page."
                )
                self.preview.selectable = true
                self.preview.image = img
                self.preview.selection = nil
            } else {
                self.preview.image = nil
                var (title, detail) = Self.friendlyFailure(for: ["scan"], output: text)
                if detail.isEmpty { title = "Preview failed. Open Show Log for details." }
                self.setBusy(false, status: title, detail: detail, error: true)
            }
        }
    }

    @objc func runScanAll() {
        performScan(fullPage: true)
    }

    @objc func runScan() {
        performScan(fullPage: false)
    }

    func looksLikeDefaultScanPath(_ path: String) -> Bool {
        let name = URL(fileURLWithPath: path).lastPathComponent
        guard name.hasPrefix("scan-") else { return false }
        let rest = name.dropFirst(5)
        let digits = rest.prefix(while: { $0.isNumber })
        return digits.count >= 9 && rest.dropFirst(digits.count).hasPrefix(".")
    }

    func performScan(fullPage: Bool) {
        if busy { return }
        let mapped = format == "jpeg" ? "jpg" : format
        let current = outputField.stringValue.trimmingCharacters(in: .whitespaces)
        if current.isEmpty || looksLikeDefaultScanPath(current) {
            outputField.stringValue = Self.displayPath(Self.defaultDocumentsPath(ext: mapped))
        }
        var args = [
            "scan",
            "--source", source,
            "--color", color,
            "--dpi", dpi,
            "--format", format,
        ]
        let out = (outputField.stringValue.trimmingCharacters(in: .whitespaces) as NSString).expandingTildeInPath
        if !out.isEmpty {
            args += ["--output", out]
        }
        var cropped = false
        if fullPage {
            preview.selection = nil
        } else if let region = regionThousandths() {
            args += ["--region", region]
            cropped = true
        }
        let wholeGlass = !cropped && source == "platen"
        runHpAsync(args) { [weak self] code, text in
            guard let self else { return }
            if fullPage { self.preview.selection = nil }
            self.resetPreviewHint()
            let name = URL(fileURLWithPath: out).lastPathComponent
            if code == 0 {
                let img = out.isEmpty ? nil : Self.imageFromScan(out)
                if !out.isEmpty, FileManager.default.isReadableFile(atPath: out) {
                    self.lastSavedPath = out
                }
                self.setBusy(
                    false,
                    status: out.isEmpty ? "Scan complete." : "Saved \(name)",
                    detail: out.isEmpty ? "" : Self.fileSummary(out, image: img),
                    success: true
                )
                if let img {
                    self.preview.selectable = wholeGlass
                    self.preview.image = img
                    self.preview.selection = nil
                }
            } else {
                let (title, detail) = Self.friendlyFailure(for: ["scan"], output: text)
                self.setBusy(false, status: title, detail: detail, error: true)
            }
        }
    }

    func regionThousandths() -> String? {
        guard let sel = preview.selection, let image = preview.image,
              sel.width > 4, sel.height > 4,
              image.size.width > 0, image.size.height > 0
        else { return nil }
        let mediaW = 8500.0
        let mediaH = 11690.0
        let x = sel.minX / image.size.width * mediaW
        let yTop = (image.size.height - sel.maxY) / image.size.height * mediaH
        let w = sel.width / image.size.width * mediaW
        let h = sel.height / image.size.height * mediaH
        return "\(Int(x.rounded())),\(Int(yTop.rounded())),\(Int(w.rounded())),\(Int(h.rounded()))"
    }

    @objc func revealLastScan() {
        guard let path = lastSavedPath else { return }
        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
    }

    @objc func openLastScan() {
        guard let path = lastSavedPath else { return }
        NSWorkspace.shared.open(URL(fileURLWithPath: path))
    }

    @objc func addPrinter() {
        var args = ["add-printer"]
        let host = hostField.stringValue.trimmingCharacters(in: .whitespaces)
        if !host.isEmpty { args.append(host) }
        runHpAsync(args)
    }

    @objc func addToMacOS() {
        let host = (window != nil ? hostField.stringValue : "").trimmingCharacters(in: .whitespaces)
        if Self.savedHost() == nil {
            guard !host.isEmpty else {
                statusIsError = true
                statusIsSuccess = false
                statusText = "Add the scanner first."
                statusDetail = "Enter a host or IP, click Add Scanner, then add it to macOS."
                root?.refresh()
                return
            }
            runHpAsync(["add", host]) { [weak self] code, _ in
                guard let self else { return }
                if code == 0 {
                    self.knownHost = Self.savedHost() ?? host
                    // The add command has returned; hand over to the bridge.
                    self.busy = false
                    self.beginBridge(openCapture: true)
                }
            }
            return
        }
        beginBridge(openCapture: true)
    }

    func execAddToMacOS(openCapture: Bool) -> Int32 {
        let (ok, msg) = startBridge(openCapture: openCapture)
        FileHandle.standardOutput.write(Data((msg + "\n").utf8))
        lastExit = ok ? 0 : 1
        return lastExit
    }

    func beginBridge(openCapture: Bool) {
        if CommandLine.arguments.contains("--button-smoke") {
            _ = startBridge(openCapture: false)
            return
        }
        if busy { return }
        opIsScan = false
        opCancellable = false
        cancelling = false
        scanPhase = nil
        progressValue = nil
        setBusy(true, status: "Adding scanner to macOS…")
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            guard let self else { return }
            let (ok, msg) = self.startBridge(openCapture: openCapture)
            DispatchQueue.main.async {
                self.lastExit = ok ? 0 : 1
                self.appendLog("\(msg)\n")
                if ok {
                    self.setBusy(
                        false, status: "Added to macOS.",
                        detail: "Look for \(appName) in Image Capture and Preview.",
                        success: true
                    )
                } else {
                    self.setBusy(false, status: msg, error: true)
                }
            }
        }
    }

    func startBridge(openCapture: Bool) -> (Bool, String) {
        if bridgeCapsOk() {
            if openCapture {
                DispatchQueue.main.async { self.openImageCapture() }
            }
            return (true, "eSCL already listening on http://127.0.0.1:\(bridgePort)/eSCL/ScannerCapabilities")
        }
        guard let bin = bridgeBinary() else {
            return (false, "hp-m177-bridge is missing. Run scripts/install-gui.sh.")
        }
        if let running = bridgeProcess, running.isRunning {
            _ = waitForBridge(seconds: 4)
            if bridgeCapsOk() {
                if openCapture {
                    DispatchQueue.main.async { self.openImageCapture() }
                }
                return (true, "eSCL listening on http://127.0.0.1:\(bridgePort)/eSCL/ScannerCapabilities")
            }
        }
        let logPath = NSTemporaryDirectory() + "hp-m177-bridge.log"
        if !FileManager.default.fileExists(atPath: logPath) {
            FileManager.default.createFile(atPath: logPath, contents: Data(), attributes: nil)
        }
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: bin)
        proc.arguments = ["--port", "\(bridgePort)"]
        do {
            let log = try FileHandle(forWritingTo: URL(fileURLWithPath: logPath))
            log.seekToEndOfFile()
            proc.standardOutput = log
            proc.standardError = log
            proc.standardInput = FileHandle.nullDevice
            try proc.run()
            _ = setpgid(proc.processIdentifier, proc.processIdentifier)
            bridgeProcess = proc
        } catch {
            if bridgeCapsOk() {
                if openCapture {
                    DispatchQueue.main.async { self.openImageCapture() }
                }
                return (true, "eSCL already listening on http://127.0.0.1:\(bridgePort)/eSCL/ScannerCapabilities")
            }
            return (false, "Could not start hp-m177-bridge: \(error.localizedDescription)")
        }
        let ready = waitForBridge(seconds: 5)
        if !ready {
            return (false, "hp-m177-bridge started but eSCL did not answer on port \(bridgePort). Open Show Log for details.")
        }
        if openCapture {
            DispatchQueue.main.async { self.openImageCapture() }
        }
        return (true, "eSCL listening on http://127.0.0.1:\(bridgePort)/eSCL/ScannerCapabilities (Advertised _uscan._tcp as \(appName))")
    }

    func waitForBridge(seconds: Double) -> Bool {
        let deadline = Date().addingTimeInterval(seconds)
        while Date() < deadline {
            if bridgeCapsOk() { return true }
            Thread.sleep(forTimeInterval: 0.12)
        }
        return bridgeCapsOk()
    }

    func bridgeCapsOk() -> Bool {
        guard let url = URL(string: "http://127.0.0.1:\(bridgePort)/eSCL/ScannerCapabilities") else {
            return false
        }
        var req = URLRequest(url: url)
        req.timeoutInterval = 0.6
        req.httpMethod = "GET"
        let sem = DispatchSemaphore(value: 0)
        var ok = false
        URLSession.shared.dataTask(with: req) { _, resp, _ in
            if let http = resp as? HTTPURLResponse, (200...299).contains(http.statusCode) {
                ok = true
            }
            sem.signal()
        }.resume()
        _ = sem.wait(timeout: .now() + 0.9)
        return ok
    }

    func openImageCapture() {
        let paths = [
            "/System/Applications/Image Capture.app",
            "/Applications/Image Capture.app",
        ]
        for p in paths {
            if FileManager.default.fileExists(atPath: p) {
                NSWorkspace.shared.open(URL(fileURLWithPath: p))
                return
            }
        }
        if let url = URL(string: "x-apple.systempreferences:com.apple.Print-Scan-Settings.extension") {
            NSWorkspace.shared.open(url)
        }
    }

    func applicationWillTerminate(_ notification: Notification) {
        stopWaitBlink()
        // Quitting mid-scan must not leave our job holding the scanner.
        procLock.lock()
        let running = runningProcess
        cancelRequested = running != nil
        procLock.unlock()
        if let running, running.isRunning {
            running.terminate()
            running.waitUntilExit()
            if opIsScan { _ = spawnHp(["release"]) }
        }
        // Leave hp-m177-bridge running so Image Capture / Preview keep seeing the scanner.
        if let p = bridgeProcess, p.isRunning {
            _ = setpgid(p.processIdentifier, p.processIdentifier)
        }
        bridgeProcess = nil
    }

    func setBusy(_ on: Bool, status: String? = nil, detail: String = "", error: Bool = false, success: Bool = false) {
        busy = on
        if let status {
            statusText = status
            statusDetail = detail
        }
        statusIsError = error
        statusIsSuccess = success && !error
        if on {
            startWaitBlink()
        } else {
            opCancellable = false
            cancelling = false
            scanPhase = nil
            progressValue = nil
            stopWaitBlink()
        }
        root?.refresh()
    }

    /// Copy the status model into the status view and the scan-head overlay.
    func pushStatus() {
        if let status = root?.chrome["status"] as? StatusView {
            status.kind = busy ? .busy : statusIsError ? .error : statusIsSuccess ? .success : .info
            status.text = statusText
            status.detail = statusDetail
            status.progress = progressValue
            status.blinkPhase = waitPhase
            status.needsDisplay = true
        }
        preview.waiting = busy
        preview.blinkPhase = waitPhase
        // The empty pane repeats the live phase while a page is on its way.
        if busy, opIsScan, preview.image == nil, preview.message != statusText {
            preview.detail = ""
            preview.message = statusText
        }
        sweep.target = preview.contentRect()
        sweep.fraction = scanHeadFraction()
    }

    /// The scanner reported a new phase on stderr (`progress: <phase>`).
    func noteProgress(_ phase: String) {
        guard busy, opIsScan, !cancelling else { return }
        if phase != scanPhase {
            scanPhase = phase
            phaseStart = Date()
        }
        updateBusyStatus()
        root?.refresh()
    }

    /// Seconds the scan head needs at this resolution (measured on the
    /// M177fw: 8 s up to 300 dpi, 35 s at 600 dpi).
    func expectedScanSeconds() -> Double {
        opDpi == "600" ? 35 : 8
    }

    /// Share of the scanning phase that is probably done after `t` seconds:
    /// steady up to the usual duration, then creeping, so an unusually slow
    /// scan never claims to be finished.
    func scanCompletion(_ t: TimeInterval) -> Double {
        let u = max(t, 0) / expectedScanSeconds()
        return u < 1 ? 0.9 * u : 0.9 + 0.08 * (1 - exp(-(u - 1) * 2))
    }

    /// Where the scan head probably is, 0 at the top of the page.
    func scanHeadFraction() -> CGFloat? {
        guard busy, opIsScan, !cancelling, scanPhase == "scanning" else { return nil }
        return CGFloat(scanCompletion(Date().timeIntervalSince(phaseStart)))
    }

    /// Plain words and an honest estimate for the current phase.
    func updateBusyStatus() {
        guard busy, opIsScan, !cancelling, let phase = scanPhase else { return }
        let t = Date().timeIntervalSince(phaseStart)
        let s = Int(t)
        var estimate: Double?
        switch phase {
        case "connecting":
            statusText = "Connecting to the scanner…"
            statusDetail = s >= 3 ? "\(s) s" : ""
            estimate = 0.03
        case "waiting-for-other-job":
            statusText = "Waiting for another job to finish…"
            statusDetail = "\(s) s · Someone else is using the scanner right now."
            estimate = nil
        case "warming-up":
            statusText = "Warming up…"
            statusDetail = s < 12
                ? "\(s) s · The scanner is getting its lamp ready."
                : "\(s) s · Waking from sleep takes a little longer."
            estimate = 0.05 + 0.15 * (1 - exp(-t / 5))
        case "scanning":
            let expected = expectedScanSeconds()
            statusText = opIsPreview ? "Scanning preview…" : "Scanning…"
            if t > expected * 1.5 {
                statusDetail = "\(s) s · Taking longer than usual, still working."
            } else if opDpi == "600" {
                statusDetail = "\(s) s of about \(Int(expected)) s · 600 dpi captures the finest detail."
            } else {
                statusDetail = "\(s) s of about \(Int(expected)) s"
            }
            estimate = 0.22 + 0.74 * scanCompletion(t)
        case "saving":
            statusText = "Saving…"
            statusDetail = ""
            estimate = 0.97
        default:
            return
        }
        if let estimate {
            progressValue = max(progressValue ?? 0, estimate)
        } else {
            progressValue = nil
        }
    }

    func startWaitBlink() {
        if waitTimer != nil {
            applyWaitBlink()
            return
        }
        waitPhase = 0
        applyWaitBlink()
        let t = Timer(timeInterval: 1.0 / 24.0, repeats: true) { [weak self] _ in
            guard let self else { return }
            if !self.busy {
                self.stopWaitBlink()
                return
            }
            self.waitPhase += 0.22
            self.applyWaitBlink()
        }
        RunLoop.main.add(t, forMode: .common)
        waitTimer = t
    }

    func applyWaitBlink() {
        updateBusyStatus()
        pushStatus()
        if preview.image == nil { preview.needsDisplay = true }
    }

    func stopWaitBlink() {
        waitTimer?.invalidate()
        waitTimer = nil
        waitPhase = 0
        if let status = root?.chrome["status"] as? StatusView {
            status.blinkPhase = 0
            status.needsDisplay = true
        }
        preview.waiting = false
        preview.blinkPhase = 0
        preview.needsDisplay = true
        sweep.fraction = nil
    }

    /// Stop the running command. For a scan, also tell the scanner to drop
    /// the job (`hp-m177 release`) so the next scan is not refused.
    @objc func cancelScan() {
        guard canCancel else { return }
        procLock.lock()
        let running = runningProcess
        cancelRequested = true
        procLock.unlock()
        cancelling = true
        statusText = "Cancelling…"
        statusDetail = opIsScan ? "Telling the scanner to stop." : ""
        progressValue = nil
        root?.refresh()
        running?.terminate()
    }

    func runHpAsync(_ args: [String], done: ((Int32, String) -> Void)? = nil) {
        if CommandLine.arguments.contains("--button-smoke") {
            // Same command line as the window (scans report progress), run
            // synchronously so the smoke test can check each step.
            let smokeArgs = args.first == "scan" ? args + ["--progress"] : args
            let (code, text) = spawnHp(smokeArgs) { [weak self] phase in
                guard let self else { return }
                self.procLock.lock()
                if self.smokePhases.last != phase { self.smokePhases.append(phase) }
                self.procLock.unlock()
            }
            lastExit = code
            if !text.isEmpty { FileHandle.standardOutput.write(Data(text.utf8)) }
            done?(code, text)
            return
        }
        if busy { return }
        let isScan = args.first == "scan"
        opIsScan = isScan
        opIsPreview = isScan && args.contains { $0.contains("hp-m177-preview-") }
        if let i = args.firstIndex(of: "--dpi"), i + 1 < args.count { opDpi = args[i + 1] }
        opCancellable = true
        cancelling = false
        scanPhase = nil
        phaseStart = Date()
        progressValue = nil
        lastSavedPath = nil
        procLock.lock()
        cancelRequested = false
        procLock.unlock()
        setBusy(true, status: Self.runningStatus(for: args))
        // `--progress` makes the CLI report each phase on stderr.
        let runArgs = isScan ? args + ["--progress"] : args
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            guard let self else { return }
            let (code, text) = self.spawnHp(runArgs, cancellable: true) { phase in
                DispatchQueue.main.async { self.noteProgress(phase) }
            }
            self.procLock.lock()
            let cancelled = self.cancelRequested && code != 0
            self.procLock.unlock()
            var releaseText = ""
            var released = true
            if cancelled && isScan {
                let (rc, out) = self.spawnHp(["release"])
                released = rc == 0
                releaseText = out
            }
            DispatchQueue.main.async {
                self.lastExit = code
                self.appendLog("$ hp-m177 \(runArgs.joined(separator: " "))\n\(text)\n")
                if cancelled {
                    if isScan { self.appendLog("$ hp-m177 release\n\(releaseText)\n") }
                    self.resetPreviewHint()
                    self.setBusy(
                        false, status: "Cancelled.",
                        detail: !isScan ? ""
                            : released ? "The scanner is free for the next scan."
                            : "The scanner may need a moment before the next scan."
                    )
                    return
                }
                if let done {
                    done(code, text)
                    if self.busy && self.opCancellable {
                        self.setBusy(
                            false,
                            status: code == 0 ? Self.shortSuccess(for: args) : Self.shortFailure(for: args),
                            error: code != 0
                        )
                    }
                } else {
                    self.setBusy(
                        false,
                        status: code == 0 ? Self.shortSuccess(for: args) : Self.shortFailure(for: args),
                        error: code != 0
                    )
                }
            }
        }
    }

    /// Run `hp-m177` and collect its output. stderr is read line by line
    /// while the process runs so `progress: <phase>` lines reach
    /// `onProgress` live (called on a background thread).
    func spawnHp(
        _ args: [String], cancellable: Bool = false, onProgress: ((String) -> Void)? = nil
    ) -> (Int32, String) {
        let bin = hpBinary()
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: which(bin))
        proc.arguments = args
        let outPipe = Pipe()
        let errPipe = Pipe()
        proc.standardOutput = outPipe
        proc.standardError = errPipe
        proc.standardInput = FileHandle.nullDevice
        do {
            try proc.run()
        } catch {
            return (1, "Could not start hp-m177: \(error.localizedDescription)\n")
        }
        if cancellable {
            procLock.lock()
            runningProcess = proc
            let alreadyCancelled = cancelRequested
            procLock.unlock()
            if alreadyCancelled { proc.terminate() }
        }
        let output = ProcessOutput()
        let readers = DispatchGroup()
        readers.enter()
        DispatchQueue.global(qos: .userInitiated).async {
            output.setOut(outPipe.fileHandleForReading.readDataToEndOfFile())
            readers.leave()
        }
        readers.enter()
        DispatchQueue.global(qos: .userInitiated).async {
            let handle = errPipe.fileHandleForReading
            var pending = Data()
            func emit(_ lineData: Data) {
                let line = String(decoding: lineData, as: UTF8.self)
                output.appendErr(line + "\n")
                if line.hasPrefix("progress: ") {
                    onProgress?(String(line.dropFirst(10)).trimmingCharacters(in: .whitespacesAndNewlines))
                }
            }
            while true {
                let chunk = handle.availableData
                if chunk.isEmpty { break }
                pending.append(chunk)
                while let nl = pending.firstIndex(of: 0x0A) {
                    emit(Data(pending[pending.startIndex..<nl]))
                    pending = Data(pending[pending.index(after: nl)...])
                }
            }
            if !pending.isEmpty { emit(pending) }
            readers.leave()
        }
        proc.waitUntilExit()
        readers.wait()
        if cancellable {
            procLock.lock()
            runningProcess = nil
            procLock.unlock()
        }
        return (proc.terminationStatus, output.text())
    }

    func hpBinary() -> String {
        ProcessInfo.processInfo.environment["HP_M177_BIN"]
            ?? bundledBinary()
            ?? "hp-m177"
    }

    func appendLog(_ text: String) {
        guard window != nil else { return }
        logView.textStorage?.append(NSAttributedString(
            string: text,
            attributes: [
                .font: NSFont.monospacedSystemFont(ofSize: 11, weight: .regular),
                .foregroundColor: NSColor.textColor,
            ]
        ))
        logView.scrollToEndOfDocument(nil)
    }

    func bundledBinary() -> String? {
        let here = Bundle.main.bundlePath
        let candidates = [
            here + "/Contents/MacOS/hp-m177",
            (here as NSString).appendingPathComponent("hp-m177"),
            (here as NSString).deletingLastPathComponent + "/hp-m177",
            NSHomeDirectory() + "/.cargo/bin/hp-m177",
        ]
        return candidates.first { FileManager.default.isExecutableFile(atPath: $0) }
    }

    func bridgeBinary() -> String? {
        if let env = ProcessInfo.processInfo.environment["HP_M177_BRIDGE"],
           FileManager.default.isExecutableFile(atPath: env) {
            return env
        }
        let here = Bundle.main.bundlePath
        let candidates = [
            here + "/Contents/MacOS/hp-m177-bridge",
            (here as NSString).appendingPathComponent("hp-m177-bridge"),
            (here as NSString).deletingLastPathComponent + "/hp-m177-bridge",
            NSHomeDirectory() + "/.cargo/bin/hp-m177-bridge",
        ]
        return candidates.first { FileManager.default.isExecutableFile(atPath: $0) }
    }

    func which(_ name: String) -> String {
        if name.contains("/") { return name }
        let path = ProcessInfo.processInfo.environment["PATH"]
            ?? "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin:\(NSHomeDirectory())/.cargo/bin"
        for dir in path.split(separator: ":") {
            let candidate = "\(dir)/\(name)"
            if FileManager.default.isExecutableFile(atPath: candidate) {
                return candidate
            }
        }
        return name
    }

    func styleField(_ field: NSTextField) {
        field.isEditable = true
        field.isBezeled = true
        field.bezelStyle = .roundedBezel
        field.drawsBackground = true
        field.backgroundColor = NSColor.textBackgroundColor
        field.textColor = NSColor.labelColor
        field.font = NSFont.systemFont(ofSize: 13)
        field.usesSingleLineMode = true
        field.cell?.isScrollable = true
        field.translatesAutoresizingMaskIntoConstraints = true
        field.autoresizingMask = []
        paintPrepare(field)
    }
}
