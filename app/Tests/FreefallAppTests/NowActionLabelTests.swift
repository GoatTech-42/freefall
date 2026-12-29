import AppKit
import FreefallClient
import FreefallCore
import SwiftUI
import Testing
@testable import FreefallApp

/// Inspect the native Now row without running commands or enabling VoiceOver.
@MainActor
@Test func nowDistinguishesPlannedDispatchedAndFailedActions() throws {
    _ = NSApplication.shared
    let suite = "ai.freefall.now-labels.\(UUID())"
    let store = try #require(UserDefaults(suiteName: suite))
    let tempDir = FileManager.default.temporaryDirectory.appendingPathComponent(suite)
    defer {
        store.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: tempDir)
    }
    store.set("Local", forKey: "provider")
    let memory = MemoryStore(directory: tempDir)
    let state = AppState(store: store, memory: memory)
    let box = PopoverView(state: state)

    // Feed synthetic receipts through the same formatter and record path as the app.
    state.brainSession = "fixture"
    state.tasks = [TaskRecord(id: "task", run: "fixture/1", title: "Test", state: "active",
                              started: Date(), mode: "background")]

    func recorded(_ line: String, _ outcome: ExecOutcome, ms: Double? = 400) throws -> Step {
        state.commandDone(WireCommand(cmdID: "row", line: line), outcome)
        var step = try #require(state.current?.steps.first)
        #expect(step.line == line)
        #expect(step.ok == outcome.ok && step.via == outcome.via)
        step.act = ms
        return step
    }

    func read(_ step: Step) throws -> (label: String, value: String) {
        let host = NSHostingView(rootView: box.stepRow(step, time: 0).environment(\.accessibilityEnabled, true))
        host.frame = CGRect(x: 0, y: 0, width: 312, height: 24)
        host.layoutSubtreeIfNeeded()
        let row = try #require(host.accessibilityChildren()?.first as AnyObject?)
        let value: String? = row.accessibilityValue?()
        return (row.accessibilityLabel?() ?? "", value ?? "")
    }

    let line = "click 50 60"
    var click = try recorded(line, ExecOutcome(ok: true, via: "dry-run"))
    let planned = try read(click)
    #expect(planned.label == "Dry run. Click planned")
    #expect(planned.value == "0.4 seconds")
    let sent = try read(recorded(line, ExecOutcome(ok: true, via: "pid-events")))
    #expect(sent.label == "Click dispatched")
    #expect(sent.value == "0.4 seconds")

    // A refusal (via == "none") stays distinct from a partial failure both with
    // and without a plain reason, and even when Step.text lacks a "Not sent" prefix.
    let refusedReceipt = try recorded(line, ExecOutcome(ok: false, error: "off_target_window", via: "none"))
    #expect(refusedReceipt.text == "Not sent: off target window")
    let refusedRow = try read(refusedReceipt)
    #expect(refusedRow.label == "Click failed. Not sent: off target window")
    #expect(refusedRow.value == "0.4 seconds")
    #expect(!refusedRow.label.contains("off_target_window") && !refusedRow.value.contains("off_target_window"))

    let bareRefusalReceipt = try recorded(line, ExecOutcome(ok: false, via: "none"))
    #expect(bareRefusalReceipt.text == "Not sent")
    let bareRefusalRow = try read(bareRefusalReceipt)
    #expect(bareRefusalRow.label == "Click failed. Not sent")
    #expect(bareRefusalRow.value == "0.4 seconds")

    var fallbackRefusal = click
    fallbackRefusal.via = "none"
    fallbackRefusal.status = .failed
    fallbackRefusal.ok = false
    let fallbackRefusalRow = try read(fallbackRefusal)
    #expect(fallbackRefusalRow.label == "Click failed. Not sent")

    // A partial failure is different from a refusal before input was sent.
    let failed = try read(recorded(line, ExecOutcome(ok: false, error: "partial", via: "hid-events")))
    #expect(failed.label == "Click failed: partial")
    #expect(failed.value == "0.4 seconds")
    #expect(!failed.label.contains("Not sent"))

    let bareFailed = try read(recorded(line, ExecOutcome(ok: false, via: "hid-events")))
    #expect(bareFailed.label == "Click failed")
    #expect(bareFailed.value == "0.4 seconds")

    // Unconfirmed text entry surfaces the read-back warning without leaking typed words.
    let unconfirmedReceipt = ExecOutcome(ok: true, via: "pid-events", observed: ["confirm": Executor.unconfirmed])
    let unconfirmed = try read(recorded("type \"Sample words\"", unconfirmedReceipt))
    #expect(unconfirmed.label == "Text entry dispatched, not confirmed")
    #expect(unconfirmed.value == "0.4 seconds")
    #expect(!unconfirmed.label.contains("Sample words"))

    let unconfirmedLiteral = try read(recorded("type \"Sample (not confirmed)\"", unconfirmedReceipt))
    #expect(unconfirmedLiteral.label == "Text entry dispatched, not confirmed")
    #expect(unconfirmedLiteral.value == "0.4 seconds")

    // A failed step with a plain user-facing reason from Step.words keeps the
    // plain reason in VoiceOver without leaking raw client error codes.
    let blocked = try read(Step(
        id: "b",
        line: "click 102 390 left",
        text: "Not sent: blocked by another app's window",
        status: .failed,
        ok: false,
        via: "none",
        error: "off_target_window: blocked by another app's window",
        act: 400
    ))
    #expect(blocked.label == "Click failed. Not sent: blocked by another app's window")
    #expect(blocked.value == "0.4 seconds")
    #expect(!blocked.label.contains("off_target_window") && !blocked.value.contains("off_target_window"))

    let partialReason = try read(Step(
        id: "p",
        line: "click 102 390 left",
        text: "Failed: target changed",
        status: .failed,
        ok: false,
        via: "hid-events",
        error: "target_changed",
        act: 300
    ))
    #expect(partialReason.label == "Click failed: target changed")
    #expect(partialReason.value == "0.3 seconds")
    #expect(!partialReason.label.contains("target_changed") && !partialReason.value.contains("target_changed"))

    let bareNotSent = try read(Step(
        id: "n",
        line: "click 102 390 left",
        text: "Not sent",
        status: .failed,
        ok: false,
        via: "none",
        act: 200
    ))
    #expect(bareNotSent.label == "Click failed. Not sent")
    #expect(bareNotSent.value == "0.2 seconds")

    let blockedType = try read(Step(
        id: "bt",
        line: "type \"Sample words\"",
        text: "Not sent: blocked by another app's window",
        status: .failed,
        ok: false,
        via: "none",
        error: "off_target_window: blocked by another app's window",
        act: 200
    ))
    #expect(blockedType.label == "Text entry failed. Not sent: blocked by another app's window")
    #expect(!blockedType.label.contains("Sample words") && !blockedType.label.contains("off_target_window"))

    let quotedType = try read(Step(
        id: "qt",
        line: "type \"Sample words\"",
        text: "Failed: the field reads Sample words",
        status: .failed,
        ok: false,
        via: "pid-events",
        error: "type_mismatch: the field reads Sample words",
        act: 200
    ))
    #expect(quotedType.label == "Text entry failed")
    #expect(!quotedType.label.contains("Sample words") && !quotedType.label.contains("type_mismatch"))

    let quotedRefusedType = try read(recorded(
        "type \"Sample words\"",
        ExecOutcome(ok: false, error: "blocked: cannot type Sample words here", via: "none")
    ))
    #expect(quotedRefusedType.label == "Text entry failed. Not sent")
    #expect(!quotedRefusedType.label.contains("Sample words") && !quotedRefusedType.label.contains("blocked"))

    for (line, via, expected) in [
        ("press cmd+l", "hid-events", "Key press dispatched"),
        ("press #2", "ax-press", "Control press dispatched"),
        ("press #2", "ax-select", "Control press dispatched"),
        ("click 10 20", "ax-select", "Click dispatched"),
        ("type #3 \"Sample words\"", "ax-insert", "Text entry dispatched"),
        ("type \"Sample (not confirmed)\"", "pid-events", "Text entry dispatched"),
        ("type \"Sample words\"", "dry-run", "Dry run. Text entry planned"),
        ("open \"Example App\"", "workspace", "Open request dispatched"),
        ("scroll 10 10 0 3", "ax-scroll", "Scroll dispatched"),
        ("click 10 20", "ax", "Click dispatched"),
        ("click 10 20 x2", "dry-run", "Dry run. Double click planned"),
    ] {
        let row = try read(recorded(line, ExecOutcome(ok: true, via: via)))
        #expect(row.label == expected)
    }

    let selection = try read(recorded("press #2", ExecOutcome(ok: false, error: "Sample detail", via: "ax-select")))
    #expect(selection.label == "Control press failed: Sample detail")
    #expect(selection.value == "0.4 seconds")

    // Selection can fail after a route has been chosen. Leave the visible help alone,
    // and never leak target names from arbitrary text or raw error details.
    let refused = try read(Step(id: "r", line: "press #2", text: "Sample row", status: .failed,
                                ok: false, via: "ax-select", error: "Sample failure detail", act: 500))
    #expect(refused.label == "Control press failed")
    #expect(refused.value == "0.5 seconds")
    #expect(!refused.label.contains("Sample row") && !refused.label.contains("Sample failure detail"))
    #expect(!refused.value.contains("Sample row") && !refused.value.contains("Sample failure detail"))

    // A waiting step, an unreported dispatch or a non-action keeps its status.
    for status in [Step.Status.waiting, .active, .todo] {
        click.status = status
        let row = try read(click)
        #expect(row.value.hasPrefix(status.rawValue))
        #expect(!row.label.contains("dispatched") && !row.label.contains("failed"))
    }
    for via in ["", "noop", "virtual", "unknown", "ax-read"] {
        let row = try read(recorded(line, ExecOutcome(ok: true, via: via), ms: nil))
        #expect(row.label == "Clicked" && row.value.hasPrefix("done"))
    }
    let wait = try read(recorded("wait 250", ExecOutcome(ok: true, via: "noop"), ms: nil))
    #expect(wait.label == "Waited 250 ms")
}
