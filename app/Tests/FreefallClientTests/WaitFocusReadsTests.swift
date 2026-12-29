import ApplicationServices
import Foundation
import Testing
@testable import FreefallClient
@testable import FreefallCore

/// public #3589: `press cmd+n`, then `wait`, then `type "focus test M"` as
/// separate lines. The state timer read no focus while the wait ran, so the
/// two reads before the next frame still named the old window and the type
/// was refused as `stale_target`. While a `wait` is the line in flight the
/// timer reports state again, focus read included, and the focus check
/// (`FocusGuard`, unchanged) decides on reads of the new window.
///
/// Everything here is stand-ins: containers are application elements of pids
/// that are never read or acted on, only compared; focus reads come from a
/// stub; the session is aimed at an app that is not running, so a line the
/// check lets through is refused later (no_target_app) and nothing reaches
/// any app. The timer is not started: each tick is one `publishState()`.
@Suite(.serialized) struct WaitFocusReadsTests {
    /// Two documents of one app with the same title, and a sheet. AX compares
    /// the element itself, never its title, so the two stay apart.
    static let original = AXContainer(AXUIElementCreateApplication(90_011))
    static let newDocument = AXContainer(AXUIElementCreateApplication(90_012))
    static let sheet = AXContainer(AXUIElementCreateApplication(90_013))

    /// Where focus is now, and what was asked of AX (any thread).
    final class Stand: @unchecked Sendable {
        private let lock = NSLock()
        private var _focus: AXContainer?
        private var _asked: [String] = []
        var focus: AXContainer? {
            get { lock.withLock { _focus } }
            set { lock.withLock { _focus = newValue } }
        }
        var asked: [String] { lock.withLock { _asked } }
        func note(_ s: String) { lock.withLock { _asked.append(s) } }
        func read() -> AXContainer? { lock.withLock { _asked.append("focus container"); return _focus } }
    }

    final class Box<T> { var value: T; init(_ v: T) { value = v } }

    struct Rig {
        let s: ClientSession
        let stand: Stand
        let sent: Box<[Envelope]>
        let done: Box<[String: ExecOutcome]>
        var states: Int { sent.value.filter { $0.type == EventType.clientState }.count }
    }

    @MainActor func rig(private isPrivate: Bool = false) -> Rig {
        var config = SessionConfig()
        config.mode = .background
        config.captureEnabled = false
        config.inputTap = false
        config.targetApp = isPrivate ? "PrivateTestTarget" : "FreefallNoSuchFixtureApp"
        config.captureMode = isPrivate ? .app : .screen
        let s = ClientSession(config: config)
        let stand = Stand()
        let sent = Box<[Envelope]>([])
        let done = Box<[String: ExecOutcome]>([:])
        s.connection.sentTap = { sent.value.append($0) }
        s.events.commandDone = { cmd, out in done.value[cmd.cmd_id] = out }
        s.axTrusted = { true }  // the test runner has no Accessibility grant
        s.appForAX = { t, _ in stand.note("ax \(t ?? "-")"); return nil }
        s.processByName = { t in stand.note("by name \(t)"); return nil }
        s.readFocusContainer = { _ in stand.read() }
        s.readMenuSnapshot = { _ in nil }
        // Not a password field (the stub cannot be read); the secure test says yes.
        s.executor.typesIntoSecureField = { false }
        return Rig(s: s, stand: stand, sent: sent, done: done)
    }

    /// One state-timer tick, and its focus read applied. `lastState` is
    /// cleared first so the tick sends a report even when nothing changed.
    @MainActor func tick(_ r: Rig) async {
        r.s.lastState = nil
        r.s.publishState()
        for _ in 0..<100 where r.s.readingFocus { try? await Task.sleep(nanoseconds: 2_000_000) }
        try? await Task.sleep(nanoseconds: 5_000_000)
    }

    /// A frame taken now.
    @MainActor func frame(_ r: Rig, _ seq: UInt32) async {
        try? await Task.sleep(nanoseconds: 5_000_000)
        r.s.history.record(seq: seq, ts: r.s.clock.now(), changedRect: nil)
        try? await Task.sleep(nanoseconds: 5_000_000)
    }

