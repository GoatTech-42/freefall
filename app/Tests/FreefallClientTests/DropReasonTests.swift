import Foundation
import Testing
@testable import FreefallClient

/// Public #3540: when the socket to the brain goes, the app keeps why: the
/// brain's close code and reason, or the error when no close frame came.
/// Nothing else. No socket opens here.
@Suite struct DropReasonTests {
    @Test func aCloseFrameGivesItsCodeAndReason() {
        let r = BrainConnection.dropReason(code: .internalServerError, reason: Data("keepalive ping timeout".utf8),
                                           error: "Socket is not connected")
        #expect(r == "closed by the brain (1011): keepalive ping timeout")
        #expect(BrainConnection.dropReason(code: .goingAway, reason: nil, error: nil) == "closed by the brain (1001)")
    }

    @Test func noCloseFrameGivesTheErrorAndSaysSo() {
        #expect(BrainConnection.dropReason(code: .invalid, reason: nil, error: "The network connection was lost.")
            == "The network connection was lost. (no close frame)")
        #expect(BrainConnection.dropReason(code: .invalid, reason: nil, error: nil) == "the connection dropped (no close frame)")
    }

    @Test func theReasonStaysOnOneShortLine() {
        let r = BrainConnection.dropReason(code: .policyViolation, reason: Data(("a\nb " + String(repeating: "x", count: 300)).utf8),
                                           error: nil)
        #expect(!r.contains("\n") && r.hasPrefix("closed by the brain (1008): a b x"))
        #expect(r.count <= "closed by the brain (1008): ".count + 123)
    }
}
