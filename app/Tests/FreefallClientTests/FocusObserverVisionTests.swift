import AppKit
import CoreGraphics
import Foundation
import Testing
@testable import FreefallClient
@testable import FreefallCore

private final class LaneBFixtureApp: NSRunningApplication, @unchecked Sendable {
    override var localizedName: String? { "Canvas Fixture" }
    override var processIdentifier: pid_t { 5151 }
    override var bundleIdentifier: String? { "ai.freefall.canvas-fixture" }
    override var bundleURL: URL? { nil }
}

@Suite(.serialized) struct FocusObserverVisionTests {
    // MARK: - Focus Resolution & Recovery (Zero Faking)

    @Test func appFocusWinsWithoutTouchingSystemWide() {
        var sysCalled = false
        let res = AXFocusResolution.resolve(
            appFocus: { "app-field" },
            systemWideFocus: { sysCalled = true; return ("sys-field", 42) },
            targetPID: 42,
            ownPID: 99
        )
        #expect(res?.element == "app-field")
        #expect(res?.source == .app)
        #expect(!sysCalled)
    }

    @Test func systemWideFallbackRecoversOnlyMatchingPID() {
        let matched = AXFocusResolution.resolve(
            appFocus: { nil as String? },
            systemWideFocus: { ("sys-field", 42) },
            targetPID: 42,
            ownPID: 99
        )
        #expect(matched?.element == "sys-field")
        #expect(matched?.source == .systemWide)

        // Different PID: strictly fail-closed, never leak another app's focus.
        let wrongPID = AXFocusResolution.resolve(
            appFocus: { nil as String? },
            systemWideFocus: { ("other-app-field", 77) },
            targetPID: 42,
            ownPID: 99
        )
        #expect(wrongPID == nil)

        // Own PID: never target Freefall itself.
        let own = AXFocusResolution.resolve(
            appFocus: { nil as String? },
            systemWideFocus: { ("own-field", 99) },
            targetPID: 99,
            ownPID: 99
        )
        #expect(own == nil)
    }

    @Test func boundedSettleRecoversTransientNilAndFailsClosedWhenAbsent() {
        var clock = 10.0
        var calls = 0
        let recovered = AXFocusResolution.resolveWithSettle(
            targetPID: 42,
            ownPID: 99,
            budget: 0.12,
            retryStep: 0.025,
            now: { clock },
            waitNext: { dt in clock += dt; return true },
            appFocus: {
                calls += 1
                return calls >= 3 ? "recovered-field" : nil
            },
            systemWideFocus: { nil }
        )
        #expect(recovered?.element == "recovered-field")
        #expect(recovered?.source == .app)
        #expect(recovered?.retries == 2)

        // Persistent nil: fails closed once budget expires, zero fabrication.
        clock = 20.0
        let absent = AXFocusResolution.resolveWithSettle(
            targetPID: 42,
            ownPID: 99,
            budget: 0.10,
            retryStep: 0.025,
            now: { clock },
            waitNext: { dt in clock += dt; return false },
            appFocus: { nil as String? },
            systemWideFocus: { nil }
        )
        #expect(absent == nil)
        #expect(clock >= 20.10)
    }

