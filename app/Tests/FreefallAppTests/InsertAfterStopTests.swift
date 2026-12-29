import AppKit
import Foundation
import Testing
@testable import FreefallApp
@testable import FreefallClient
@testable import FreefallCore

/// Public #3574: clicking Insert closes the popover and waits for the
/// user's app to get focus back before the text goes to the brain. Esc twice
/// or Stop during that wait must drop the click, even if input resumes
/// before the wait ends. No desktop input: the session only records what it
/// would send.
@MainActor
@Suite(.serialized) struct InsertAfterStopTests {
    func connected(_ suite: String) -> (AppState, ClientSession, () -> [String], UserDefaults) {
        _ = NSApplication.shared
        KeychainStore.service = "ai.freefall.insert-after-stop-tests"  // never the real keys
        let store = UserDefaults(suiteName: suite)!  // never the real settings
        store.removePersistentDomain(forName: suite)
        let s = AppState(store: store)
        s.keyIsSaved = { _ in false }
        var config = SessionConfig()
        config.mode = .dryRun
        let session = ClientSession(config: config)
        var sent: [Envelope] = []
        session.connection.sentTap = { sent.append($0) }
        s.session = session
        s.status = .connected
        s.answer = "Meet at 3 pm."
        return (s, session, { sent.map(\.type) }, store)
    }

    /// Lets the main queue run the Insert's delayed send.
    func waitForTheDelay() async throws {
        try await Task.sleep(nanoseconds: 300_000_000)
    }

    @Test(arguments: [false, true])
    func stopDuringTheWaitDropsTheInsert(doubleEscape: Bool) async throws {
        let suite = "ai.freefall.insert-after-stop-\(doubleEscape)"
        let (s, session, sent, store) = connected(suite)
        defer { store.removePersistentDomain(forName: suite) }
        s.insertAnswer(after: 0.05)
        if doubleEscape { session.userInput(.killAll) } else { session.userStop() }
        session.resumeInput()  // e.g. another request in the wait: the stop still holds for this click
        try await waitForTheDelay()
        #expect(sent() == [EventType.inputNack], "the stopped click never reaches the brain")
        #expect(!s.insertPending)

        // A new click after the stop inserts as usual.
        s.insertAnswer(after: 0.05)
        try await waitForTheDelay()
        #expect(sent() == [EventType.inputNack, EventType.answerInsert])
        #expect(s.insertPending && s.answerNote == "Inserting")
    }

    @Test func anInsertWithNoStopGoesOut() async throws {
        let suite = "ai.freefall.insert-after-stop-none"
        let (s, _, sent, store) = connected(suite)
        defer { store.removePersistentDomain(forName: suite) }
        s.insertAnswer(after: 0.05)
        try await waitForTheDelay()
        #expect(sent() == [EventType.answerInsert])
    }
}
