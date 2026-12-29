import Testing
@testable import FreefallClient
@testable import FreefallCore
@testable import FreefallApp

@MainActor
struct PracticeSessionTests {
    func waitingForPractice() -> AppState {
        let state = onboardingState()
        state.mode = .background
        state.autoStartBrain = true
        state.ensureBrain = { _, _ in }  // keep startup pending without a real connection
        state.runInstantDemo()
        return state
    }

    func session(_ state: AppState) -> ClientSession {
        var config = SessionConfig()
        config.mode = state.effectiveMode
        let s = ClientSession(config: config)
        state.session = s
        state.wire(s)
        return s
    }

    @Test(arguments: [false, true])
    func stoppingQueuedPracticeAllowsRetry(sessionOpening: Bool) throws {
        let state = waitingForPractice()
        let opening = sessionOpening ? session(state) : nil
        try #require(state.status == .connecting && state.demo == .running)
        state.stop()
        opening?.events.connected(SessionCreated(session: "late"))
        #expect(state.pendingText.isEmpty)
        #expect(state.demo != .running && state.effectiveMode == .background)
        #expect(state.session == nil)
        state.runInstantDemo()
        #expect(state.demo == .running && state.effectiveMode == .dryRun)
        #expect(state.pendingText == [PendingText(text: AppState.instantDemoText)])
    }

    @Test func stoppingDuringStartupClearsTheNoteUntilRetry() throws {
        let state = onboardingState()
        state.autoStartBrain = true
        var completion: ((BrainProcess.Outcome) -> Void)?
        state.ensureBrain = { _, done in completion = done }
        state.runInstantDemo()
        let finish = try #require(completion)
        let startingNote = try #require(state.brainNote)

        state.stop()
        #expect(state.brainNote == nil)
        finish(.failed("old failure"))
        #expect(state.status == .off && state.brainNote == nil)

        state.runInstantDemo()
        #expect(state.status == .connecting && state.brainNote == startingNote)
    }

    @Test func changingModeKeepsThePracticeSessionUntilItFinishes() throws {
        let state = waitingForPractice()
        let s = session(state)
        s.events.connected(SessionCreated(session: "practice"))
        try #require(state.pendingText.isEmpty && s.config.mode == .dryRun)
        state.mode = .guide
        #expect(state.session === s && state.effectiveMode == .dryRun)
        state.demoProgress(TaskUpdated(taskID: "1", state: "done", title: "scroll down"))
        #expect(state.demo != .running && state.effectiveMode == .guide)
    }

    @Test func replacingASentPracticeSessionRestoresOrdinaryAnswers() throws {
        let state = waitingForPractice()
        let s = session(state)
        s.events.connected(SessionCreated(session: "practice"))
        try #require(state.pendingText.isEmpty && state.demo == .running)
        // Done on the practice page reconnects before the old task finishes.
        state.connect()
        let next = session(state)
        next.events.connected(SessionCreated(session: "new"))
        state.showAnswer("A normal reply")
        #expect(state.demo != .running && next.config.mode == .background)
        #expect(state.answer == "A normal reply")
    }

    // Stop on a practice request already sent still
    // stops that session's run, keeps the session, and the run ends on its own
    // stopped update (same as before the fix).
    @Test func stoppingASentPracticeStillStopsTheRun() throws {
        let state = waitingForPractice()
        let s = session(state)
        s.events.connected(SessionCreated(session: "practice"))
        try #require(state.pendingText.isEmpty && state.demo == .running && !s.stopped)
        state.stop()
        #expect(s.stopped)
        #expect(state.session === s && state.demo == .running)
        state.demoProgress(TaskUpdated(taskID: "1", state: "stopped", title: "scroll down"))
        #expect(state.demo != .running && state.effectiveMode == .background)
    }

    // Outside practice, Stop does what it did before: the queue is dropped and
    // the opening session is stopped, not closed.
    @Test func stoppingAnOrdinaryQueuedRequestIsUnchanged() throws {
        let state = onboardingState()
        state.mode = .background
        let s = session(state)
        state.pendingText = ["open notes"]
        try #require(state.demo != .running)
        state.stop()
        #expect(state.pendingText.isEmpty)
        #expect(s.stopped && state.session === s)
    }
}