    @MainActor func start(_ r: Rig, _ cmds: [WireCommand]) {
        r.s.queue.append(contentsOf: cmds)
        r.s.pump()
    }

    @MainActor func result(_ r: Rig, _ id: String, within ms: Int = 3000) async -> ExecOutcome? {
        for _ in 0..<(ms / 10) where r.done.value[id] == nil { try? await Task.sleep(nanoseconds: 10_000_000) }
        return r.done.value[id]
    }

    @MainActor func run(_ r: Rig, _ cmd: WireCommand) async -> ExecOutcome? {
        start(r, [cmd])
        return await result(r, cmd.cmd_id)
    }

    static func press(_ id: String = "c_n", frame: UInt32 = 1) -> WireCommand {
        // dry-run: the press is planned, nothing is posted.
        WireCommand(cmdID: id, line: "press cmd+n", frameSeq: frame, mode: "dry-run")
    }
    static func wait(_ id: String = "c_w", ms: Int = 500, frame: UInt32 = 1) -> WireCommand {
        WireCommand(cmdID: id, line: "wait \(ms)", frameSeq: frame, mode: "background")
    }
    static func type(_ id: String = "c_t", frame: UInt32) -> WireCommand {
        WireCommand(cmdID: id, line: "type \"focus test M\"", frameSeq: frame, mode: "background")
    }

    /// Focus in the original document, read twice; frame 1.
    @MainActor func before(_ r: Rig) async {
        r.stand.focus = Self.original
        await tick(r)
        await tick(r)
        await frame(r, 1)
    }

    /// `press cmd+n`, then `wait` as its own line: the new document takes
    /// focus right after the wait was sent; `ticks` state ticks run during
    /// it. Frame 2 is the next turn's frame, after the wait.
    @MainActor func newDocumentThenWait(_ r: Rig, ticks: Int = 3) async -> (statesDuringWait: Int, readsDuringWait: Int) {
        await before(r)
        #expect(await run(r, Self.press()) != nil)
        start(r, [Self.wait()])
        #expect(r.s.inFlight?.cmd_id == "c_w" && r.s.busy)
        r.stand.focus = Self.newDocument
        let states = r.states, reads = r.s.focusGuard.reads.count
        for _ in 0..<ticks { await tick(r) }
        let during = (r.states - states, r.s.focusGuard.reads.count - reads)
        #expect(r.done.value["c_w"] == nil, "the wait was still in flight")
        #expect(await result(r, "c_w")?.ok == true)
        await frame(r, 2)
        return during
    }

    // MARK: - Separate lines

    /// The issue's failing trial: focus and the frame settled in the new
    /// document, so the type goes on (here to no_target_app: nothing runs).
    @MainActor @Test func separateLinesTypeOnceTheNewDocumentAndFrameSettled() async {
        let r = rig()
        let during = await newDocumentThenWait(r)
        #expect(during.statesDuringWait >= 1, "state reports go out during the wait")
        #expect(during.readsDuringWait >= 2, "focus reads are recorded during the wait")
        let out = await run(r, Self.type(frame: 2))
        #expect(out != nil && out?.error != "stale_target", "\(String(describing: out))")
        #expect(r.s.executor.postedCount == 0)
    }

    /// Same-titled documents (public #3589 comment), run 2: focus went back
    /// to the original document after frame 2 but before the type arrived.
    /// The keys would land in a document the gate did not decide on.
    @MainActor @Test func focusBackInTheSameTitledOriginalDocumentIsRefused() async {
        let r = rig()
        _ = await newDocumentThenWait(r)
        r.stand.focus = Self.original
        let out = await run(r, Self.type(frame: 2))
        #expect(out?.error == "stale_target", "\(String(describing: out))")
        #expect(r.s.executor.postedCount == 0)
    }

    // MARK: - Still refused

