import AppKit
import Testing
@testable import FreefallClient

@Suite struct BrowserObservationTests {
    @Test func repeatedWebCellsLeaveSpaceForLaterRows() {
        var seen = AXSearch.WebTextVisits()
        let first = AXNode.application(pid: 501)
        let other = AXNode.application(pid: 502)
        #expect((seen.include(first, role: "AXStaticText", browser: true)) == true)
        #expect((!seen.include(first, role: "AXStaticText", browser: true)) == true)
        #expect((seen.include(other, role: "AXStaticText", browser: true)) == true)
        #expect((seen.include(first, role: "AXButton", browser: true)) == true)
        #expect((seen.include(first, role: "AXStaticText", browser: false)) == true)
    }

    @Test func pageSelectRequiresCheckedClick() {
        for bundle in ["com.apple.Safari", "com.google.Chrome"] {
            #expect(Executor.browserTab(role: "AXTab", bundleID: bundle, native: { true }))
            #expect(!Executor.browserTab(role: "AXTab", bundleID: bundle, native: { false }))
            #expect(Executor.pageSelect(role: "AXPopUpButton", inPage: true, bundle: bundle))
            #expect(!Executor.pageSelect(role: "AXPopUpButton", inPage: false, bundle: bundle))
            #expect(!Executor.pageSelect(role: "AXMenuButton", inPage: true, bundle: bundle))
        }
        #expect(!Executor.pageSelect(role: "AXPopUpButton", inPage: true, bundle: nil))
    }
}
