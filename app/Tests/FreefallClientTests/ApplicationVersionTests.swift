import Foundation
import Security
import Testing
@testable import FreefallClient

/// Which of several installed versions of one app `open` picks when one of
/// them is running. The running check is faked: no app is started.
@Suite struct ApplicationVersionTests {
    private func app(_ folder: String, in root: URL, id: String?, version: String?) throws -> URL {
        let url = root.appendingPathComponent("\(folder)/Acme Paint.app")
        let contents = url.appendingPathComponent("Contents")
        try FileManager.default.createDirectory(at: contents, withIntermediateDirectories: true)
        var info = ["CFBundlePackageType": "APPL"]
        info["CFBundleShortVersionString"] = version
        info["CFBundleIdentifier"] = id
        try PropertyListSerialization.data(fromPropertyList: info, format: .xml, options: 0)
            .write(to: contents.appendingPathComponent("Info.plist"))
        return url
    }

    @Test func theRunningVersionWinsElseTheNewest() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let old = try app("2025", in: root, id: "example.paint", version: "9.11")
        let mid = try app("2026", in: root, id: "example.paint", version: "10.1")
        let new = try app("2027", in: root, id: "Example.Paint", version: "11.0")
        let all = [old, new, mid]
        #expect(pick(all) == new)
        #expect(pick(all, running: [old]) == old)
        #expect(pick(all, running: [old, mid]) == mid)
        let copy = try app("Copy", in: root, id: "example.paint", version: "10.1")
        #expect(pick([mid, copy, new], running: [mid, copy]) == nil)
        #expect(pick([mid, copy], running: [copy]) == copy)
        #expect(pick([mid, copy, new]) == new)
        let other = try app("Other", in: root, id: "example.other", version: "12.0")
        #expect(pick([new, other], running: [new]) == nil)
        for id: String? in [nil, ""] {
            let a = try app(UUID().uuidString, in: root, id: id, version: "1")
            let b = try app(UUID().uuidString, in: root, id: id, version: "2")
            #expect(pick([a, b]) == nil)
            #expect(pick([a, new]) == nil)
        }
    }

    private func pick(_ urls: [URL], running: [URL] = []) -> URL? {
        ApplicationNames.version(of: urls, isRunning: { running.contains($0) }, signingTeamID: { _ in "TEAM" })
    }

    @Test func numericVersionsAndPrereleases() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        func paint(_ version: String?) throws -> URL {
            try app(UUID().uuidString, in: root, id: "example.paint", version: version)
        }
        let ordered: [(String?, String?)] = [
            ("1", nil), ("0", "  "), ("0", "unknown"), ("10.1", "9.11"), ("31.0.1", "30.8.3"),
            ("10.0", "10.0-beta.1"), ("10.0", "10.0-rc.1"), ("10.0", "10.0b1"), ("10.0", "10.0rc1"),
            ("10.0-rc.1", "10.0-beta.2"), ("10.0-beta.2", "10.0-beta.1"), ("10.0-beta.1", "10.0-alpha.1"),
            ("10.1-beta.1", "10.0"), (" 10.0-BETA.10 ", "10.0-beta.2"), ("10+build", "10-rc.1"),
        ]
        for (higher, lower) in ordered {
            let a = try paint(higher), b = try paint(lower)
            #expect(pick([b, a]) == a)
            #expect(pick([a, b]) == a)
        }
        let ties: [(String?, String?)] = [
            (nil, nil), ("", nil), ("unknown", ""), ("10.0", "10.0.0"), ("10+build", "10"),
            ("10.0-RC.1+1", "10-rc.1+2"),
        ]
        for (left, right) in ties {
            let pair = try [paint(left), paint(right)]
            #expect(pick(pair) == nil)
        }
    }

    @Test func everyCopyMustShareAnOriginBeforeCheckingRunningApps() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let a = try app("A", in: root, id: "example.paint", version: "1")
        let b = try app("B", in: root, id: "example.paint", version: "2")
        for team: String? in ["OTHER", nil, ""] {
            let result = ApplicationNames.version(of: [a, b], isRunning: { $0 == a },
                                                  signingTeamID: { $0 == a ? "TEAM" : team })
            #expect(result == nil)
        }
        #expect(ApplicationNames.version(of: [a, b], isRunning: { _ in false }, signingTeamID: { _ in "" }) == nil)
        #expect(ApplicationNames.version(of: [a, b], isRunning: { _ in false }) == nil)
    }

    @Test func signatureValidationRejectsUnsignedAndModifiedBundles() throws {
        let fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? fm.removeItem(at: root) }

        // Reopen the code after editing the plist so validation sees the file on disk.
        func valid(_ url: URL) throws -> Bool {
            var code: SecStaticCode?
            let status = SecStaticCodeCreateWithPath(url as CFURL, [], &code)
            try #require(status == errSecSuccess)
            return ApplicationNames.hasValidSignature(try #require(code))
        }

        let unsigned = try app("Unsigned", in: root, id: "example.paint", version: "1")
        #expect(try !valid(unsigned))
        #expect(ApplicationNames.signingTeamID(unsigned) == nil)

        let copy = root.appendingPathComponent("Calculator.app")
        try fm.copyItem(at: URL(fileURLWithPath: "/System/Applications/Calculator.app"), to: copy)
        try #require(try valid(copy))
        let plist = copy.appendingPathComponent("Contents/Info.plist")
        let data = try Data(contentsOf: plist)
        let object = try PropertyListSerialization.propertyList(from: data, format: nil)
        var info = try #require(object as? [String: Any])
        info["CFBundleShortVersionString"] = "999.0"
        try PropertyListSerialization.data(fromPropertyList: info, format: .xml, options: 0)
            .write(to: plist, options: .atomic)
        #expect(try !valid(copy))
        #expect(ApplicationNames.signingTeamID(copy) == nil)
    }

    @Test func systemWideFoldersNeedNoSigningTeam() {
        let old = URL(fileURLWithPath: "/Applications/Old/Paint.app")
        func pickCopy(_ other: String, running: Bool) -> URL? {
            ApplicationNames.preferredCopy(of: [old, URL(fileURLWithPath: other)], isRunning: { running && $0 == old },
                                           signingTeamID: { _ in nil }, number: { $0 == old ? "1" : "2" })
        }
        for path in ["/Applications/New/Paint.app", "/System/Applications/Paint.app"] {
            #expect(pickCopy(path, running: false) == URL(fileURLWithPath: path))
            #expect(pickCopy(path, running: true) == old)
        }
        #expect(pickCopy("/Applications-old/Paint.app", running: true) == nil)
    }
}
