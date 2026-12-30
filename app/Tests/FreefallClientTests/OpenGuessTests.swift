import Foundation
import Testing
@testable import FreefallClient
@testable import FreefallCore

/// `open "X"` where X is an installed app's name written a little
/// differently. Only case, accents, spacing, hyphens, underscores or
/// apostrophes differ ("text edit"): that app opens. Misspelled or misheard
/// ("Calculatr", "goole chrome"): nothing opens, and the refusal carries one
/// guess, `open_not_found: did_you_mean=<name>`, which the brain turns into
/// "did you mean …?" (instant open) or the planner's one recovery turn
/// (`dispatch.did_you_mean`, suite case real-109). Metadata-only bundles in
/// temp folders; `performOpen` is stubbed, so no app ever launches.
@Suite struct OpenGuessTests {
    static let modes: [InputMode] = [.dryRun, .background, .drive]

    /// Metadata only: the bundle has an Info.plist and no executable.
    @discardableResult
    private func writeApp(in dir: URL, _ file: String, id: String = "example.\(UUID().uuidString)") throws -> URL {
        let contents = dir.appendingPathComponent("\(file).app/Contents")
        try FileManager.default.createDirectory(at: contents, withIntermediateDirectories: true)
        try PropertyListSerialization.data(fromPropertyList: ["CFBundleIdentifier": id, "CFBundlePackageType": "APPL"],
                                           format: .xml, options: 0)
            .write(to: contents.appendingPathComponent("Info.plist"))
        return dir.appendingPathComponent("\(file).app")
    }

    /// A fresh folder holding these apps, removed after `body`.
    private func withApps(_ files: [String], _ body: (URL) throws -> Void) throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("OpenGuess-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: dir) }
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        for file in files { try writeApp(in: dir, file) }
        try body(dir)
    }

    private final class Box { var opened: [String] = [] }

    /// What `open "query"` answers over only these folders, and which apps
    /// `performOpen` was handed (by file name).
    private func open(_ query: String, in dirs: URL..., mode: InputMode = .drive,
                      target: String? = nil) -> (error: String?, opened: [String]) {
        let ex = Executor(mode: mode, targetApp: target, poster: RecordingPoster())
        let folders = dirs.map(\.path)
        ex.resolveOpen = { try ApplicationNames.find($0, directories: folders) }
        let box = Box()
        ex.performOpen = { target, _ in
            if case .app(let path) = target {
                box.opened.append(URL(fileURLWithPath: path).deletingPathExtension().lastPathComponent)
            }
            return nil
        }
        ex.runningPID = { _ in nil }
        return (ex.open(query).error, box.opened)
    }

    private func guess(_ name: String) -> String { "open_not_found: did_you_mean=\(name)" }

    // MARK: - 1. Only spacing, case or punctuation differ: it opens

    @Test func aNameOffOnlyBySpacingCaseOrPunctuationOpensTheApp() throws {
        try withApps(["TextEdit", "Freeform", "VoiceOver Utility", "Baldur's Gate", "Wi-Fi Explorer", "Café Timer"]) { dir in
            let cases = [("text edit", "TextEdit"), ("TEXT-EDIT", "TextEdit"), ("text_edit", "TextEdit"),
                         ("text edit.app", "TextEdit"), ("free form", "Freeform"), ("voice over utility", "VoiceOver Utility"),
                         ("baldurs gate", "Baldur's Gate"), ("Baldur’s Gate", "Baldur's Gate"),
                         ("wifi explorer", "Wi-Fi Explorer"), ("cafe timer", "Café Timer")]
            for (query, app) in cases {
                for mode in Self.modes {
                    let out = open(query, in: dir, mode: mode)
                    #expect(out.error == nil, "\(mode) open \(query)")
                    #expect(out.opened == (mode == .dryRun ? [] : [app]), "\(mode) open \(query)")
                }
            }
        }
    }

    @Test func aDotIsNeverIgnoredSoFileNamesStayFileNames() throws {
        try withApps(["IndexHTML", "NotesTxt", "Notes", "Mail", "Keynote", "Calculator"]) { dir in
            for query in ["index.html", "notes.txt", "notes.c", "mail.h", "keynote.h", "calculator.py", "Not.es"] {
                let out = open(query, in: dir)
                #expect(out.error == "open_not_found", "open \(query)")
                #expect(out.opened.isEmpty, "open \(query)")
            }
        }
    }

