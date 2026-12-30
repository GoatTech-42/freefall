import FreefallCore
import Testing
@testable import FreefallClient

@Test func menuPathGrammar() {
    #expect(CommandParser.parse(#"menu "File > Save""#)?.command == .menu(["File", "Save"]))
    #expect(CommandParser.parse(#"menu "View > Zoom > In""#)?.command == .menu(["View", "Zoom", "In"]))
    for line in ["menu File > Save", "menu \"File >> Save\"", "menu \"A>B>C>D\""] {
        #expect(CommandParser.parse(line)?.command == nil)
    }
}

@Test func menuPathCollapsedTree() {
    let roles = ["AXMenuBar", "AXMenuBarItem", "AXMenu", "AXMenuItem", "AXMenu", "AXMenuItem", "AXMenuItem"]
    let titles = ["", "File", "", "Export", "", "PDF", "Save"]
    func resolve(_ path: [String], duplicate: Bool = false, disabled: Int = -1) -> Int? {
        let tree = [[1], [2], duplicate ? [3, 6, 6] : [3, 6], [4], [5], [], []]
        return MenuPath.leaf(path, bar: 0, children: { tree[$0] }, role: { roles[$0] },
                             title: { titles[$0] }, enabled: { $0 != disabled })
    }
    #expect(resolve(["File", "Save"]) == 6)
    #expect(resolve(["File", "Export", "PDF"]) == 5)
    #expect(resolve(["File", "Export"]) == nil)
    #expect(resolve(["File", "Save"], duplicate: true) == nil)
    #expect(resolve(["File", "Save"], disabled: 6) == nil)
    #expect(resolve(["File", "Save As"]) == nil)
}

@Test func menuPathLocalRequiresExactTitles() {
    #expect(MenuPath.isLocal(["Edit", "Transformations", "Make Upper Case"]))
    #expect(MenuPath.isLocal(["View", "Hide Status Bar"]))
    #expect(MenuPath.isLocal(["Format", "Make Plain Text"]))
    #expect(!MenuPath.isLocal(["File", "Close"]))
    #expect(!MenuPath.isLocal(["Message", "Send"]))
    #expect(!MenuPath.isLocal(["View", "Show Path Bar", "Export"]))
    #expect(!MenuPath.isLocal(["View", "show Path Bar"]))
}
