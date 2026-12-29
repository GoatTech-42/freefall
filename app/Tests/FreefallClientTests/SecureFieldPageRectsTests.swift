import ApplicationServices
import CoreGraphics
import CoreImage
import CoreVideo
import Foundation
import Testing

@testable import FreefallClient
@testable import FreefallCore

/// Public #3522: a Safari page with a password field and nothing focused held
/// every frame. In Drive (the whole screen) the page check now keeps every
/// password field's frame and the page's geometry; frames are sent with those
/// fields blacked out (padded), the previous check's and the scan's too, while
/// the page has not moved since the check. Private mode still holds.
/// Stubbed Accessibility only: nothing here reads a real screen or app.
@Suite struct SecureFieldPageRectsTests {
    typealias Tree = SecureFieldWebFocusTests.Tree

    static let window = CGRect(x: 0, y: 25, width: 1200, height: 800)
    static let pageFrame = CGRect(x: 0, y: 100, width: 1200, height: 2400)
    static let user = CGRect(x: 400, y: 300, width: 240, height: 22)
    static let password = CGRect(x: 400, y: 340, width: 240, height: 22)
    static let confirm = CGRect(x: 400, y: 380, width: 240, height: 22)
    static let scanned = CGRect(x: 1, y: 2, width: 30, height: 10)  // another field of the app (the scan)

    /// Page 2 of app 42 in window 99, inside scroll area 50 with scroll bars
    /// 51 and 52; text fields 10 (plain), 11 and 12 (password).
    static func tree() -> Tree {
        let t = Tree()
        t.focused[42] = .value(2)
        t.role[2] = .value("AXWebArea")
        t.window[2] = .value(99)
        t.frame[99] = .value(window)
        t.frame[2] = .value(pageFrame)
        t.parent[2] = .value(50)
        t.role[50] = .value("AXScrollArea")
        t.kids[50] = .value([2, 51, 52])
        t.role[51] = .value("AXScrollBar")
        t.role[52] = .value("AXScrollBar")
        t.number[51] = .value(0)
        t.number[52] = .value(0)
        t.field(10, secure: false, at: user)
        t.field(11, secure: true, at: password)
        t.field(12, secure: true, at: confirm)
        t.search[2] = .value([10, 11, 12])
        return t
    }

    /// Uptime of every page check's end, and of the frames' pixels after it.
    static let checkDone: UInt64 = 100
    static let later: UInt64 = 200

    final class Clock: @unchecked Sendable {
        var t = 0.0
        var queued: [() -> Void] = []
        var geometryReads = 0
    }

    /// A mask whose focus is page 2 (nothing in it focused), checked and
    /// measured with `tree`'s answers: the real `checkPage` and `geometry`.
    static func mask(_ tree: Tree) -> (SecureFieldMask, Clock) {
        let m = SecureFieldMask()
        let c = Clock()
        m.now = { c.t }
        m.uptime = { checkDone }
        m.trusted = { true }
        m.background = { c.queued.append($0) }
        m.focused = { _ in .webArea(page: 2) }
        m.scan = { _ in .init(rects: [scanned]) }
        var kept: [Int] = []
        m.checkPage = { SecureFieldMask.checkPage($0, tree.ops, keep: { kept = $0 }) }
        m.pageGeometry = { page in
            c.geometryReads += 1
            return SecureFieldMask.geometry(page: page, fields: kept, tree.ops)
        }
        return (m, c)
    }

    static func runAll(_ c: Clock) { while !c.queued.isEmpty { c.queued.removeFirst()() } }

    static func padded(_ r: CGRect) -> CGRect { r.insetBy(dx: -SecureFieldMask.fieldPad, dy: -SecureFieldMask.fieldPad) }

    // MARK: The check keeps every password field

