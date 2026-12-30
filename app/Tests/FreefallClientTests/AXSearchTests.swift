import AppKit
import Foundation
import Testing
@testable import FreefallClient
@testable import FreefallCore

@Suite struct AXSearchTests {
    /// Case real-046: the Sound pane's Output volume slider had no row, only
    /// its Decrease and Increase buttons. A slider is listed, and its value
    /// (a number) is shown as text.
    @Test func aSliderIsListedWithItsValue() {
        #expect(AXSearch.roles.contains("AXSlider"))
        #expect(AXNode.text(NSNumber(value: 0.5)) == "0.5")
        #expect(AXNode.text(NSNumber(value: 1)) == "1")
    }

    @Test func targetSetButNotFoundReadsNoApp() {
        // Whatever app is frontmost, a missing target never falls back to it.
        let missing = "freefall-no-such-app-\(UUID().uuidString)"
        #expect(AXSearch.app(target: missing) == nil)
        let m = Mapping(shotW: 1280, shotH: 831, display: DisplayGeometry(id: 1, x: 0, y: 0, widthPt: 1512, heightPt: 982, scale: 2))
        let (name, els) = AXSearch.elements(of: AXSearch.app(target: missing), mapping: m)
        #expect(name == nil && els.isEmpty)
        #expect(AXSearch.windowRects(of: AXSearch.app(target: missing), mapping: m).isEmpty)
    }

    @Test func boundTargetThatExitedReadsNoApp() throws {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/bin/sleep")
        p.arguments = ["5"]
        try p.run()
        let id = try #require(ProcessIdentity.of(p.processIdentifier))
        // A command-line process is no NSRunningApplication, so nil is fine
        // here; it must never be some other process.
        let alive = AXSearch.app(target: "sleep", bound: id)
        #expect(alive == nil || alive?.processIdentifier == p.processIdentifier)
        p.terminate()
        p.waitUntilExit()
        #expect(AXSearch.app(target: "sleep", bound: id) == nil)  // never another process, never the frontmost app
    }

    @Test func boundTargetWinsOverName() throws {
        let me = ProcessInfo.processInfo.processIdentifier
        let id = try #require(ProcessIdentity.of(me))
        // The name points at Finder; only the bound instance (or nothing, as
        // the test runner is no GUI app) may be read, never Finder.
        let a = AXSearch.app(target: "Finder", bound: id)
        #expect(a == nil || a?.processIdentifier == me)
        #expect(a?.bundleIdentifier != "com.apple.finder")
    }

    @Test func stateReportsNoOtherFrontmostAppWhileATargetIsSet() {
        #expect(ClientSession.reportedFrontmost(name: "Mail", pid: 10, hasTarget: true, targetPID: 20) == nil)
        #expect(ClientSession.reportedFrontmost(name: "Mail", pid: 10, hasTarget: true, targetPID: nil) == nil)
        #expect(ClientSession.reportedFrontmost(name: "FixtureApp", pid: 20, hasTarget: true, targetPID: 20) == "FixtureApp")
        #expect(ClientSession.reportedFrontmost(name: "Mail", pid: 10, hasTarget: false, targetPID: nil) == "Mail")
    }

    /// In Background mode keys go to the app last acted on.
    /// The bundle id is sent only while that app is the one in front.
    @Test func theBundleIdIsSentOnlyWhileKeysGoToTheAppInFront() {
        let notes = "com.apple.Notes"
        #expect(ClientSession.reportedBundle(notes, frontPID: 10, keysPID: 10) == notes)
        #expect(ClientSession.reportedBundle(notes, frontPID: 10, keysPID: 20) == nil)  // keys go to a chat app behind
        #expect(ClientSession.reportedBundle(notes, frontPID: 10, keysPID: nil) == nil)
        #expect(ClientSession.reportedBundle(notes, frontPID: nil, keysPID: 10) == nil)
        #expect(ClientSession.reportedBundle(nil, frontPID: 10, keysPID: 10) == nil)
        #expect(ClientSession.reportedBundle(String(repeating: "a", count: 256), frontPID: 10, keysPID: 10) == nil)
        #expect(ClientSession.reportedBundle(String(repeating: "a", count: 255), frontPID: 10, keysPID: 10) != nil)
    }

