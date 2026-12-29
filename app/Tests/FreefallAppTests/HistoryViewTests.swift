import Foundation
import Testing
@testable import FreefallApp
@testable import FreefallClient
@testable import FreefallCore

/// Public #3576: History's "Replay in Dry-run" sends a saved title, not the
/// Ask field, so an unsent draft stays until the user submits it. The macOS
/// grants are stubbed, so the readiness check passes and the replay really
/// goes out (it would return before sending without them).
@MainActor
func replayState() -> AppState {
    let s = onboardingState()
    s.readPermissions = { .init(screenRecording: true, accessibility: true, microphone: .allowed) }
    s.recordReadiness = { _ in }
    return s
}

@MainActor
@Test func replayKeepsTheUnsentAskDraft() {
    let state = replayState()
    let session = ClientSession(config: SessionConfig())
    var sent: [Envelope] = []
    session.connection.sentTap = { sent.append($0) }
    state.session = session
    state.status = .connected
    state.draft = "Compare the reports"

    state.ask("Open Calendar", replay: true)
    #expect(sent.count == 1 && sent.first?.type == EventType.inputTextAppend)
    #expect(sent.first?.data["text"]?.string == "Open Calendar" && sent.first?.data["replay"]?.bool == true)
    #expect(state.draft == "Compare the reports")

    // Submitting the draft sends it once, as a typed request, and clears the field.
    state.ask(state.draft)
    #expect(sent.count == 2 && sent.last?.data["text"]?.string == "Compare the reports")
    #expect(sent.last?.data["replay"] == nil)
    #expect(state.draft.isEmpty)
}

@MainActor
@Test func aReplayQueuedForTheConnectionKeepsTheDraft() {
    let state = replayState()
    state.status = .connecting  // queued without starting a session
    state.draft = "Compare the reports"

    state.ask("Open Calendar", replay: true)
    #expect(state.pendingText == [PendingText(text: "Open Calendar", replay: true)])
    #expect(state.draft == "Compare the reports")
}

@Test func historyDetailIgnoresASelectionHiddenBySearch() {
    let date = Date(timeIntervalSince1970: 0)
    let unrelated = TaskRecord(id: "1", title: "Shopping", state: "done", started: date, mode: "dryRun")
    let matching = TaskRecord(id: "2", title: "Draft notes", state: "done", started: date, mode: "dryRun")

    #expect(HistoryView.detailTask(from: [unrelated, matching], matching: "NOTES", selection: unrelated.id)?.id == matching.id)
    #expect(HistoryView.detailTask(from: [unrelated], matching: "notes", selection: unrelated.id) == nil)
    #expect(HistoryView.detailTask(from: [unrelated, matching], matching: "", selection: unrelated.id)?.id == unrelated.id)
}

@Test func historySearchIgnoresLeadingAndTrailingWhitespace() {
    let date = Date(timeIntervalSince1970: 0)
    let unrelated = TaskRecord(id: "1", title: "Shopping", state: "done", started: date, mode: "dryRun")
    let matching = TaskRecord(id: "2", title: "Draft notes", state: "done", started: date, mode: "dryRun")
    let tasks = [unrelated, matching]

    #expect(HistoryView.filter(tasks, matching: "  draft notes\n") == [matching])
    #expect(HistoryView.detailTask(from: tasks, matching: "\t \n", selection: unrelated.id)?.id == unrelated.id)
    #expect(HistoryView.filter(tasks, matching: "draft  notes").isEmpty)
}

@Test func historyDistinguishesQueuedAndStoppedTasks() {
    var task = TaskRecord(id: "1", title: "Draft", state: "queued", started: .distantPast, mode: "dryRun")
    #expect(task.historyStatus.glyph == .todo)
    #expect(task.historyStatus.label == "Queued")

    task.state = "stopped"
    #expect(task.historyStatus.glyph == .failed)
    #expect(task.historyStatus.label == "Stopped")

    task.state = "done"
    #expect(task.historyStatus.glyph == .done)
    #expect(task.historyStatus.label == "Completed")
}

/// Public #2595: Copy log is pasted into issues, so a typed value goes out
/// only as its length, as history.json keeps it, while the step list on
/// screen still shows the words.
@Test func copyLogKeepsTypedTextOnlyAsItsLength() {
    var task = TaskRecord(id: "1", title: "Fill the caption", state: "done", started: .distantPast, mode: "background")
    let lines = [
        "click 1036 497", "type \"Abendlicht am See\"", "type #8 \"Titel 42\"", "press tab",
        "done \"Caption set to Abendlicht am See\"",
    ]
    task.steps = lines.enumerated().map { i, line in
        var s = Step(id: "c_\(i)", line: line, text: Step.words(for: line), status: .done)
        s.act = 1000
        return s
    }

    let log = HistoryView.copyLog(task)

    #expect(!log.contains("Abendlicht") && !log.contains("Titel"))
    #expect(log == [
        "click 1036 497\t1.00 s",
        "type [typed 17 chars]\t1.00 s",
        "type #8 [typed 8 chars]\t1.00 s",
        "press tab\t1.00 s",
        "done \"Caption set to [typed 17 chars]\"\t1.00 s",
    ].joined(separator: "\n"))
    #expect(task.steps[1].text == "Typed \"Abendlicht am See\"")  // the record itself is unchanged
}