    /// `press cmd+n; wait 500; type ...` in one batch: every line was planned
    /// on frame 1, before the new document existed.
    @MainActor @Test func oneBatchPlannedOnTheOldFrameIsStillRefused() async {
        let r = rig()
        await before(r)
        start(r, [Self.press(), Self.wait(), Self.type(frame: 1)])
        r.stand.focus = Self.newDocument
        for _ in 0..<3 { await tick(r) }
        let out = await result(r, "c_t")
        #expect(out?.error == "stale_target", "\(String(describing: out))")
        #expect(r.s.executor.postedCount == 0)
    }

    /// A sheet opened during the wait, after the latest frame.
    @MainActor @Test func aSheetThatOpenedDuringTheWaitAfterTheFrameIsRefused() async {
        let r = rig()
        await before(r)
        #expect(await run(r, Self.press()) != nil)
        start(r, [Self.wait()])
        r.stand.focus = Self.newDocument
        await tick(r)
        await tick(r)
        await frame(r, 2)
        r.stand.focus = Self.sheet
        await tick(r)
        #expect(await result(r, "c_w")?.ok == true)
        let out = await run(r, Self.type(frame: 2))
        #expect(out?.error == "stale_target", "\(String(describing: out))")
        #expect(r.s.executor.postedCount == 0)
    }

    /// A wait too short for two reads of the new document before the next
    /// frame: the last read before that frame but one is still the original
    /// document's, so the type is refused (the known boundary).
    @MainActor @Test func aWaitWithFewerThanTwoSettledReadsIsRefused() async {
        let r = rig()
        let during = await newDocumentThenWait(r, ticks: 1)
        #expect(during.readsDuringWait <= 1)
        let out = await run(r, Self.type(frame: 2))
        #expect(out?.error == "stale_target", "\(String(describing: out))")
    }

    /// Stop during the wait: nothing queued after it runs, the wait never
    /// reports done, and the session is idle again.
    @MainActor @Test func stopDuringTheWaitEndsCleanly() async {
        let r = rig()
        await before(r)
        start(r, [Self.wait(ms: 300), Self.type(frame: 1)])
        r.stand.focus = Self.newDocument
        await tick(r)
        r.s.userStop()
        #expect(r.s.inFlight == nil && r.s.queue.isEmpty && !r.s.busy)
        try? await Task.sleep(nanoseconds: 600_000_000)
        #expect(r.done.value.isEmpty, "\(r.done.value.keys)")
        #expect(r.s.executor.postedCount == 0)
        let nack = r.sent.value.last { $0.type == EventType.inputNack }
        #expect(nack != nil)
        // Ticks after the stop report as on any idle session.
        let states = r.states
        await tick(r)
        #expect(r.states == states + 1)
    }

    /// The password-field refusal still applies to a type after the wait.
    @MainActor @Test func typeAfterTheWaitIntoASecureFieldIsRefused() async {
        let r = rig()
        _ = await newDocumentThenWait(r)
        r.s.executor.typesIntoSecureField = { true }
        let out = await run(r, Self.type(frame: 2))
        #expect(out?.error == "secure_field", "\(String(describing: out))")
        #expect(r.s.executor.postedCount == 0)
    }

    /// Private mode with no process bound (public #3209): the wait's ticks
    /// report state but read no focus, from the target or any other app.
    @MainActor @Test func privateUnboundDuringTheWaitReadsNoFocus() async {
        let r = rig(private: true)
        #expect(r.s.privateUnbound)
        r.stand.focus = Self.newDocument
        start(r, [Self.wait()])
        #expect(r.s.inFlight?.cmd_id == "c_w")
        let states = r.states
        for _ in 0..<3 { await tick(r) }
        #expect(r.states > states, "state reports go out during the wait")
        #expect(r.done.value["c_w"] == nil)
        #expect(r.stand.asked.isEmpty, "\(r.stand.asked)")
        #expect(r.s.focusGuard.reads.isEmpty)
        for env in r.sent.value where env.type == EventType.clientState {
            if case .object(let o) = env.data { #expect(o["ax_focus"] == nil || o["ax_focus"] == .null) }
        }
        #expect(await result(r, "c_w")?.ok == true)
    }
}