    @MainActor @Test func reportFocusNowRetriesBoundedlyOnTransientNilAndFailsClosedWhenNil() async throws {
        var cfg = SessionConfig()
        cfg.captureEnabled = false
        cfg.inputTap = false
        cfg.mode = .drive
        let s = ClientSession(config: cfg)
        let app: NSRunningApplication = LaneBFixtureApp()
        s.appForAX = { _, _ in app }
        s.readFocusContainer = { _ in nil }
        s.focusReadTrusted = { true }
        s.readingFocus = true
        s.focusNilRetryBudget = 0.08
        s.focusNilRetryStep = 0.01
        s.lastRanCmd = "c_000000000001"

        final class Counter: @unchecked Sendable {
            private let lock = NSLock()
            var n = 0
            func next() -> Int { lock.withLock { n += 1; return n } }
        }
        let counter = Counter()
        s.readFocusNow = { _ in
            counter.next() < 3 ? nil : ("AXTextArea", "Note body", "", nil)
        }
        final class Sent: @unchecked Sendable {
            private let lock = NSLock()
            var envs: [Envelope] = []
            func add(_ e: Envelope) { lock.withLock { envs.append(e) } }
            var states: [Envelope] { lock.withLock { envs.filter { $0.type == EventType.clientState } } }
        }
        let sent = Sent()
        s.connection.sentTap = { sent.add($0) }

        var done = false
        s.reportFocusNow { done = true }
        for _ in 0..<200 where !done { try await Task.sleep(nanoseconds: 5_000_000) }
        #expect(done)
        let env = try #require(sent.states.last)
        guard case .object(let o) = env.data, case .object(let f)? = o["ax_focus"] else {
            Issue.record("expected recovered ax_focus")
            return
        }
        #expect(f["role"] == .string("AXTextArea") && f["title"] == .string("Note body"))

        // When focus stays genuinely nil, it must fail closed with ax_focus nil.
        s.readFocusNow = { _ in nil }
        s.lastState = nil
        done = false
        s.reportFocusNow { done = true }
        for _ in 0..<200 where !done { try await Task.sleep(nanoseconds: 5_000_000) }
        #expect(done)
        let nilEnv = try #require(sent.states.last)
        if case .object(let o2) = nilEnv.data {
            #expect(o2["ax_focus"] == nil || o2["ax_focus"] == .null)
        }
    }

    @MainActor @Test func answerFocusRecoversMidTransitionNilButFailsClosedOnDisagreement() async throws {
        typealias Focus = (role: String, title: String, context: String, chrome: Bool?)
        let field: Focus = ("AXTextField", "Search", "", nil)
        let other: Focus = ("AXButton", "Send", "", nil)

        func ask(_ reads: [Focus?]) async throws -> [String: JSONValue]? {
            var cfg = SessionConfig()
            cfg.captureEnabled = false
            cfg.inputTap = false
            cfg.mode = .drive
            let s = ClientSession(config: cfg)
            let app: NSRunningApplication = LaneBFixtureApp()
            s.appForAX = { _, _ in app }
            s.readFocusContainer = { _ in nil }
            s.focusReadTrusted = { true }
            s.keysBundleNow = { app.bundleIdentifier }
            s.focusReadSettle = 0
            s.focusReadGap = 0
            s.lastRanCmd = "c_000000000009"
            s.lastFinishedAt = s.clock.now()
            final class Box: @unchecked Sendable {
                private let lock = NSLock()
                var list: [Focus?]
                init(_ l: [Focus?]) { list = l }
                func next() -> Focus? { lock.withLock { list.isEmpty ? nil : list.removeFirst() } }
            }
            let box = Box(reads)
            s.readFocusNow = { _ in box.next() }
            final class Sent: @unchecked Sendable {
                private let lock = NSLock()
                var envs: [Envelope] = []
                func add(_ e: Envelope) { lock.withLock { envs.append(e) } }
                var all: [Envelope] { lock.withLock { envs } }
            }
            let sent = Sent()
            s.connection.sentTap = { sent.add($0) }
            s.answerAX(AXQuery(query_id: "q_focus", app: nil, focus: true, after_cmd: "c_000000000009"))
            for _ in 0..<200 where !sent.all.contains(where: { $0.type == EventType.axResult }) {
                try await Task.sleep(nanoseconds: 5_000_000)
            }
            let env = try #require(sent.all.first { $0.type == EventType.axResult })
            guard case .object(let o) = env.data, case .object(let f)? = o["focus"] else { return nil }
            return f
        }

        // Focus arrived mid-transition between read 1 and read 2, then held steady on read 3.
        let recovered = try await ask([nil, field, field])
        #expect(recovered?["role"] == .string("AXTextField"))
        #expect(recovered?["title"] == .string("Search"))

        // Read 3 disagreed with read 2 -> fail closed.
        let unstable = try await ask([nil, field, other])
        #expect(unstable == nil)

        // Genuinely absent -> fail closed.
        let absent = try await ask([nil, nil])
        #expect(absent == nil)
    }

    // MARK: - Event-Driven AXObserver Settle