    @Test func theCheckKeepsEveryPasswordFieldsFrameNotJustTheFirst() {
        let t = Self.tree()
        var kept: [Int] = []
        let result = SecureFieldMask.checkPage(2, t.ops, keep: { kept = $0 })
        #expect(result == .found(.init(window: Self.window, page: Self.pageFrame, scroll: [0, 0],
                                       fields: [Self.password, Self.confirm])))
        #expect(kept == [11, 12])
        // The walk (no search) finds both too, in different parts of the page.
        let w = Self.tree()
        w.search[2] = .absent
        w.kids[2] = .value([3, 4])
        w.role[3] = .value("AXGroup")
        w.role[4] = .value("AXGroup")
        w.kids[3] = .value([10, 11])
        w.kids[4] = .value([12])
        let walked = SecureFieldMask.checkPage(2, w.ops).fields
        #expect(walked.count == 2 && walked.contains(Self.password) && walked.contains(Self.confirm))
    }

    @Test func anyPasswordFieldWithoutAValidFrameFailsTheCheck() {
        let bad: [SecureFieldMask.AXRead<CGRect>] = [
            .absent, .failed(.cannotComplete),
            .value(CGRect(x: 400, y: 380, width: 0, height: 22)),
            .value(CGRect(x: 400, y: 380, width: 240, height: -1)),
            .value(CGRect(x: CGFloat.nan, y: 380, width: 240, height: 22)),
            .value(CGRect(x: 400, y: 380, width: CGFloat.infinity, height: 22)),
        ]
        for frame in bad {
            let t = Self.tree()
            t.frame[12] = frame  // the second password field; the first is fine
            #expect(SecureFieldMask.checkPage(2, t.ops) == .failed, "\(frame)")
        }
    }

    @Test func thePagesGeometryFailsClosed() {
        // No window, a window or page without a valid frame, a failed parent,
        // scroll area or scroll bar read: the check fails.
        let cases: [(Tree) -> Void] = [
            { $0.window[2] = .absent }, { $0.window[2] = .failed(.cannotComplete) },
            { $0.frame[99] = .absent }, { $0.frame[2] = .value(.zero) },
            { $0.parent[2] = .failed(.cannotComplete) }, { $0.role[50] = .failed(.cannotComplete) },
            { $0.kids[50] = .failed(.cannotComplete) }, { $0.role[52] = .failed(.cannotComplete) },
            { $0.number[51] = .absent }, { $0.number[51] = .failed(.cannotComplete) },
            { $0.number[51] = .value(.nan) },
        ]
        for (i, change) in cases.enumerated() {
            let t = Self.tree()
            change(t)
            #expect(SecureFieldMask.checkPage(2, t.ops) == .failed, "case \(i)")
        }
        // A page outside a scroll area has no scroll bars to read.
        let t = Self.tree()
        t.parent[2] = .absent
        #expect(SecureFieldMask.checkPage(2, t.ops) == .found(.init(window: Self.window, page: Self.pageFrame,
                                                                     scroll: [], fields: [Self.password, Self.confirm])))
    }

    // MARK: Drive sends the page with its fields blacked out

    @Test func drivePassesAPageWithPasswordFieldsAndNothingFocused() {
        let (m, c) = Self.mask(Self.tree())
        #expect(m.verdict(.screen(front: 42), pixelsAt: Self.later) == .hold(.webFieldUnknown))  // not checked yet
        Self.runAll(c)
        #expect(m.verdict(.screen(front: 42), pixelsAt: Self.later) == .mask([Self.padded(Self.password), Self.padded(Self.confirm), Self.scanned]))
        // No front app to scan: the page's fields alone.
        #expect(m.verdict(.screen(front: nil), pixelsAt: Self.later) == .mask([Self.padded(Self.password), Self.padded(Self.confirm)]))
    }

    @Test func eachMaskedRectIsPaddedAndCoversItsField() {
        let (m, c) = Self.mask(Self.tree())
        _ = m.verdict(.screen(front: nil), pixelsAt: Self.later)
        Self.runAll(c)
        guard case .mask(let rects) = m.verdict(.screen(front: nil), pixelsAt: Self.later) else { Issue.record("held"); return }
        #expect(SecureFieldMask.fieldPad >= 2)
        for (rect, field) in zip(rects, [Self.password, Self.confirm]) {
            #expect(rect.contains(field) && rect.width == field.width + 2 * SecureFieldMask.fieldPad
                && rect.height == field.height + 2 * SecureFieldMask.fieldPad)
        }
    }

    // MARK: Stale rects: anything that moved since the check holds that frame

    @Test func aScrollBetweenCheckAndCaptureHoldsThatFrame() {
        let t = Self.tree()
        let (m, c) = Self.mask(t)
        _ = m.verdict(.screen(front: 42), pixelsAt: Self.later)
        Self.runAll(c)
        guard case .mask = m.verdict(.screen(front: 42), pixelsAt: Self.later) else { Issue.record("held before the scroll"); return }
        // Scrolled after the check: the page moved up and so did its fields.
        t.frame[2] = .value(Self.pageFrame.offsetBy(dx: 0, dy: -120))
        t.frame[11] = .value(Self.password.offsetBy(dx: 0, dy: -120))
        t.frame[12] = .value(Self.confirm.offsetBy(dx: 0, dy: -120))
        t.number[52] = .value(0.05)
        #expect(m.verdict(.screen(front: 42), pixelsAt: Self.later) == .hold(.webPageMoved))
        // Only the scroll bar moved (a page that reports no new frame): held.
        let s = Self.tree()
        let (m2, c2) = Self.mask(s)
        _ = m2.verdict(.screen(front: 42), pixelsAt: Self.later)
        Self.runAll(c2)
        s.number[52] = .value(0.05)
        #expect(m2.verdict(.screen(front: 42), pixelsAt: Self.later) == .hold(.webPageMoved))
        // Only the page frame moved (no scroll bars at all): held.
        let p = Self.tree()
        p.parent[2] = .absent
        let (m3, c3) = Self.mask(p)
        _ = m3.verdict(.screen(front: 42), pixelsAt: Self.later)
        Self.runAll(c3)
        p.frame[2] = .value(Self.pageFrame.offsetBy(dx: 0, dy: -1))
        #expect(m3.verdict(.screen(front: 42), pixelsAt: Self.later) == .hold(.webPageMoved))
        // A field moved without a scroll (the page laid out again): held.
        let l = Self.tree()
        let (m4, c4) = Self.mask(l)
        _ = m4.verdict(.screen(front: 42), pixelsAt: Self.later)
        Self.runAll(c4)
        l.frame[12] = .value(Self.confirm.offsetBy(dx: 0, dy: 30))
        #expect(m4.verdict(.screen(front: 42), pixelsAt: Self.later) == .hold(.webPageMoved))
    }

    @Test func theNextCheckAfterTheScrollSendsAgainWithBothChecksFields() {
        let t = Self.tree()
        let (m, c) = Self.mask(t)
        _ = m.verdict(.screen(front: nil), pixelsAt: Self.later)
        Self.runAll(c)
        let moved = Self.password.offsetBy(dx: 0, dy: -120), movedConfirm = Self.confirm.offsetBy(dx: 0, dy: -120)
        t.frame[2] = .value(Self.pageFrame.offsetBy(dx: 0, dy: -120))
        t.frame[11] = .value(moved)
        t.frame[12] = .value(movedConfirm)
        #expect(m.verdict(.screen(front: nil), pixelsAt: Self.later) == .hold(.webPageMoved))
        c.t = 0.6  // the re-check is due
        _ = m.verdict(.screen(front: nil), pixelsAt: Self.later)
        Self.runAll(c)
        // The new check's fields, and the previous check's (where the pixels may still show them).
        #expect(m.verdict(.screen(front: nil), pixelsAt: Self.later) == .mask([moved, movedConfirm, Self.password, Self.confirm].map(Self.padded)))
        // A clean check after that still blacks out the last fields found.
        t.search[2] = .value([10])
        c.t = 1.2
        _ = m.verdict(.screen(front: nil), pixelsAt: Self.later)
        Self.runAll(c)
        #expect(m.verdict(.screen(front: nil), pixelsAt: Self.later) == .mask([moved, movedConfirm].map(Self.padded)))
    }

    /// A scroll that ended after this frame's pixels and before the check:
    /// the check and the read at capture agree, but the pixels show the
    /// fields where they were. Only pixels taken after the check pass.
    @Test func pixelsFromBeforeTheCheckAreHeld() {
        let (m, c) = Self.mask(Self.tree())
        _ = m.verdict(.screen(front: 42), pixelsAt: Self.later)
        Self.runAll(c)
        #expect(m.verdict(.screen(front: 42), pixelsAt: Self.checkDone - 1) == .hold(.webPageMoved))
        #expect(m.verdict(.screen(front: 42), pixelsAt: Self.checkDone) == .hold(.webPageMoved))
        #expect(m.verdict(.screen(front: 42)) == .hold(.webPageMoved))  // pixels of unknown time
        guard case .mask = m.verdict(.screen(front: 42), pixelsAt: Self.checkDone + 1) else { Issue.record("held"); return }
        // A clean page needs no pixel time, as before.
        let t = Self.tree()
        t.search[2] = .value([10])
        let (clean, cc) = Self.mask(t)
        _ = clean.verdict(.screen(front: 42))
        Self.runAll(cc)
        #expect(clean.verdict(.screen(front: 42)) == .mask([Self.scanned]))
    }

    @Test func aWindowMoveBetweenCheckAndCaptureHoldsThatFrame() {
        for moved in [Self.window.offsetBy(dx: 1, dy: 0), Self.window.offsetBy(dx: 0, dy: -40),
                      CGRect(x: 0, y: 25, width: 1100, height: 800)] {
            let t = Self.tree()
            let (m, c) = Self.mask(t)
            _ = m.verdict(.screen(front: 42), pixelsAt: Self.later)
            Self.runAll(c)
            guard case .mask = m.verdict(.screen(front: 42), pixelsAt: Self.later) else { Issue.record("held before the move"); return }
            t.frame[99] = .value(moved)
            #expect(m.verdict(.screen(front: 42), pixelsAt: Self.later) == .hold(.webPageMoved), "\(moved)")
            t.frame[99] = .value(Self.window)  // back where the check saw it
            guard case .mask = m.verdict(.screen(front: 42), pixelsAt: Self.later) else { Issue.record("held after the move back"); return }
        }
    }

    @Test func aGeometryReadThatFailsAtCaptureHolds() {
        let t = Self.tree()
        let (m, c) = Self.mask(t)
        _ = m.verdict(.screen(front: 42), pixelsAt: Self.later)
        Self.runAll(c)
        t.frame[11] = .failed(.cannotComplete)
        #expect(m.verdict(.screen(front: 42), pixelsAt: Self.later) == .hold(.webPageMoved))
        t.frame[11] = .value(Self.password)
        t.window[2] = .failed(.cannotComplete)
        #expect(m.verdict(.screen(front: 42), pixelsAt: Self.later) == .hold(.webPageMoved))
        // No geometry at all (a timeout, a forgotten page): held.
        m.pageGeometry = { _ in nil }
        #expect(m.verdict(.screen(front: 42), pixelsAt: Self.later) == .hold(.webPageMoved))
    }

    @Test func aStaleCheckStillHolds() {
        let (m, c) = Self.mask(Self.tree())
        _ = m.verdict(.screen(front: 42), pixelsAt: Self.later)
        Self.runAll(c)
        c.t = 0.6
        _ = m.verdict(.screen(front: 42), pixelsAt: Self.later)
        c.queued.removeAll()  // the re-check never comes back
        c.t = 1.1
        #expect(m.verdict(.screen(front: 42), pixelsAt: Self.later) == .hold(.webFieldUnknown))
    }

    @Test func aFieldWithoutAFrameHoldsTheWholeFrame() {
        let t = Self.tree()
        t.frame[12] = .absent
        let (m, c) = Self.mask(t)
        _ = m.verdict(.screen(front: 42), pixelsAt: Self.later)
        Self.runAll(c)
        #expect(m.verdict(.screen(front: 42), pixelsAt: Self.later) == .hold(.webFieldUnknown))
    }

    // MARK: Private mode is unchanged

    @Test func privateModeStillHoldsOnAPageWithPasswordFields() {
        let t = Self.tree()
        let (m, c) = Self.mask(t)
        _ = m.verdict(.app(42))
        Self.runAll(c)
        #expect(m.verdict(.app(42)) == .hold(.webFieldUnknown))
        #expect(c.geometryReads == 0)  // never measured: the found page holds as before
        // Found, then clean: exactly what Private mode sent before, the scan's field only.
        t.search[2] = .value([10])
        c.t = 0.6
        _ = m.verdict(.app(42))
        Self.runAll(c)
        #expect(m.verdict(.app(42)) == .mask([Self.scanned]))
        // The same mask in Drive also blacks out the fields of the check before.
        #expect(m.verdict(.screen(front: 42), pixelsAt: Self.later) == .mask([Self.padded(Self.password), Self.padded(Self.confirm), Self.scanned]))
    }

    @Test func theNewHoldReasonFitsTheBrainsLimit() {
        let why = SecureFieldMask.Hold.webPageMoved
        #expect(why.rawValue.count <= 200 && why.rawValue.hasPrefix("frame held:"))
        #expect(!why.overlayText.isEmpty)
    }

    // MARK: Pixels: full cover at every scale and on every display

    /// `img` rendered to RGBA8, top-left origin, no color matching.
    static func pixels(_ img: CIImage, width: Int, height: Int) -> [UInt8] {
        var out = [UInt8](repeating: 0, count: width * height * 4)
        CIContext(options: [.workingColorSpace: NSNull()]).render(
            img, toBitmap: &out, rowBytes: width * 4, bounds: CGRect(x: 0, y: 0, width: width, height: height),
            format: .RGBA8, colorSpace: nil)
        return out
    }

    /// The ring around a field that must be black too (a focus ring is
    /// about 3 pt), whatever `fieldPad` is.
    static let ring: CGFloat = 3

    /// Every frame pixel the field and its `ring` touch is black, in a frame
    /// of `area` sent at `width` x `height` pixels. Returns how many pixels
    /// were checked.
    @discardableResult
    static func expectCovered(_ field: CGRect, area: DisplayGeometry, width: Int, height: Int,
                              sourceLocation: SourceLocation = #_sourceLocation) -> Int {
        let white = CIImage(color: .white).cropped(to: CGRect(x: 0, y: 0, width: width, height: height))
        let out = ScreenCapturer.redacted(white, fields: [SecureFieldMask.padded(field)], width: width, height: height, area: area)
        let px = pixels(out, width: width, height: height)
        let sx = Double(width) / area.widthPt, sy = Double(height) / area.heightPt
        let ring = field.insetBy(dx: -Self.ring, dy: -Self.ring)
        // Any pixel that overlaps the padded field at all, clipped to the frame.
        let x0 = max(0, Int(((Double(ring.minX) - area.x) * sx).rounded(.down)))
        let x1 = min(width, Int(((Double(ring.maxX) - area.x) * sx).rounded(.up)))
        let y0 = max(0, Int(((Double(ring.minY) - area.y) * sy).rounded(.down)))
        let y1 = min(height, Int(((Double(ring.maxY) - area.y) * sy).rounded(.up)))
        var checked = 0, lit = 0
        if x0 < x1, y0 < y1 {
            for y in y0..<y1 {
                for x in x0..<x1 {
                    let i = (y * width + x) * 4
                    if px[i] > 0 || px[i + 1] > 0 || px[i + 2] > 0 { lit += 1 }
                    checked += 1
                }
            }
        }
        #expect(lit == 0, "\(lit) of \(checked) pixels of \(field) not black", sourceLocation: sourceLocation)
        // Outside the cover, the frame is left as it was.
        let fx = min(width - 1, x1 + 6), fy = min(height - 1, y1 + 6)
        if fx >= x1 + 4, fy >= y1 + 4 { #expect(px[(fy * width + fx) * 4] == 255, sourceLocation: sourceLocation) }
        return checked
    }

    /// Fields at fractional positions and sizes (as pages report them).
    static let fields = [
        CGRect(x: 100.3, y: 80.6, width: 240.25, height: 21.5),
        CGRect(x: 7.75, y: 3.1, width: 33.3, height: 9.9),
        CGRect(x: 600.5, y: 400.5, width: 0.5, height: 0.5),
    ]

    @Test(arguments: [1.0, 2.0, 3.0])
    func everyRectFullyCoversItsFieldAtEveryScale(scale: Double) {
        // A 1280 x 800 pt display at this scale, sent at full size and downscaled to the 1280 px edge.
        let area = DisplayGeometry(id: 1, x: 0, y: 0, widthPt: 1280, heightPt: 800, scale: scale)
        for (w, h) in [(Int(1280 * scale), Int(800 * scale)), (1280, 800), (853, 533)] {
            for f in Self.fields { #expect(Self.expectCovered(f, area: area, width: w, height: h) > 0) }
        }
    }

    @Test func retinaFramesCoverEveryDevicePixelOfTheField() {
        // A 2x MacBook display (1512 x 982 pt, 3024 x 1964 px), sent at full resolution.
        let area = DisplayGeometry(id: 1, x: 0, y: 0, widthPt: 1512, heightPt: 982, scale: 2)
        let field = CGRect(x: 431.5, y: 288.25, width: 280, height: 28.5)
        let checked = Self.expectCovered(field, area: area, width: 3024, height: 1964)
        // Every device pixel of the field and its ring: (280 + 6) x (28.5 + 6) pt at 2x.
        #expect(checked >= 572 * 69)
    }

    @Test func everyDisplayCoversItsPartOfEveryField() {
        // Main 1440 x 900 pt at 2x; a 1x display to its left and lower; a 2x one above.
        let main = DisplayGeometry(id: 1, x: 0, y: 0, widthPt: 1440, heightPt: 900, scale: 2)
        let left = DisplayGeometry(id: 2, x: -1920, y: 180, widthPt: 1920, heightPt: 1080, scale: 1)
        let above = DisplayGeometry(id: 3, x: 200, y: -1117, widthPt: 1728, heightPt: 1117, scale: 2)
        let displays = [main, left, above]
        let fields = [
            CGRect(x: -900.5, y: 500.25, width: 240, height: 22),  // on the left display
            CGRect(x: 300.5, y: -400.75, width: 240, height: 22),  // on the one above
            CGRect(x: -120.5, y: 600, width: 240, height: 22),  // across the left and main displays
            CGRect(x: 400, y: -11, width: 240, height: 22),  // across main and the one above
        ]
        for d in displays {
            for (w, h) in [(Int(d.widthPt * d.scale), Int(d.heightPt * d.scale)), (1280, Int(1280 * d.heightPt / d.widthPt))] {
                for f in fields where SecureFieldMask.padded(f).intersects(CGRect(x: d.x, y: d.y, width: d.widthPt, height: d.heightPt)) {
                    #expect(Self.expectCovered(f, area: d, width: w, height: h) > 0, "display \(d.id) \(w)x\(h) \(f)")
                }
            }
        }
        // Each straddling field shows on both displays, and is covered on each.
        #expect(displays.filter { SecureFieldMask.padded(fields[2]).intersects(CGRect(x: $0.x, y: $0.y, width: $0.widthPt, height: $0.heightPt)) }.count == 2)
        #expect(displays.filter { SecureFieldMask.padded(fields[3]).intersects(CGRect(x: $0.x, y: $0.y, width: $0.widthPt, height: $0.heightPt)) }.count == 2)
    }

    // MARK: A whole Drive frame

    @Test func aDriveFrameIsSentWithThePagesPasswordFieldsBlackedOut() throws {
        // The capture's 80 x 60 pt area at (-240, 40), 160 x 120 px (2x), like SecureFieldMaskTests.
        let area = SecureFieldMaskTests.area
        let t = Self.tree()
        t.frame[11] = .value(CGRect(x: -220, y: 45, width: 20, height: 12))
        t.frame[12] = .value(CGRect(x: -200, y: 70, width: 30, height: 10))
        let (m, c) = Self.mask(t)
        m.scan = { _ in .init(rects: []) }
        m.uptime = { 5_000 }  // the check is done at 5 µs of uptime
        var frames = [CapturedFrame]()
        // The frame's capture time reaches the mask as uptime, as the default `secureFields` passes it.
        let clock = SessionClock(startNanos: 1_000)
        let capture = ScreenCapturer(options: CaptureOptions(), clock: clock) { frames.append($0) }
        var times: [UInt64?] = []
        capture.secureFields = { scope in
            times.append(capture.framePixelsAt)
            return m.verdict(scope, pixelsAt: capture.framePixelsAt)
        }
        capture.emit(try SecureFieldMaskTests.white(), width: 160, height: 120, changed: [], area: area, captured: 0.5)
        #expect(frames.isEmpty)  // the page is not checked yet: held
        Self.runAll(c)
        capture.emit(try SecureFieldMaskTests.white(), width: 160, height: 120, changed: [], area: area)
        #expect(frames.isEmpty)  // pixels of unknown time: held
        capture.emit(try SecureFieldMaskTests.white(), width: 160, height: 120, changed: [], area: area, captured: 0.5)
        #expect(times == [500_001_000, nil, 500_001_000])
        let frame = try #require(frames.first)
        let luma = MaskTests.luma(frame.jpeg)
        #expect(luma.px[20 * 160 + 60] < 10)  // (-220, 45) pt -> (40, 10) px
        #expect(luma.px[(30 * 2 + 10) * 160 + 2 * 40 + 30] < 10)  // inside the second field
        #expect(luma.px[100 * 160 + 150] > 240)  // the rest of the frame is sent as it is
        // Scrolled before the next frame: that frame is not sent.
        t.frame[2] = .value(Self.pageFrame.offsetBy(dx: 0, dy: -50))
        capture.emit(try SecureFieldMaskTests.white(), width: 160, height: 120, changed: [], area: area, captured: 0.6)
        #expect(frames.count == 1)
    }
}
