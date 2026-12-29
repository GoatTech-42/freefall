import Foundation
import Testing
@testable import FreefallClient
@testable import FreefallCore

/// Push to talk always has a path that works: when the brain's speech paths
/// fail, Apple's on-device speech transcribes the app's own copy. A fake
/// recognizer stands in for Apple's; no microphone, no window, no network.
final class FakeRecognizer: OnDeviceRecognizer {
    var onDevice: Bool
    var allowed: Bool
    var result: Result<String, Error>
    var heard: [Data] = []

    init(onDevice: Bool = true, allowed: Bool = true, result: Result<String, Error> = .success("open safari")) {
        self.onDevice = onDevice
        self.allowed = allowed
        self.result = result
    }

    func supportsOnDevice(_ locale: Locale) -> Bool { onDevice }
    func authorize() async -> Bool { allowed }
    func transcribe(_ pcm: Data, locale: Locale) async throws -> String {
        heard.append(pcm)
        return try result.get()
    }
}

/// Holds each permission request and each transcription until the test lets it
/// go, so a Stop can land while Apple's recognizer is still working.
final class HeldRecognizer: OnDeviceRecognizer, @unchecked Sendable {
    private let lock = NSLock()
    private let holdsPermission: Bool
    private var permission: [CheckedContinuation<Bool, Never>] = []
    private var running: [Int: CheckedContinuation<String, Error>] = [:]
    private var _heard: [Data] = []

    init(holdsPermission: Bool = false) { self.holdsPermission = holdsPermission }

    var heard: [Data] { lock.withLock { _heard } }
    var asking: Bool { lock.withLock { !permission.isEmpty } }
    func transcribing(_ n: Int) -> Bool { lock.withLock { running[n] != nil } }

    func supportsOnDevice(_ locale: Locale) -> Bool { true }

    func authorize() async -> Bool {
        guard holdsPermission else { return true }
        return await withCheckedContinuation { c in lock.withLock { permission.append(c) } }
    }

    func transcribe(_ pcm: Data, locale: Locale) async throws -> String {
        try await withCheckedThrowingContinuation { c in
            lock.withLock {
                running[_heard.count] = c
                _heard.append(pcm)
            }
        }
    }

    func allow() {
        let c = lock.withLock { permission.isEmpty ? nil : permission.removeFirst() }
        c?.resume(returning: true)
    }

    func finish(_ n: Int, _ result: Result<String, Error>) {
        let c = lock.withLock { running.removeValue(forKey: n) }
        c?.resume(with: result)
    }
}

@MainActor @Suite struct OnDeviceSpeechTests {
    @Test func theOrderIsConfiguredThenDownloadedThenAppleThenSetUp() {
        #expect(SpeechFallback.order == [.configured, .downloadedLocal, .appleOnDevice, .setUp])
    }