    @Test func axWatcherCoversAllFiveNotifications() {
        #expect(AXUIWatcher.watchedNotifications.count == 5)
        for kind in AXUIEventKind.allCases {
            #expect(AXUIEventKind(axNotification: kind.axNotification) == kind)
        }
    }

    @Test func axSettlePolicyFinishesEarlyOnFocusAndWaitsForOpeningSheets() {
        let t0 = 100.0
        // No events yet -> await event.
        let d0 = AXSettlePolicy.evaluate(actionAt: t0, now: t0 + 0.02, events: [])
        #expect(d0 == .wait(until: t0 + 0.35, reason: "awaiting_event"))

        // Focus changed at +20 ms, quiet window (50 ms) elapsed at +75 ms -> settles early!
        let focusEv = AXUIEvent(kind: .focusedElementChanged, pid: 42, timestamp: t0 + 0.02, sequence: 1)
        let dWait = AXSettlePolicy.evaluate(actionAt: t0, now: t0 + 0.04, events: [focusEv])
        #expect(dWait == .wait(until: t0 + 0.07, reason: "settling"))
        let dSettled = AXSettlePolicy.evaluate(actionAt: t0, now: t0 + 0.075, events: [focusEv])
        #expect(dSettled.isSettled)
        if case .settled(_, let reason) = dSettled { #expect(reason == "focus_settled") }

        // Sheet opened at +30 ms -> MUST STILL WAIT through sheetGraceWindow (250 ms) even after focus changed!
        let sheetEv = AXUIEvent(kind: .sheetCreated, pid: 42, timestamp: t0 + 0.03, sequence: 2)
        let focusInSheet = AXUIEvent(kind: .focusedElementChanged, pid: 42, timestamp: t0 + 0.04, sequence: 3)
        let dSheetHold = AXSettlePolicy.evaluate(actionAt: t0, now: t0 + 0.12, events: [sheetEv, focusInSheet])
        #expect(!dSheetHold.isSettled)
        if case .wait(_, let reason) = dSheetHold { #expect(reason == "sheet_opening") }

        let dSheetDone = AXSettlePolicy.evaluate(actionAt: t0, now: t0 + 0.29, events: [sheetEv, focusInSheet])
        #expect(dSheetDone.isSettled)
        if case .settled(_, let reason) = dSheetDone { #expect(reason == "sheet_settled") }

        // Max wait bounds any settle.
        let dCap = AXSettlePolicy.evaluate(actionAt: t0, now: t0 + 0.40, events: [])
        if case .settled(_, let reason) = dCap { #expect(reason == "timeout") } else { Issue.record("expected timeout") }
    }

    @Test func axWatcherWakesImmediatelyOnSyntheticFocusEvent() {
        let watcher = AXUIWatcher()
        let seq = watcher.currentSequence
        let start = ProcessInfo.processInfo.systemUptime
        DispatchQueue.global().asyncAfter(deadline: .now() + 0.02) {
            watcher.recordSyntheticEvent(.focusedElementChanged, pid: 5151)
        }
        let woke = watcher.waitForFocusChange(since: seq, timeout: 0.5)
        let elapsed = ProcessInfo.processInfo.systemUptime - start
        #expect(woke)
        #expect(elapsed < 0.25, "expected immediate wakeup, took \(elapsed)s")
        watcher.stop()
    }

    // MARK: - Apple Vision OCR Tier-1.5 Fallback

    @Test func visionRectConversionHandlesCropAndBottomLeftOrigin() {
        // Crop starts at (100, 50), size 400x200 inside a 1000x800 frame.
        // Vision rect (0.25, 0.5, 0.5, 0.25) in bottom-left coords:
        // x = 100 + 0.25*400 = 200
        // y = 50 + (1.0 - 0.75)*200 = 100
        // w = 200, h = 50
        let shot = VisionOCR.visionRectToShot(
            CGRect(x: 0.25, y: 0.5, width: 0.5, height: 0.25),
            cropRect: CGRect(x: 100, y: 50, width: 400, height: 200),
            frameWidth: 1000,
            frameHeight: 800
        )
        #expect(abs(shot.minX - 200) < 0.5)
        #expect(abs(shot.minY - 100) < 0.5)
        #expect(abs(shot.width - 200) < 0.5)
        #expect(abs(shot.height - 50) < 0.5)
    }

    @Test func visionOCRStrictlyDisabledOnSecureContextsAndExcludesSecureRects() {
        #expect(VisionOCR.isSafeForOCR(secureInput: false, focusedIsSecure: false, sourceHidden: false))
        #expect(!VisionOCR.isSafeForOCR(secureInput: true, focusedIsSecure: false, sourceHidden: false))
        #expect(!VisionOCR.isSafeForOCR(secureInput: false, focusedIsSecure: true, sourceHidden: false))
        #expect(!VisionOCR.isSafeForOCR(secureInput: false, focusedIsSecure: false, sourceHidden: true))

        let secureBox = CGRect(x: 100, y: 200, width: 180, height: 30)
        #expect(VisionOCR.overlapsExcluded(CGRect(x: 110, y: 205, width: 40, height: 20), excluded: [secureBox]))
        #expect(VisionOCR.overlapsExcluded(CGRect(x: 284, y: 205, width: 40, height: 20), excluded: [secureBox]))  // within 6px margin
        #expect(!VisionOCR.overlapsExcluded(CGRect(x: 400, y: 400, width: 60, height: 24), excluded: [secureBox]))
    }

    /// Render crisp high-contrast labels onto a CGImage and verify real on-device
    /// Apple Vision `VNRecognizeTextRequest` locates the target label with a
    /// valid bounding box and confidence, and drops it when overlapped by a
    /// secure field rect.
    @Test func onDeviceVisionOCRLocatesRenderedButtonLabelAndRespectsSecureExclusion() throws {
        let w = 640, h = 240
        let rep = try #require(NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: w, pixelsHigh: h, bitsPerSample: 8,
            samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
            colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0
        ))
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        NSColor.white.setFill()
        NSRect(x: 0, y: 0, width: w, height: h).fill()
        let attrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 36, weight: .semibold),
            .foregroundColor: NSColor.black,
        ]
        // AppKit origin is bottom-left: y=150 is near top (~y=50 in top-left frame coords).
        NSAttributedString(string: "Export", attributes: attrs).draw(at: NSPoint(x: 60, y: 150))
        NSAttributedString(string: "Cancel", attributes: attrs).draw(at: NSPoint(x: 360, y: 60))
        NSGraphicsContext.restoreGraphicsState()

        let cgImage = try #require(rep.cgImage)
        let display = DisplayGeometry(id: 1, x: 0, y: 0, widthPt: Double(w), heightPt: Double(h), scale: 1)
        let mapping = Mapping(shotW: w, shotH: h, display: display)

        let hits = VisionOCR.findNamed(query: "Export", in: cgImage, mapping: mapping, mode: .accurate)
        #expect(!hits.isEmpty, "Vision OCR should find rendered 'Export' label")
        let first = try #require(hits.first)
        #expect(first.confidence >= 0.5)
        #expect(first.shotRect.minX < 250 && first.shotRect.minY < 130)
        #expect(first.shotRect.width > 20 && first.shotRect.height > 10)

        // Placing a password-field exclusion rect over the hit must drop it completely.
        let excluded = VisionOCR.findNamed(
            query: "Export", in: cgImage, mapping: mapping,
            excludingShotRects: [first.shotRect], mode: .accurate
        )
        #expect(excluded.isEmpty)
    }