    @Test func theNormalizedTierNeedsFourLettersOrDigits() throws {
        try withApps(["A-B C", "AB-CD"]) { dir in
            #expect(open("abc", in: dir).error == "open_not_found")
            #expect(open("ab cd", in: dir).opened == ["AB-CD"])
        }
    }

    @Test func theNormalizedTierComesBeforeWholeWords() throws {
        try withApps(["PhotoLab", "Pro Photo Lab"]) { dir in
            #expect(open("photo lab", in: dir).opened == ["PhotoLab"])
            #expect(open("lab", in: dir).opened == ["Pro Photo Lab"])
        }
    }

    // MARK: - Misspelled or misheard: one guess, never opened

    @Test func aTypoOpensNothingAndCarriesOneGuess() throws {
        try withApps(["Calculator", "Google Chrome", "Visual Studio Code", "Notes", "Safari"]) { dir in
            let cases = [("Calculatr", "Calculator"), ("calculater", "Calculator"), ("Calcltor", "Calculator"),
                         ("goole chrome", "Google Chrome"), ("Visual Studo Code", "Visual Studio Code"),
                         ("Safar", "Safari"), ("nodes", "Notes"), ("Ntoes", "Notes")]
            for (query, app) in cases {
                for mode in Self.modes {
                    let out = open(query, in: dir, mode: mode)
                    #expect(out.error == guess(app), "\(mode) open \(query)")
                    #expect(out.opened.isEmpty, "\(mode) open \(query) must never open the guess")
                }
            }
        }
    }

    @Test func noGuessWhenNothingIsCloseOrTwoAppsAreEquallyClose() throws {
        try withApps(["Notes", "Nodes", "Calculator", "Maps"]) { dir in
            // Far from all; one edit from two apps; too short; another first
            // letter; two edits in a short name; paths.
            for query in ["Zebra Paint", "Nores", "x", "Map", "Kalculator", "Mpas s", "~/Calculatr", "Apps/Calculatr"] {
                let out = open(query, in: dir)
                #expect(out.error == "open_not_found", "open \(query)")
                #expect(out.opened.isEmpty, "open \(query)")
            }
        }
    }

    // MARK: - 2. Private mode: a bare open_not_found

    @Test func privateModeNeverCarriesAGuess() throws {
        try withApps(["Calculator", "Notes"]) { dir in
            for mode in Self.modes {
                // Close to the shared app; close to an app not shared.
                for query in ["Calculatr", "Ntoes"] {
                    let out = open(query, in: dir, mode: mode, target: "Calculator")
                    #expect(out.error == "open_not_found", "\(mode) open \(query)")
                    #expect(out.opened.isEmpty)
                }
            }
        }
    }

    // MARK: - 3. A tier that matched two apps ends the lookup, no guess

    @Test func noGuessAfterAnAmbiguousExactName() throws {
        try withApps(["Notes", "Nodes"]) { one in
            try withApps(["Notes"]) { two in
                #expect(open("Notes", in: one, two).error == "open_not_found")
            }
        }
    }

    @Test func noGuessAfterAnAmbiguousAlias() throws {
        // "vscode" is Visual Studio Code, here twice; "VSCodex" is one edit off.
        try withApps(["Visual Studio Code", "VSCodex"]) { one in
            try withApps(["Visual Studio Code"]) { two in
                #expect(open("vscode", in: one, two).error == "open_not_found")
                #expect(open("vscode", in: two).opened == ["Visual Studio Code"])
            }
        }
    }

    @Test func noGuessAfterAnAmbiguousNormalizedName() throws {
        try withApps(["TextEdit", "Text-Edit", "Text Edits"]) { dir in
            let out = open("text edit", in: dir)
            #expect(out.error == "open_not_found")
            #expect(out.opened.isEmpty)
        }
    }

