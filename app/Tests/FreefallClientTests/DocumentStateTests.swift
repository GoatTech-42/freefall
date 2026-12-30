import Foundation
import Testing
@testable import FreefallClient
@testable import FreefallCore

@Suite struct DocumentStateTests {
    @Test func documentDropsQueriesFragmentsAndCredentials() {
        #expect(ElementReader.webDocument("https://example.org/doc?q=words#part") == "https://example.org/doc")
        #expect(ElementReader.webDocument("file:///private/notes.txt") == nil)
        #expect(ElementReader.webDocument("https://user@example.org/") == nil)
        #expect(ElementReader.webDocument("https://example.org/doc?action=edit") == nil)
        #expect(ElementReader.webDocument(nil) == nil)
    }

    @Test func safariUsesTheWebAreaURLOnlyWhenTheWindowOmitsItsDocument() throws {
        let path = "https://www.google.com/maps/dir///@40.7642368,-73.9934208,12z"
        let address = try #require(URL(string: path + "?entry=maps#directions"))
        var bar = AXElementInfo(role: "AXTextField", x: 100, y: 40, w: 600, h: 30)
        for value: Any in [address, address as NSURL, address as CFURL, address.absoluteString] {
            bar.page_url = ElementReader.webDocument(nil, webAreaURL: { value })
            #expect(bar.page_url == path)
        }
        #expect(ElementReader.webDocument(nil, webAreaURL: { 17 }) == nil)
        #expect(ElementReader.webDocument(nil, webAreaURL: { "https://example.org/?action=edit" }) == nil)
        #expect(ElementReader.webDocument("file:///private", webAreaURL: { address }) == nil)
        #expect(ElementReader.webDocument("https://example.org/", webAreaURL: { address }) == "https://example.org/")
    }

    @Test func hiddenFileVisibilityNeedsAnExplicitPreference() {
        #expect(ElementReader.finderVisibility(kCFBooleanTrue) == true)
        #expect(ElementReader.finderVisibility(NSNumber(value: 0)) == false)
        #expect(ElementReader.finderVisibility(nil) == nil)
        #expect(ElementReader.finderVisibility("true") == nil)
        #expect(ElementReader.finderVisibility(2) == nil)
    }

    @Test func onlyAnActiveTabCanConfirmASave() {
        #expect(ElementReader.tabDirty(["tab", "active", "dirty"]) == true)
        #expect(ElementReader.tabDirty(["tab", "active"]) == false)
        #expect(ElementReader.tabDirty(["tab"]) == nil)
        #expect(ElementReader.tabDirty(["active"]) == nil)
    }

    @Test func savingChangesTheTableEvenWithoutATextChange() {
        var row = AXElementInfo(role: "AXTextArea", x: 10, y: 10, w: 200, h: 150)
        row.editor_file = "config.json"
        row.editor_dirty = true
        let snap = ElementSnapshot(role: row.role, name: "Editor", frame: [10, 10, 200, 150], enabled: true, pid: 1)
        let before = ElementEntry(info: row, actionable: true, snapshot: snap, ref: 1)
        var after = before
        after.info.editor_dirty = false
        #expect(!ElementOrdering.sameTable([before], [after]))
    }
}