    @MainActor @Test func clientSessionOCRFallbackRespectsSecureGuardsAndExecutesClick() async throws {
        var cfg = SessionConfig()
        cfg.captureEnabled = false
        cfg.inputTap = false
        cfg.mode = .dryRun
        cfg.targetApp = "Canvas Fixture"
        let s = ClientSession(config: cfg)
        let app: NSRunningApplication = LaneBFixtureApp()
        s.appForAX = { _, _ in app }
        s.tableSourceShowing = { _ in PasswordManagers.Showing() }
        s.secureInputOn = { false }
        s.focusedIsSecureForOCR = { _ in false }
        s.secureShotRectsForOCR = { _, _ in [] }

        let display = DisplayGeometry(id: 1, x: 0, y: 0, widthPt: 800, heightPt: 600, scale: 1)
        let mapping = Mapping(shotW: 800, shotH: 600, display: display)
        s.latest = mapping
        s.latestFrameJPEG = (Data([0xFF, 0xD8, 0xFF]), mapping, 1)

        let match = VisionOCR.Match(
            text: "Export",
            shotRect: CGRect(x: 100, y: 80, width: 70, height: 26),
            globalRect: CGRect(x: 100, y: 80, width: 70, height: 26),
            confidence: 0.94
        )
        s.findNamedByOCR = { query, _, _, _ in query == "Export" ? [match] : [] }

        final class Sent: @unchecked Sendable {
            private let lock = NSLock()
            var envs: [Envelope] = []
            func add(_ e: Envelope) { lock.withLock { envs.append(e) } }
            var all: [Envelope] { lock.withLock { envs } }
        }
        let sent = Sent()
        s.connection.sentTap = { sent.add($0) }

        // 1. Secure input active -> OCR fallback MUST NOT run.
        s.secureInputOn = { true }
        s.answerAX(AXQuery(query_id: "q_sec", app: nil, name: "Export"))
        for _ in 0..<200 where !sent.all.contains(where: { $0.type == EventType.axResult }) {
            try await Task.sleep(nanoseconds: 5_000_000)
        }
        if case .object(let o) = sent.all.last(where: { $0.type == EventType.axResult })?.data {
            #expect(o["elements"] == .array([]))
            #expect(o["table"] == nil)
        }

        // 2. Safe context -> OCR fallback returns numbered match + table id.
        s.secureInputOn = { false }
        s.answerAX(AXQuery(query_id: "q_ok", app: nil, name: "Export"))
        for _ in 0..<200 where sent.all.filter({ $0.type == EventType.axResult }).count < 2 {
            try await Task.sleep(nanoseconds: 5_000_000)
        }
        let okEnv = try #require(sent.all.last { $0.type == EventType.axResult })
        guard case .object(let okData) = okEnv.data, case .string(let tableID)? = okData["table"] else {
            Issue.record("expected OCR table id")
            return
        }
        #expect(tableID.hasPrefix("ocr_"))

        // 3. ax_only on OCR target is refused (never bypasses full safety check).
        var doneOut: ExecOutcome?
        s.events.commandDone = { _, out in doneOut = out }
        s.queue = [WireCommand(cmdID: "c_axonly", line: "press #1", frameSeq: 1, mode: "dry-run",
                               element: .init(table: tableID, n: 1), axOnly: true)]
        s.pump()
        for _ in 0..<200 where doneOut == nil { try await Task.sleep(nanoseconds: 5_000_000) }
        #expect(doneOut?.error == "ax_focus_failed")

        // 4. Secure field overlapping OCR target at click time is refused with secure_field.
        doneOut = nil
        s.secureShotRectsForOCR = { _, _ in [CGRect(x: 95, y: 75, width: 80, height: 35)] }
        s.queue = [WireCommand(cmdID: "c_secfield", line: "press #1", frameSeq: 1, mode: "dry-run",
                               element: .init(table: tableID, n: 1))]
        s.pump()
        for _ in 0..<200 where doneOut == nil { try await Task.sleep(nanoseconds: 5_000_000) }
        #expect(doneOut?.error == "secure_field")

        // 5. Safe OCR target executes click and reports ocr metadata.
        doneOut = nil
        s.secureShotRectsForOCR = { _, _ in [] }
        s.queue = [WireCommand(cmdID: "c_click", line: "press #1", frameSeq: 1, mode: "dry-run",
                               element: .init(table: tableID, n: 1))]
        s.pump()
        for _ in 0..<200 where doneOut == nil { try await Task.sleep(nanoseconds: 5_000_000) }
        #expect(doneOut?.ok == true)
        #expect(doneOut?.observed["ocr_source"] == "vision")
        #expect(doneOut?.observed["ocr_confidence"] == "0.94")
    }