    @Test func aSearchFieldIsReportedByItsSubroleNeverByItsLabel() {
        #expect(AXSearch.reportedRole(role: "AXTextField", subrole: "AXSearchField") == "AXSearchField")
        #expect(AXSearch.reportedRole(role: "AXTextField", subrole: "") == "AXTextField")
        #expect(AXSearch.reportedRole(role: "AXTextArea", subrole: "AXSearchField") == "AXTextArea")
        #expect(AXSearch.reportedRole(role: "AXButton", subrole: "AXSearchField") == "AXButton")
    }

    @Test func secureFieldsAreNeverListed() {
        #expect(AXSearch.isSecure(role: "AXTextField", subrole: "AXSecureTextField"))
        #expect(AXSearch.isSecure(role: "AXSecureTextField", subrole: ""))
        #expect(!AXSearch.isSecure(role: "AXTextField", subrole: ""))
    }

    @Test func menuBarTitlesDropAppleBlanksAndDuplicates() {
        let raw = ["Apple", "File", "Edit", "file", "View\n", "Format \"A\"", "", "   ", "Window", "Help"]
        #expect(AXSearch.cleanMenuBarTitles(raw) == ["File", "Edit", "View", "Format 'A'", "Window", "Help"])
        #expect(AXSearch.cleanMenuBarTitles(raw, limit: 3) == ["File", "Edit", "View"])
    }

    @Test func namedQueryMatchesExactEllipsisAndWholeLeadingWords() {
        #expect(AXSearch.matchesNamedQuery("Export", title: "Export…", label: "", placeholder: "", help: "", id: ""))
        #expect(AXSearch.matchesNamedQuery("export", title: "Export...", label: "", placeholder: "", help: "", id: ""))
        #expect(AXSearch.matchesNamedQuery("bug", title: "bug Popular", label: "", placeholder: "", help: "", id: ""))
        #expect(!AXSearch.matchesNamedQuery("bug", title: "bug-fix", label: "", placeholder: "", help: "", id: ""))
        #expect(!AXSearch.matchesNamedQuery("Export", title: "Archive", label: "", placeholder: "", help: "Export", id: ""))
    }

    @Test func namedElementInfoPreservesDisabledAndAncestorMetadata() {
        let disabled = AXSearch.namedElementInfo(
            role: "AXButton", title: "Delete", label: "", placeholder: "", id: "", value: "",
            rect: (10, 20, 80, 24), enabled: false, help: "", ancestor: "Danger Zone",
            dialog: "", layer: nil, suggestion: false
        )
        #expect(disabled.enabled == false)
        #expect(disabled.ancestor == "Danger Zone")

        let enabled = AXSearch.namedElementInfo(
            role: "AXButton", title: "Save", label: "", placeholder: "", id: "", value: "",
            rect: (10, 20, 80, 24), enabled: true, help: "", ancestor: "",
            dialog: "", layer: nil, suggestion: false
        )
        #expect(enabled.enabled == nil)
        #expect(enabled.ancestor == nil)
    }

    @Test func filterNamedEntriesDropsCoveredControlsOnWholeScreenSessions() {
        let appPID: Int32 = 42
        let otherPID: Int32 = 99
        let windows = [
            ScreenTableFilter.Window(pid: otherPID, rect: CGRect(x: 0, y: 0, width: 200, height: 200), layer: 0),
            ScreenTableFilter.Window(pid: appPID, rect: CGRect(x: 0, y: 0, width: 800, height: 600), layer: 0),
        ]
        let covered = ElementEntry(
            info: AXElementInfo(role: "AXButton", title: "Export", x: 50, y: 50, w: 60, h: 24),
            actionable: true,
            snapshot: ElementSnapshot(role: "AXButton", name: "Export", frame: [50, 50, 60, 24], enabled: true, pid: appPID),
            ref: 1
        )
        let visible = ElementEntry(
            info: AXElementInfo(role: "AXButton", title: "Export", x: 400, y: 50, w: 60, h: 24),
            actionable: true,
            snapshot: ElementSnapshot(role: "AXButton", name: "Export", frame: [400, 50, 60, 24], enabled: true, pid: appPID),
            ref: 2
        )
        // Whole-screen mode drops covered controls even when the app is a task target.
        let filtered = ClientSession.filterNamedEntries([covered, visible], targetSet: false, appPID: appPID, windows: windows)
        #expect(filtered.map(\.ref) == [2])
        // Private / target-bound mode keeps the target app's own controls.
        let targetBound = ClientSession.filterNamedEntries([covered, visible], targetSet: true, appPID: appPID, windows: windows)
        #expect(targetBound.map(\.ref) == [1, 2])
    }
}
