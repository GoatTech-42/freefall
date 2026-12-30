import CoreGraphics
import Testing

@testable import FreefallClient

/// While Freefall acts, the user sees it and can stop it, in every mode, with
/// the companion on or off. Quartz points, y down.
@Suite(.serialized) struct ActivityIndicatorTests {
    /// 1440 x 900 main screen: 25 pt menu bar, 70 pt Dock at the bottom.
    static let visible = CGRect(x: 0, y: 25, width: 1440, height: 805)
    static let size = CGSize(width: 200, height: 28)

    @Test func everyTaskStateShowsAnIndicatorWithTheCompanionOnOrOff() {
        for s in [BuddyState.thinking, .working, .waiting, .paused] {
            #expect(ActivityIndicator.acting(s))
            #expect(ActivityIndicator.kind(state: s, companionOn: true) == .pill)
            #expect(ActivityIndicator.kind(state: s, companionOn: false) == .capsule)
        }
        // The done mark and an error end the task in the same place.
        #expect(ActivityIndicator.kind(state: .done, companionOn: false) == .capsule)
        #expect(ActivityIndicator.kind(state: .error, companionOn: false) == .capsule)
        #expect(ActivityIndicator.kind(state: .idle, companionOn: false) == .none)
        // A confirmation always shows, also with the companion off (it used
        // to be hidden with the buddy and could only time out).
        #expect(ActivityIndicator.kind(state: .idle, companionOn: false, confirmPending: true) == .capsule)
    }

    @Test func seenMeansOrderedInOpaqueUncoveredAndDrawn() {
        let on = ActivityIndicator.Seen(orderedIn: true, alpha: 1, occlusionVisible: true, drawn: true)
        #expect(ActivityIndicator.seen(on))
        var s = on; s.orderedIn = false; #expect(!ActivityIndicator.seen(s))
        s = on; s.alpha = 0.2; #expect(!ActivityIndicator.seen(s))
        s = on; s.occlusionVisible = false; #expect(!ActivityIndicator.seen(s))
        s = on; s.drawn = false; #expect(!ActivityIndicator.seen(s))
    }

    @Test func capsuleSitsOutsideTheFrontWindow() {
        let window = CGRect(x: 300, y: 100, width: 800, height: 500)
        let o = ActivityIndicator.capsuleOrigin(size: Self.size, frontWindow: window, visible: Self.visible)
        let r = CGRect(origin: o, size: Self.size)
        #expect(!r.intersects(window))
        #expect(Self.visible.contains(r))
        #expect(o == CGPoint(x: 300, y: 608))  // just below the window's bottom-left
    }

    @Test func capsuleNeverTakesTheTopRight() {
        // A window filling the visible frame (or a full-screen app): no room
        // outside it, so the capsule goes to the bottom-left corner.
        for window in [Self.visible, CGRect(x: 0, y: 0, width: 1440, height: 900)] {
            let o = ActivityIndicator.capsuleOrigin(size: Self.size, frontWindow: window, visible: Self.visible)
            #expect(o == CGPoint(x: 8, y: Self.visible.maxY - 8 - Self.size.height))
        }
        let o = ActivityIndicator.capsuleOrigin(size: Self.size, frontWindow: nil, visible: Self.visible)
        #expect(o.x < Self.visible.midX && o.y > Self.visible.midY)
    }