    @Test func appleIsChosenOnlyWhenTheBrainAskedAndItRunsOnDevice() async {
        let en = Locale(identifier: "en-US")
        #expect(await SpeechFallback.choose(brainAsked: true, recognizer: FakeRecognizer(), locale: en, hasAudio: true)
            == .appleOnDevice)
        #expect(await SpeechFallback.choose(brainAsked: false, recognizer: FakeRecognizer(), locale: en, hasAudio: true)
            == .setUp)
        #expect(await SpeechFallback.choose(brainAsked: true, recognizer: nil, locale: en, hasAudio: true) == .setUp)
        #expect(await SpeechFallback.choose(brainAsked: true, recognizer: FakeRecognizer(), locale: en, hasAudio: false)
            == .setUp)
        #expect(await SpeechFallback.choose(brainAsked: true, recognizer: FakeRecognizer(allowed: false), locale: en,
                                            hasAudio: true) == .setUp)
    }

    @Test func aLanguageWithoutOnDeviceRecognitionNeverGoesToAServer() async {
        let r = FakeRecognizer(onDevice: false)
        #expect(await SpeechFallback.choose(brainAsked: true, recognizer: r, locale: Locale(identifier: "xx"),
                                            hasAudio: true) == .setUp)
        #expect(r.heard.isEmpty)
    }

    @Test func theRealRequestIsAlwaysOnDevice() {
        let request = AppleOnDeviceSpeech.request()
        #expect(request.requiresOnDeviceRecognition)
        #expect(!request.shouldReportPartialResults)
    }

    @Test func pushToTalkPCMBecomesA24kMonoBuffer() throws {
        let pcm = PCMChunker.littleEndian([1, -2, 300])
        let b = try #require(AppleOnDeviceSpeech.buffer(pcm))
        #expect(b.format.sampleRate == 24_000 && b.format.channelCount == 1)
        #expect(b.frameLength == 3)
        let s = try #require(b.int16ChannelData?[0])
        #expect([s[0], s[1], s[2]] == [1, -2, 300])
        #expect(AppleOnDeviceSpeech.buffer(Data()) == nil)
    }

    @Test func theLocaleIsTheVoiceLanguageElseTheMacs() {
        #expect(SpeechFallback.locale(voiceLanguage: "fr").identifier == "fr")
        #expect(SpeechFallback.locale(voiceLanguage: "") == Locale.current)
    }

    // MARK: - Through the session

    func session(_ r: OnDeviceRecognizer?) -> (ClientSession, () -> [Envelope], () -> [ErrorEvent]) {
        var cfg = SessionConfig()
        cfg.mode = .dryRun
        cfg.inputTap = false
        cfg.captureEnabled = false
        cfg.onDeviceSpeech = r
        let s = ClientSession(config: cfg, overlay: OverlayController())
        var sent: [Envelope] = []
        var errors: [ErrorEvent] = []
        s.connection.sentTap = { sent.append($0) }
        s.events.error = { errors.append($0) }
        return (s, { sent }, { errors })
    }

    func audioError(_ s: ClientSession, fallback: Bool?) {
        var data: JSONValue = ["code": .string("audio"), "message": .string("No key for OpenAI speech. See Settings.")]
        if let fallback { data = ["code": .string("audio"), "message": data["message"]!, "speech_fallback": .bool(fallback)] }
        s.handle(Envelope(type: EventType.error, ts: 0, data: data))
    }

    func talk(_ s: ClientSession) {
        s.beginTalk()
        s.sendAudio(PCMChunker.littleEndian([100, -100, 200]), seq: 1)
        s.sendAudio(PCMChunker.littleEndian([50]), seq: 2)
        s.endAudio()
    }

    func waitFor(_ done: () -> Bool) async throws {
        for _ in 0..<200 where !done() { try await Task.sleep(nanoseconds: 5_000_000) }
    }

    /// Gives a released transcription time to reach the session, for checks
    /// that something did not happen.
    func settle() async throws {
        for _ in 0..<10 {
            await Task.yield()
            try await Task.sleep(nanoseconds: 5_000_000)
        }
    }

    func appended(_ sent: [Envelope]) -> [String] {
        sent.filter { $0.type == EventType.inputTextAppend }.compactMap { $0.data["text"]?.string }
    }

    @Test func aRecordingTheBrainCouldNotTranscribeIsSentAsTextFromAppleOnDevice() async throws {
        let r = FakeRecognizer()
        let (s, sent, errors) = session(r)
        talk(s)
        audioError(s, fallback: true)
        try await waitFor { sent().contains { $0.type == EventType.inputTextAppend } }
        let text = try #require(sent().last { $0.type == EventType.inputTextAppend })
        #expect(text.data["text"]?.string == "open safari")
        #expect(text.data["spoken"]?.bool == true)  // handled as speech: a stop word stops
        #expect(r.heard == [PCMChunker.littleEndian([100, -100, 200, 50])])  // the whole recording, once
        #expect(errors().isEmpty)
        #expect(s.talkPCM.isEmpty)  // not kept after use
    }

    @Test func whenAppleCannotHearItTheBrainsMessageShows() async throws {
        let (s, sent, errors) = session(FakeRecognizer(result: .failure(OnDeviceSpeechError.nothingHeard)))
        talk(s)
        audioError(s, fallback: true)
        try await waitFor { !errors().isEmpty }
        #expect(errors().map(\.message) == ["No key for OpenAI speech. See Settings."])
        #expect(!sent().contains { $0.type == EventType.inputTextAppend })
    }

    @Test func withoutTheBrainsFlagNothingIsTranscribedHere() {
        let r = FakeRecognizer()
        let (s, sent, errors) = session(r)
        talk(s)
        audioError(s, fallback: nil)
        #expect(errors().count == 1 && r.heard.isEmpty)
        #expect(!sent().contains { $0.type == EventType.inputTextAppend })
    }

    @Test func aClientWithoutTheRecognizerKeepsNoAudio() {
        let (s, _, errors) = session(nil)
        talk(s)
        #expect(s.talkPCM.isEmpty)
        audioError(s, fallback: true)
        #expect(errors().count == 1)
    }

    @Test func eachPushToTalkStartsAFreshCopy() {
        let (s, _, _) = session(FakeRecognizer())
        talk(s)
        s.beginTalk()
        #expect(s.talkPCM.isEmpty)
        s.sendAudio(PCMChunker.littleEndian([7]), seq: 3)
        #expect(s.talkPCM == PCMChunker.littleEndian([7]))
        s.endAudio()
        s.sendAudio(PCMChunker.littleEndian([8]), seq: 4)  // after release (Live streams this way): not kept
        #expect(s.talkPCM == PCMChunker.littleEndian([7]))
    }

    // MARK: - A Stop while Apple is still transcribing (public #1812)

    /// One recording the brain could not transcribe, now with Apple.
    func transcribing(_ r: HeldRecognizer) async throws -> (ClientSession, () -> [Envelope], () -> [ErrorEvent]) {
        let (s, sent, errors) = session(r)
        talk(s)
        audioError(s, fallback: true)
        try await waitFor { r.transcribing(0) }
        try #require(r.transcribing(0))
        return (s, sent, errors)
    }

    @Test func aTranscriptThatArrivesAfterStopIsDropped() async throws {
        let r = HeldRecognizer()
        let (s, sent, errors) = try await transcribing(r)
        s.userStop()
        r.finish(0, .success("open safari"))
        try await settle()
        #expect(appended(sent()).isEmpty)
        #expect(s.stopped)  // the late text did not resume input
        #expect(errors().isEmpty)
        #expect(!s.saidOnDeviceNotice)
        #expect(s.overlay?.model.bubble == nil)
    }

    @Test func aFailureThatArrivesAfterStopShowsNoError() async throws {
        let r = HeldRecognizer()
        let (s, sent, errors) = try await transcribing(r)
        s.userStop()
        r.finish(0, .failure(OnDeviceSpeechError.nothingHeard))
        try await settle()
        #expect(appended(sent()).isEmpty)
        #expect(errors().isEmpty)
        #expect(s.overlay?.model.state == .paused)
    }

    @Test func doubleEscapeDropsTheTranscriptAndStaysStopped() async throws {
        let r = HeldRecognizer()
        let (s, sent, errors) = try await transcribing(r)
        s.userInput(.killAll)
        r.finish(0, .success("open safari"))
        try await settle()
        #expect(appended(sent()).isEmpty)
        #expect(errors().isEmpty)
        #expect(s.stopped)
        #expect(s.overlay?.model.state == .paused)
    }

    @Test func aStopWhileAskingPermissionMeansAppleNeverHearsIt() async throws {
        let r = HeldRecognizer(holdsPermission: true)
        let (s, sent, errors) = session(r)
        talk(s)
        audioError(s, fallback: true)
        try await waitFor { r.asking }
        try #require(r.asking)
        s.userStop()
        r.allow()
        try await settle()
        #expect(r.heard.isEmpty)
        #expect(appended(sent()).isEmpty)
        #expect(errors().isEmpty)
    }

    @Test func aTranscriptThatArrivesAfterCloseIsDropped() async throws {
        let r = HeldRecognizer()
        let (s, sent, errors) = try await transcribing(r)
        s.close()
        r.finish(0, .success("open safari"))
        try await settle()
        #expect(appended(sent()).isEmpty)
        #expect(errors().isEmpty)
    }

    @Test func theBrainsFailureForAStoppedRecordingIsStale() async throws {
        let r = HeldRecognizer()
        let (s, sent, errors) = session(r)
        talk(s)
        s.userStop()
        audioError(s, fallback: true)
        try await settle()
        #expect(r.heard.isEmpty)
        #expect(s.talkPCM.isEmpty)  // the copy is let go all the same
        #expect(appended(sent()).isEmpty)
        #expect(errors().isEmpty)
    }

    /// @jiangjiangshishi123's case: nothing was kept, and the brain's failure
    /// still comes after Stop. It must not show either.
    @Test func theBrainsFailureAfterStopWithNothingKeptShowsNoError() async throws {
        let r = HeldRecognizer()
        let (s, sent, errors) = session(r)
        s.userStop()
        #expect(s.talkPCM.isEmpty)
        audioError(s, fallback: true)
        try await settle()
        #expect(r.heard.isEmpty)
        #expect(appended(sent()).isEmpty)
        #expect(errors().isEmpty)
        #expect(s.overlay?.model.state == .paused)
    }

    @Test func theNextPushToTalkReplacesOneStillBeingTranscribed() async throws {
        let r = HeldRecognizer()
        let (s, sent, errors) = try await transcribing(r)
        s.beginTalk()
        r.finish(0, .success("open safari"))
        try await settle()
        #expect(appended(sent()).isEmpty)
        #expect(errors().isEmpty)
        #expect(!s.saidOnDeviceNotice)
    }

    @Test func afterStopANewRecordingSendsAndOnlyTheOldOneIsDropped() async throws {
        let r = HeldRecognizer()
        let (s, sent, errors) = try await transcribing(r)
        s.userStop()
        s.resumeInput()  // the app does this, then beginTalk, on push to talk
        talk(s)
        audioError(s, fallback: true)
        try await waitFor { r.transcribing(1) }
        r.finish(1, .success("open notes"))
        try await waitFor { !appended(sent()).isEmpty }
        r.finish(0, .success("open safari"))  // the stopped one, last
        try await settle()
        #expect(appended(sent()) == ["open notes"])
        #expect(sent().last { $0.type == EventType.inputTextAppend }?.data["spoken"]?.bool == true)
        #expect(errors().isEmpty)
    }

    @Test func theBrainsPausedDropsTheTranscript() async throws {
        let r = HeldRecognizer()
        let (s, sent, errors) = try await transcribing(r)
        s.handle(Envelope(type: EventType.labelUpdated, ts: 0, data: ["label": .string("Paused")]))
        r.finish(0, .success("open safari"))
        try await settle()
        #expect(appended(sent()).isEmpty)
        #expect(errors().isEmpty)
    }

    @Test func theRestingListeningLabelKeepsTheTranscript() async throws {
        let r = HeldRecognizer()
        let (s, sent, errors) = try await transcribing(r)
        s.handle(Envelope(type: EventType.labelUpdated, ts: 0, data: ["label": .string("Listening")]))
        r.finish(0, .success("open safari"))
        try await waitFor { !appended(sent()).isEmpty }
        #expect(appended(sent()) == ["open safari"])
        #expect(errors().isEmpty)
    }
}