    // MARK: - Swift Semantic Wait Parser

    @Test func axWatcherRapidStartDeinitAndPostDeinitCallbackAreSafe() {
        // 1. Rapid runloop start + immediate deinit (without explicit stop()):
        //    each runloop must still tear down unconditionally and exit.
        let exited = DispatchSemaphore(value: 0)
        final class Counter: @unchecked Sendable {
            private let lock = NSLock()
            var n = 0
            func inc() { lock.withLock { n += 1 } }
            var value: Int { lock.withLock { n } }
        }
        let count = Counter()
        for _ in 0..<5 {
            var w: AXUIWatcher? = AXUIWatcher()
            w?.onRunLoopExited = {
                count.inc()
                exited.signal()
            }
            w?.ensureRunLoop()
            w = nil  // deinit triggers stop() + unconditional teardown on runloop
        }
        for _ in 0..<5 {
            #expect(exited.wait(timeout: .now() + 2.0) == .success)
        }
        #expect(count.value == 5)

        // 2. WeakWatcherBox refcon after watcher deallocation: callback must be a safe no-op.
        var w: AXUIWatcher? = AXUIWatcher()
        let retained = Unmanaged.passRetained(WeakWatcherBox(w!))
        let refcon = retained.toOpaque()
        w = nil  // watcher deallocates while observer refcon is still retained
        #expect(retained.takeUnretainedValue().watcher == nil)
        // Dispatch through the C callback seam with a dummy observer/element.
        var obs: AXObserver?
        let myPID = ProcessInfo.processInfo.processIdentifier
        if AXObserverCreate(myPID, axWatcherCallback, &obs) == .success, let obs {
            let el = AXUIElementCreateApplication(myPID)
            axWatcherCallback(obs, el, kAXFocusedUIElementChangedNotification as CFString, refcon)
        }
        retained.release()
    }