    @Test func capsuleOnlyTakesClicksOnItsStopButton() {
        let capsule = CGRect(x: 300, y: 608, width: 200, height: 28)
        let stop = CGRect(x: 440, y: 610, width: 56, height: 24)
        let pill = CGRect(x: 700, y: 400, width: 220, height: 28)
        let off = OverlayController.clickRect(companionOn: false, confirmPending: false, yields: false,
                                              pill: nil, capsule: capsule, stop: stop)
        #expect(off == stop.insetBy(dx: -2, dy: -2))
        #expect(!(off?.contains(CGPoint(x: 310, y: 620)) ?? true))  // the label part lets agent clicks through
        // A confirmation takes its whole capsule; the companion pill as before.
        #expect(OverlayController.clickRect(companionOn: false, confirmPending: true, yields: true,
                                            pill: nil, capsule: capsule, stop: stop) == capsule.insetBy(dx: -2, dy: -2))
        #expect(OverlayController.clickRect(companionOn: true, confirmPending: false, yields: false,
                                            pill: pill, capsule: nil, stop: stop) == pill.insetBy(dx: -2, dy: -2))
        #expect(OverlayController.clickRect(companionOn: false, confirmPending: false, yields: true,
                                            pill: nil, capsule: capsule, stop: stop) == nil)
    }

    // Public #3561: with the companion off, a confirmation is drawn twice, in
    // the pill under the pointer and in the capsule. Both must take clicks.
    static let capsule = CGRect(x: 300, y: 608, width: 200, height: 28)
    static let stop = CGRect(x: 440, y: 610, width: 56, height: 24)
    static let pill = CGRect(x: 700, y: 400, width: 220, height: 28)
    /// Where Now sits in the pill under the pointer.
    static let nowInPill = CGPoint(x: 890, y: 414)

    static func clickable(companionOn: Bool, confirmPending: Bool, yields: Bool = false,
                          pill: CGRect? = pill) -> [CGRect] {
        OverlayController.clickRects(companionOn: companionOn, confirmPending: confirmPending, yields: yields,
                                     pill: pill, capsule: capsule, stop: stop)
    }

    @Test func companionOffConfirmationTakesClicksOnThePillUnderThePointer() {
        let rects = Self.clickable(companionOn: false, confirmPending: true)
        #expect(rects.contains { $0.contains(Self.nowInPill) })
        #expect(rects.contains { $0.contains(CGPoint(x: 310, y: 620)) })  // the capsule still does
        #expect(rects == [Self.capsule.insetBy(dx: -2, dy: -2), Self.pill.insetBy(dx: -2, dy: -2)])
        // A confirmation never yields to Freefall's own clicks.
        #expect(Self.clickable(companionOn: false, confirmPending: true, yields: true) == rects)
    }

    @Test func noConfirmationOrCompanionOnTakesClicksAsBefore() {
        for on in [false, true] {
            for pending in [false, true] {
                for yields in [false, true] where on || !pending {
                    let old = OverlayController.clickRect(companionOn: on, confirmPending: pending, yields: yields,
                                                          pill: Self.pill, capsule: Self.capsule, stop: Self.stop)
                    #expect(Self.clickable(companionOn: on, confirmPending: pending, yields: yields)
                            == [old].compactMap { $0 })
                }
            }
        }
        // Companion on: only the pill, never the capsule.
        #expect(Self.clickable(companionOn: true, confirmPending: true) == [Self.pill.insetBy(dx: -2, dy: -2)])
    }

    @Test func pillStopsTakingClicksOnceTheConfirmationEnds() {
        // The pill's frame can linger for a frame after the confirmation is
        // answered; only the capsule's Stop takes clicks then.
        let after = Self.clickable(companionOn: false, confirmPending: false)
        #expect(after == [Self.stop.insetBy(dx: -2, dy: -2)])
        #expect(!after.contains { $0.contains(Self.nowInPill) })
        #expect(Self.clickable(companionOn: false, confirmPending: false, yields: true).isEmpty)
        // And with no pill drawn, only the capsule.
        #expect(Self.clickable(companionOn: false, confirmPending: true, pill: nil)
                == [Self.capsule.insetBy(dx: -2, dy: -2)])
    }

    @Test func clickRectsListEachPartOnceAndNeverAnEmptyRect() {
        let pad = { (r: CGRect) in r.insetBy(dx: -2, dy: -2) }
        // Only the pill drawn, or neither.
        #expect(OverlayController.clickRects(companionOn: false, confirmPending: true, yields: false,
                                             pill: Self.pill, capsule: nil, stop: Self.stop) == [pad(Self.pill)])
        #expect(OverlayController.clickRects(companionOn: false, confirmPending: true, yields: false,
                                             pill: nil, capsule: nil, stop: Self.stop).isEmpty)
        // The pill and the capsule in the same place: one rect, not two.
        #expect(OverlayController.clickRects(companionOn: false, confirmPending: true, yields: false,
                                             pill: Self.capsule, capsule: Self.capsule, stop: Self.stop)
                == [pad(Self.capsule)])
        // A null, zero or zero-width frame (a view not laid out yet) never
        // becomes a 4 x 4 point click area.
        for bad in [CGRect.null, .zero, CGRect(x: 10, y: 10, width: 0, height: 34)] {
            #expect(OverlayController.clickRect(companionOn: true, confirmPending: false, yields: false,
                                                pill: bad, capsule: nil, stop: nil) == nil)
            #expect(OverlayController.clickRect(companionOn: false, confirmPending: false, yields: false,
                                                pill: nil, capsule: bad, stop: bad) == nil)
            #expect(OverlayController.clickRects(companionOn: false, confirmPending: true, yields: false,
                                                 pill: bad, capsule: bad, stop: bad).isEmpty)
            #expect(OverlayController.clickRects(companionOn: false, confirmPending: true, yields: false,
                                                 pill: bad, capsule: Self.capsule, stop: Self.stop)
                    == [pad(Self.capsule)])
        }
    }

    /// A headless overlay with a pending confirmation, the companion off, the
    /// pill and the capsule both drawn, and a pointer the test moves. No
    /// window is shown and the real pointer is never read.
    final class Pointer: @unchecked Sendable {
        var t: Double
        var at: CGPoint = .zero
        var answers: [(String, Bool)] = []
        var log: [String] = []
        init(_ t: Double) { self.t = t }
    }

    static let capsulePoint = CGPoint(x: 400, y: 622)

    func confirmingOverlay() -> (OverlayController, Pointer) {
        let c = OverlayController()
        let m = c.model
        let p = Pointer(BuddyModel.now)
        m.clock = { p.t }
        m.injectedReason = { nil }
        m.onConfirm = { id, ok in p.answers.append((id, ok)) }
        m.onLog = { p.log.append($0.text) }
        m.visible = false
        m.followPointer = false
        m.requestConfirm(id: "c1", summary: "Press Send", countdown: 600)
        m.pillRect = Self.pill
        m.capsuleRect = Self.capsule
        m.capsuleOrigin = Self.capsule.origin
        c.capsulePlacedAt = p.t + 1000  // keep step() off the live window list
        c.readPointer = { p.at }
        return (c, p)
    }

    @MainActor @Test func stepPublishesThePillAndTheCapsuleWithTheCompanionOff() {
        let (c, p) = confirmingOverlay()
        defer { OwnWindows.setTakingClicks([]); IndicatorWatch.reset() }
        p.at = Self.nowInPill
        c.step()
        let published = OwnWindows.snapshot().takingClicks
        #expect(published == [Self.capsule.insetBy(dx: -2, dy: -2), Self.pill.insetBy(dx: -2, dy: -2)])
        // Once answered, only the capsule's Stop takes clicks.
        c.model.answerConfirm(false)
        c.step()
        #expect(!OwnWindows.snapshot().takingClicks.contains { $0.contains(Self.nowInPill) })
    }

    // The pill and the capsule each need their own 0.8 s rest: a rest on
    // one never lets a click on the other count.
    static let both: [(BuddyModel.ConfirmControl, BuddyModel.ConfirmControl)] = [(.capsule, .pill), (.pill, .capsule)]
    static func point(_ k: BuddyModel.ConfirmControl) -> CGPoint { k == .capsule ? capsulePoint : nowInPill }

    @Test func restOnOneControlNeverApprovesAClickOnTheOther() {
        for (a, b) in Self.both {
            let (c, p) = confirmingOverlay()
            let m = c.model
            p.t += 1
            m.hoverConfirm(true, on: a)
            p.t += 0.9  // rested 0.9 s on a
            #expect(m.confirm!.armed(at: p.t))
            // The pointer jumps to b: no hover exit and no poll yet.
            m.answerConfirm(true, source: .click, from: b)
            #expect(m.confirm != nil && p.answers.isEmpty, "\(a) -> \(b)")
            // A hover on b starts b's own rest.
            p.t += 0.1
            m.hoverConfirm(true, on: b)
            #expect(m.confirm?.hoverControl == b && m.confirm?.restStart == p.t)
            p.t += 0.5
            m.answerConfirm(true, source: .click, from: b)
            #expect(m.confirm != nil && p.answers.isEmpty)
            p.t += 0.4  // 0.9 s on b
            m.answerConfirm(true, source: .click, from: b)
            #expect(m.confirm == nil && p.answers.count == 1 && p.answers.first! == ("c1", true))
        }
    }

    @Test func aLateExitFromTheOldControlKeepsTheNewRest() {
        for (a, b) in Self.both {
            let (c, p) = confirmingOverlay()
            let m = c.model
            p.t += 1
            m.hoverConfirm(true, on: a)
            p.t += 0.2
            m.hoverConfirm(true, on: b)
            let onB = p.t
            p.t += 0.3
            m.hoverConfirm(false, on: a)  // AppKit's exit from a arrives late
            #expect(m.confirm?.hoverControl == b && m.confirm?.restStart == onB, "\(a) -> \(b)")
            p.t = onB + 0.9
            m.answerConfirm(true, source: .click, from: b)
            #expect(m.confirm == nil && p.answers.count == 1)
        }
    }

    @MainActor @Test func thePollEndsTheRestWhenThePointerJumpsToTheOtherControl() {
        for (a, b) in Self.both {
            let (c, p) = confirmingOverlay()
            defer { OwnWindows.setTakingClicks([]); IndicatorWatch.reset() }
            let m = c.model
            p.at = Self.point(a)
            p.t += 1
            m.hoverConfirm(true, on: a)
            c.step()
            #expect(m.confirm?.restStart != nil)  // still on a: the rest goes on
            p.t += 0.9
            p.at = Self.point(b)  // a jump with no hover events at all
            c.step()
            #expect(m.confirm?.hoverStart == nil && m.confirm?.restStart == nil, "\(a) -> \(b)")
            m.answerConfirm(true, source: .click, from: a)
            m.answerConfirm(true, source: .click, from: b)
            m.answerConfirm(true, source: .key)
            #expect(m.confirm != nil && p.answers.isEmpty)
            // A clean exit and enter between polls survives the next poll.
            m.hoverConfirm(true, on: b)
            p.t += 0.5
            c.step()
            #expect(m.confirm?.hoverControl == b && m.confirm?.restStart != nil)
            p.t += 0.4
            m.answerConfirm(true, source: .click, from: b)
            #expect(m.confirm == nil && p.answers.count == 1)
        }
    }

    @MainActor @Test func companionOnAndKeyApprovalsAreUnchanged() {
        // Companion on: one pill, a rest and a click, as before.
        let (c, p) = confirmingOverlay()
        defer { OwnWindows.setTakingClicks([]); IndicatorWatch.reset() }
        let m = c.model
        m.visible = true
        p.at = Self.nowInPill
        p.t += 1
        m.hoverConfirm(true)
        c.step()
        #expect(OwnWindows.snapshot().takingClicks == [Self.pill.insetBy(dx: -2, dy: -2)])
        p.t += 0.5
        c.step()
        m.answerConfirm(true, source: .click, from: .pill)
        #expect(m.confirm != nil)  // 0.5 s is not enough
        p.t += 0.4
        c.step()
        m.answerConfirm(true, source: .click, from: .pill)
        #expect(m.confirm == nil && p.answers.count == 1)

        // Companion off: a key counts after a rest on either control.
        for k in [BuddyModel.ConfirmControl.capsule, .pill] {
            let (c, p) = confirmingOverlay()
            let m = c.model
            p.at = Self.point(k)
            p.t += 1
            m.hoverConfirm(true, on: k)
            c.step()
            p.t += 0.9
            c.step()
            m.answerConfirm(true, source: .key)
            #expect(m.confirm == nil && p.answers.count == 1, "\(k)")
        }

        // No confirmation: nothing to rest on, and a stray hover is a no-op.
        let (c2, _) = confirmingOverlay()
        c2.model.answerConfirm(false)
        c2.model.hoverConfirm(true, on: .capsule)
        c2.step()
        #expect(c2.model.confirm == nil)
    }

    @Test func watchCountsWhatTheBrainGotWithNothingOnScreen() {
        IndicatorWatch.reset()
        defer { IndicatorWatch.reset() }
        IndicatorWatch.check(.frame, at: 1)  // no task: not counted
        IndicatorWatch.publish(acting: true, shown: false, at: 10)
        IndicatorWatch.check(.frame, at: 10.1)  // inside the grace for a new task
        IndicatorWatch.publish(acting: true, shown: true, at: 10.2)
        IndicatorWatch.check(.command, at: 10.3)
        IndicatorWatch.publish(acting: true, shown: false, at: 11)  // hidden mid-task
        IndicatorWatch.check(.frame, at: 11)
        IndicatorWatch.check(.command, at: 11)
        #expect(IndicatorWatch.counts == .init(frames: 2, frameMisses: 1, commands: 2, commandMisses: 1))
        IndicatorWatch.publish(acting: false, shown: false, at: 12)
        IndicatorWatch.check(.frame, at: 12)
        #expect(IndicatorWatch.counts.misses == 2)
    }

    @Test func stopHasAWordAndA24PointTarget() {
        #expect(LabelPill.stopHit == 24)
    }

    @Test func wholeScreenBadgeShowsWhileSharingWholeScreenIsActive() {
        #expect(ActivityIndicator.wholeScreenBadge == "Whole screen")
        #expect(ActivityIndicator.wholeScreenAccessibilityLabel == "Freefall is sharing your whole screen")
        for s in [BuddyState.listening, .thinking, .working, .waiting, .paused] {
            #expect(ActivityIndicator.showsWholeScreenBadge(sharingWholeScreen: true, state: s))
            #expect(!ActivityIndicator.showsWholeScreenBadge(sharingWholeScreen: false, state: s))
        }
        for s in [BuddyState.idle, .done, .error] {
            #expect(!ActivityIndicator.showsWholeScreenBadge(sharingWholeScreen: true, state: s))
        }
        // Companion off while Live listens in whole-screen mode: capsule stays visible with Stop.
        #expect(ActivityIndicator.kind(state: .listening, companionOn: false, sharingWholeScreen: true) == .capsule)
        #expect(ActivityIndicator.kind(state: .listening, companionOn: false, sharingWholeScreen: false) == .none)

        let model = BuddyModel()
        model.sharingWholeScreen = true
        model.set(state: .working, text: "Working")
        #expect(model.showsWholeScreenBadge)
        let pill = LabelPill(state: .working, text: "Working", sharingWholeScreen: true, onStop: {})
        #expect(pill.showsWholeScreenBadge)
        model.sharingWholeScreen = false  // Private mode
        #expect(!model.showsWholeScreenBadge)
    }
}