    @Test func noGuessAfterAnAmbiguousWholeWord() throws {
        try withApps(["Alpha Paint", "Beta Paint", "Paints"]) { dir in
            #expect(open("Paint", in: dir).error == "open_not_found")
        }
    }

    @Test func noGuessAfterAnAmbiguousSpotlightName() throws {
        try withApps(["Faraday"]) { dir in
            try withApps(["Farady"]) { one in
                try withApps(["Farady"]) { two in
                    let found = [one, two].map { $0.appendingPathComponent("Farady.app") }
                    try #expect(ApplicationNames.find("Farady", directories: [dir.path], search: { _ in found }) == nil)
                    #expect(throws: ApplicationNames.DidYouMean(name: "Faraday")) {
                        try ApplicationNames.find("Farady", directories: [dir.path])
                    }
                }
            }
        }
    }

    // MARK: - 4. Copies of one app are one guess

    @Test func copiesOfOneAppAreOneGuess() throws {
        try withApps(["Calculator"]) { one in
            try withApps(["Calculator"]) { two in
                #expect(open("Calculatr", in: one, two).error == guess("Calculator"))
            }
        }
        try withApps([]) { dir in
            // One bundle id under two file names, both one edit off.
            try writeApp(in: dir, "Painter", id: "example.paint")
            try writeApp(in: dir, "Paintex", id: "example.paint")
            #expect(open("Paintez", in: dir).error == guess("Painter"))
            // A third, different app as close: a real tie.
            try writeApp(in: dir, "Painted", id: "example.other")
            #expect(open("Paintez", in: dir).error == "open_not_found")
        }
    }

    // MARK: - 6. The guessed name is one clean line that opens the app

    @Test func theGuessedNameIsCleanAndOpensTheApp() throws {
        let cases = [("\u{200E}WhatsApp", "WhatsApp", "Whatsapo"), ("Line\nBreaker", "LineBreaker", "Line Breakr"),
                     ("The \"Best\" App", "The Best App", "The Bst App"), ("“Quoted” One", "Quoted One", "Quotd One"),
                     ("Baldur's Gate", "Baldur's Gate", "Baldur's Gte")]
        for (file, shown, typo) in cases {
            try withApps([file]) { dir in
                #expect(open(typo, in: dir).error == guess(shown), "open \(typo)")
                #expect(open(shown, in: dir).opened == [file], "the guess \(shown) opens the app")
            }
        }
    }

    @Test func aGuessIsAtMostEightyCharactersAndNeverALinkOrPath() throws {
        let long = String(repeating: "a", count: 80)
        try withApps([long]) { #expect(open(long + "b", in: $0).error == guess(long)) }
        // Cut to 80 it would not open the app: no guess.
        try withApps([long + "c"]) { #expect(open(long + "b", in: $0).error == "open_not_found") }
        // `open "Mailto:me"` is a link, never this app.
        try withApps(["Mailto:me"]) { #expect(open("Mailtome", in: $0).error == "open_not_found") }
    }

    @Test func editDistanceCountsASwapAsOneEdit() {
        func d(_ a: String, _ b: String, _ limit: Int) -> Int? { ApplicationNames.distance(Array(a), Array(b), atMost: limit) }
        #expect(d("calculatr", "calculator", 2) == 1)
        #expect(d("ntoes", "notes", 1) == 1)
        #expect(d("abc", "abc", 1) == 0)
        #expect(d("calcltor", "calculator", 2) == 2)
        #expect(d("abcdef", "ghijkl", 2) == nil)
        #expect(d("abc", "abcdef", 2) == nil)
    }

    // MARK: - 5. A stubbed resolveOpen never reads this Mac's app folders

    @Test func aStubbedResolveOpenIsTheOnlySourceOfAGuess() {
        let ex = Executor(mode: .drive, poster: RecordingPoster())
        ex.resolveOpen = { _ in nil }
        ex.performOpen = { _, _ in Issue.record("nothing opens"); return nil }
        // Calculator is on every Mac; a guess here could only come from it.
        #expect(ex.open("Calculatr").error == "open_not_found")
        ex.resolveOpen = { _ in throw ApplicationNames.DidYouMean(name: "Fixture") }
        #expect(ex.open("Fixtur").error == guess("Fixture"))
    }
}