    @Test func axFocusWatcherWaiterDoesNotSpinWhenEarlyEventFiresWhileFocusIsNil() {
        let watcher = AXUIWatcher()
        watcher.watch(pid: 5151)
        let waitNext = AXFocusReader.makeWatcherWaiter(watcher: watcher, pid: 5151)
        DispatchQueue.global().asyncAfter(deadline: .now() + 0.01) {
            watcher.recordSyntheticEvent(.focusedElementChanged, pid: 5151)
        }
        var waitCalls = 0
        let result = AXFocusResolution.resolveWithSettle(
            targetPID: 5151,
            ownPID: 99,
            budget: 0.09,
            retryStep: 0.025,
            now: { ProcessInfo.processInfo.systemUptime },
            waitNext: { slice in
                waitCalls += 1
                return waitNext(slice)
            },
            appFocus: { nil as String? },
            systemWideFocus: { nil }
        )
        watcher.stop()
        #expect(result == nil)
        // Without advancing seq after wakeup, waitCalls would spin into tens of
        // thousands; with seq advancing, it blocks each 25ms slice (~4-5 calls).
        #expect(waitCalls >= 2 && waitCalls <= 8, "expected bounded blocking slices, got \(waitCalls)")
    }

    @MainActor @Test func runOCRElementRefusesStaleMappingCoveringWindowAndConfirmedSecure() async throws {
        var cfg = SessionConfig()
        cfg.captureEnabled = false
        cfg.inputTap = false
        cfg.mode = .dryRun
        cfg.targetApp = nil  // whole-screen mode
        let s = ClientSession(config: cfg)
        let app: NSRunningApplication = LaneBFixtureApp()
        s.frontPID = { app.processIdentifier }
        s.secureInputOn = { false }
        s.secureShotRectsForOCR = { _, _ in [] }
        s.screenWindows = {
            [ScreenTableFilter.Window(pid: app.processIdentifier, rect: CGRect(x: 0, y: 0, width: 800, height: 600), layer: 0)]
        }

        let display1 = DisplayGeometry(id: 1, x: 0, y: 0, widthPt: 800, heightPt: 600, scale: 1)
        let mapping1 = Mapping(shotW: 800, shotH: 600, display: display1)
        let mapping2 = Mapping(shotW: 1280, shotH: 800, display: DisplayGeometry(id: 1, x: 0, y: 0, widthPt: 1280, heightPt: 800, scale: 1))
        s.latest = mapping1

        let match = VisionOCR.Match(
            text: "Export",
            shotRect: CGRect(x: 100, y: 80, width: 70, height: 26),
            globalRect: CGRect(x: 100, y: 80, width: 70, height: 26),
            confidence: 0.92
        )
        let (tableID, _) = s.registerOCRTable([match], appPID: app.processIdentifier, mapping: mapping1)

        func pressOCR(id: String, confirmed: Bool = false) async -> ExecOutcome? {
            var got: ExecOutcome?
            s.events.commandDone = { _, out in got = out }
            s.queue = [WireCommand(cmdID: id, line: "press #1", frameSeq: 1, mode: "dry-run",
                                   element: .init(table: tableID, n: 1), confirmed: confirmed ? true : nil)]
            s.pump()
            for _ in 0..<200 where got == nil { try? await Task.sleep(nanoseconds: 5_000_000) }
            return got
        }

        // (a) Stale mapping -> refused with stale_target.
        s.latest = mapping2
        let staleMap = await pressOCR(id: "c_stale_map")
        #expect(staleMap?.ok == false && staleMap?.error == "stale_target")
        s.latest = mapping1

        // (b1) Another app came to front in whole-screen mode -> refused with stale_target.
        s.frontPID = { 9999 }
        let notFront = await pressOCR(id: "c_not_front")
        #expect(notFront?.ok == false && notFront?.error == "stale_target")
        s.frontPID = { app.processIdentifier }

        // (b2) Another window covers the OCR rect -> refused with stale_target / covered_by_window.
        s.screenWindows = {
            [
                ScreenTableFilter.Window(pid: 9999, rect: CGRect(x: 80, y: 60, width: 200, height: 100), layer: 0),
                ScreenTableFilter.Window(pid: app.processIdentifier, rect: CGRect(x: 0, y: 0, width: 800, height: 600), layer: 0),
            ]
        }
        let covered = await pressOCR(id: "c_covered")
        #expect(covered?.ok == false && covered?.error == "stale_target")
        #expect(covered?.observed["detail"] == "covered_by_window")
        s.screenWindows = {
            [ScreenTableFilter.Window(pid: app.processIdentifier, rect: CGRect(x: 0, y: 0, width: 800, height: 600), layer: 0)]
        }

        // (c1) Secure Input active STILL refuses even when confirmed == true.
        s.secureInputOn = { true }
        let secIn = await pressOCR(id: "c_sec_in_confirmed", confirmed: true)
        #expect(secIn?.ok == false && secIn?.error == "secure_field")
        s.secureInputOn = { false }

        // (c2) Overlapping password field STILL refuses even when confirmed == true.
        s.secureShotRectsForOCR = { _, _ in [CGRect(x: 95, y: 75, width: 80, height: 35)] }
        let secRect = await pressOCR(id: "c_sec_rect_confirmed", confirmed: true)
        #expect(secRect?.ok == false && secRect?.error == "secure_field")
        s.secureShotRectsForOCR = { _, _ in [] }

        // Clean uncovered safe click succeeds.
        let ok = await pressOCR(id: "c_ok_whole")
        #expect(ok?.ok == true && ok?.observed["ocr_source"] == "vision")
    }

    @Test func commandParserParsesWaitForAndWaitGone() {
        let p1 = CommandParser.parse("wait_for \"Download complete\"")
        #expect(p1?.command == .waitFor(text: "Download complete", ms: 5000))
        #expect(p1?.command?.isGuideSafe == true)
        #expect(p1?.command?.isMutating == false)

        let p2 = CommandParser.parse("wait_gone \"Loading...\" 2500")
        #expect(p2?.command == .waitGone(text: "Loading...", ms: 2500))
        #expect(p2?.command?.isGuideSafe == true)

        // Over 5000 ms is rejected.
        if case .rejected? = CommandParser.parse("wait_for \"Saved\" 9000")?.result {} else {
            Issue.record("expected rejection for timeout > 5000 ms")
        }
        // Empty text is rejected.
        if case .rejected? = CommandParser.parse("wait_for \"\"")?.result {} else {
            Issue.record("expected rejection for empty text")
        }
    }
}
