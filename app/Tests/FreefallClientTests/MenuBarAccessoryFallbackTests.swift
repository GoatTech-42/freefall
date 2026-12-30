import AppKit
import CoreGraphics
import Foundation
import Testing
@testable import FreefallClient
@testable import FreefallCore

private final class OffMainFixtureApp: NSRunningApplication, @unchecked Sendable {
    override var localizedName: String? { "Fixture OffMain 9b2d" }
    override var processIdentifier: pid_t { 99_998 }
    override var bundleIdentifier: String? { "ai.freefall.fixture-offmain-9b2d" }
    override var bundleURL: URL? { nil }
}

private final class LockedFlag: @unchecked Sendable {
    private let lock = NSLock()
    private var value: Bool?
    func set(_ v: Bool) { lock.lock(); value = v; lock.unlock() }
    func get() -> Bool? { lock.lock(); defer { lock.unlock() }; return value }
}

/// Issue #3650: an accessory app's invisible window under the menu bar
/// (Superwhisper 3.9.1: 240x160, layer 27, alpha 1) passes as a menu bar
/// panel, and in Drive the whole-screen table read it instead of the app in
/// front, so every table was empty and every line was refused. Offline: the
/// accessory app is a pid no process can have, so it lists no element.
@Suite struct MenuBarAccessoryFallbackTests {
    static let display = CGRect(x: 0, y: 0, width: 1512, height: 982)
    static let accessory: Int32 = 99_999  // above macOS's pid_max: no AX elements
    static let front: Int32 = 42
    static let controlCenter: Int32 = 55

    /// The window as the window list reports it: top edge just under the
    /// menu bar, a normal size for a status item's panel.
    static let invisibleWindow = ScreenTableFilter.PanelWindow(
        pid: accessory, rect: CGRect(x: 1100, y: 33, width: 240, height: 160),
        layer: 27, alpha: 1, bundle: "com.superduper.superwhisper", accessory: true)

    /// Control Center's popover on layer 22 (behind a layer-27 accessory).
    static let controlCenterWindow = ScreenTableFilter.PanelWindow(
        pid: controlCenter, rect: CGRect(x: 960, y: 0, width: 656, height: 964),
        layer: 22, alpha: 1, bundle: "com.apple.controlcenter", accessory: false)

    @Test func anElementlessTopEdgeAccessoryWindowLeavesTheTableToTheAppInFront() {
        // The window list still matches it (it is shaped like a panel)...
        let panels = ScreenTableFilter.menuBarPanels([Self.invisibleWindow], displays: [Self.display],
                                                     menuBarHeight: 38, front: Self.front, own: 1)
        #expect(panels == [Self.accessory])
        // ...but it lists nothing, so Drive reads the app in front.
        let e = Executor(mode: .drive)
        e.frontmostPID = { Self.front }
        e.menuBarPanelPIDs = { panels }
        #expect(e.elementApp() == Self.front)
    }

    @Test func aLayer27ElementlessAccessoryDoesNotShadowALayer22ControlCenterPopover() {
        // CGWindowListCopyWindowInfo is ordered front to back (higher layer first):
        // layer 27 precedes layer 22.
        let windows = [Self.invisibleWindow, Self.controlCenterWindow]
        let panels = ScreenTableFilter.menuBarPanels(windows, displays: [Self.display],
                                                     menuBarHeight: 38, front: Self.front, own: 1)
        #expect(panels == [Self.accessory, Self.controlCenter])
        let e = Executor(mode: .drive)
        e.frontmostPID = { Self.front }
        e.menuBarPanelPIDs = { panels }
        e.panelHasElements = { $0 == Self.controlCenter }
        #expect(e.elementApp() == Self.controlCenter)
        // If neither candidate lists elements, fall back to the app in front.
        e.panelHasElements = { _ in false }
        #expect(e.elementApp() == Self.front)
    }

    @Test func panelProbeIsBoundedByNodeCapAndShortTimeout() {
        #expect(Executor.panelProbeMaxNodes <= 200)
        #expect(Executor.panelProbeTimeout > 0 && Executor.panelProbeTimeout <= 0.1)
    }

    @MainActor @Test func screenTableAppRunsOffMainThreadInRefreshElementsAndAnswerNamed() async throws {
        var cfg = SessionConfig()
        cfg.captureEnabled = false
        cfg.captureMode = .screen
        cfg.mode = .drive
        let s = ClientSession(config: cfg)
        let app: NSRunningApplication = OffMainFixtureApp()
        let refreshOnMain = LockedFlag()
        s.screenTableApp = {
            refreshOnMain.set(Thread.isMainThread)
            return app
        }
        s.tableSourceShowing = { _ in .init() }
        s.screenWindows = { [] }
        s.readTable = { _, _, _ in ([], false) }
        s.readMenuBar = { _ in [] }
        let m = Mapping(shotW: 128, shotH: 96,
                        display: DisplayGeometry(id: 1, x: 0, y: 0, widthPt: 64, heightPt: 48, scale: 2))
        s.latest = m
        s.refreshElements(seq: 1, mapping: m)
        for _ in 0..<200 where refreshOnMain.get() == nil { try await Task.sleep(nanoseconds: 10_000_000) }
        #expect(refreshOnMain.get() == false)

        let namedOnMain = LockedFlag()
        s.screenTableApp = {
            namedOnMain.set(Thread.isMainThread)
            return app
        }
        s.ocrFallbackEnabled = false
        s.answerNamed(AXQuery(query_id: "n1", app: nil, name: "Save"), name: "Save")
        for _ in 0..<200 where namedOnMain.get() == nil { try await Task.sleep(nanoseconds: 10_000_000) }
        #expect(namedOnMain.get() == false)

        let hitOnMain = LockedFlag()
        s.screenTableApp = {
            hitOnMain.set(Thread.isMainThread)
            return app
        }
        s.hitWindows = { [] }
        s.answerHit(AXQuery(query_id: "h1", app: nil, point: [40, 40]), point: [40, 40])
        for _ in 0..<200 where hitOnMain.get() == nil { try await Task.sleep(nanoseconds: 10_000_000) }
        #expect(hitOnMain.get() == false)
    }

    @Test func aClickUnderTheElementlessWindowStillFailsClosed() {
        // The app in front's table is read, but a point under the invisible
        // window is that window's: the click there is refused, never sent
        // to the app behind it.
        let under = CGPoint(x: 1200, y: 100)
        #expect(Executor.covered(at: under, pid: Self.front, hasTarget: false, top: { _ in Self.accessory }))
        #expect(ScreenTableFilter.covers(layer: Self.invisibleWindow.layer, alpha: Self.invisibleWindow.alpha))
    }
}
