import Foundation
import Testing
@testable import FreefallApp
@testable import FreefallClient
@testable import FreefallCore

/// Settings > Brain points at another computer. The screen, voice and app text
/// go to that computer, so the app names it and asks first, and never says
/// that they stay on this Mac, even when the model runs there too.
@MainActor
struct RemoteBrainDisclosureTests {
    private let remote = "wss://gpu-box.lan:8765/v1/session"
    private let name = "the brain at gpu-box.lan"

    /// A local model, with consent given while the brain was on this Mac.
    private func app() -> AppState {
        let s = onboardingState()
        s.provider = "Local"
        s.model = "qwen2.5vl:7b"
        s.brainURL = Freefall.defaultBrainURL
        s.ensureBrain = { _, _ in }  // no real brain
        s.consent = Disclosure.Consent(accepted: Set(s.recipients(includeLive: false)))
        return s
    }

    @Test func aLocalModelOnARemoteBrainDoesNotStayOnThisMac() {
        let s = app()
        #expect(s.recipients(includeLive: false).isEmpty && s.menuBarTitle == "Stays on this Mac")

        s.brainURL = remote

        #expect(s.recipients(includeLive: false) == [name])
        #expect(s.menuBarTitle == "Shared with \(name) when you ask")
        #expect(!s.sendingText.contains("stay on this Mac"))
        #expect(s.disclosureText.contains("sends screenshots to \(name) so it can work across apps"))
        #expect(!s.disclosureText.contains("on this Mac only"))
        // Settings already said so (`remoteBrainNote`); now the rest of the app agrees.
        #expect(s.remoteBrainNote == "Your screen frames go to another machine (gpu-box.lan:8765).")
        #expect(s.notesRecipient == name)
        #expect(OnboardingView(state: s, flow: .walked(to: .agent)).dataLine("Local") == "Data goes to \(name)")
    }

    @Test func aNewRemoteBrainIsAskedAboutBeforeAnySessionOpens() {
        let s = app()
        var asked = 0
        s.showDisclosure = { asked += 1 }
        #expect(s.disclosureAccepted)

        s.brainURL = remote
        s.connect()

        #expect(asked == 1 && s.needsDisclosure)
        #expect(s.session == nil && s.status == .off)
        s.consent.accept(s.shownRecipients)
        #expect(s.disclosureAccepted)
        s.brainURL = "wss://other-box.lan:8765/v1/session"  // another computer is another question
        #expect(!s.disclosureAccepted)
    }

    /// Plain ws:// to a network host is refused until the user allows it
    /// (public BrainURLPolicyTests): nothing goes there, so it is not named.
    /// Allowing it asks before the first session.
    @Test func anAddressTheAppRefusesIsNamedOnceItIsAllowed() {
        let s = app()
        s.brainURL = "ws://gpu-box.local:8765/v1/session"
        #expect(s.recipients(includeLive: false).isEmpty)
        s.allowedLANBrainHost = "gpu-box.local"
        #expect(s.recipients(includeLive: false) == ["the brain at gpu-box.local"])
        #expect(!s.disclosureAccepted)
    }

    /// The model's company was accepted while the brain ran here. The other
    /// computer gets the screen too, so it is asked about as well.
    @Test func aHostedModelOnARemoteBrainIsAskedAboutToo() {
        let s = app()
        s.provider = "OpenAI"
        s.model = "gpt-6-luna"
        s.consent = Disclosure.Consent(accepted: ["OpenAI"])
        #expect(s.disclosureAccepted)
        var asked = 0
        s.showDisclosure = { asked += 1 }

        s.brainURL = remote
        s.connect()

        #expect(asked == 1 && s.session == nil)
        #expect(s.disclosureNewLine == "New since you last agreed: \(name).")
        #expect(s.menuBarTitle == "Shared with OpenAI and \(name) when you ask")
    }

    /// One question, not two: a brain that keeps the screen on its own
    /// computer adds nobody once that computer is accepted.
    @Test func acceptingTheRemoteBrainIsEnough() {
        let s = app()
        s.brainURL = remote
        s.consent.accept([name])
        var asked = 0
        s.showDisclosure = { asked += 1 }
        var config = SessionConfig()
        config.brainURL = URL(string: remote)!
        let session = ClientSession(config: config)
        s.session = session
        s.wire(session)
        var created = SessionCreated(session: "s-far", provider: "ollama:qwen2.5vl:7b", decider: "local", stt: "off")
        created.screen_local = true
        session.events.connected(created)
        #expect(asked == 0 && s.status == .connected && s.session === session)
        #expect(s.recipients(includeLive: false) == [name])

        // One that sends the screen on from there names that too, and asks.
        created.screen_local = false
        session.events.connected(created)
        #expect(asked == 1 && s.session == nil)
    }

    /// `voice_local` is about the brain's own computer.
    @Test func aRemoteBrainsLocalVoiceIsNotThisMacs() {
        let s = app()
        s.brainURL = remote
        s.consent.accept([name])
        var config = SessionConfig()
        config.brainURL = URL(string: remote)!
        let session = ClientSession(config: config)
        s.session = session
        s.wire(session)
        var created = SessionCreated(session: "s-far", provider: "ollama:qwen2.5vl:7b", decider: "local", voice_local: true)
        created.screen_local = true  // on its own computer
        session.events.connected(created)

        #expect(s.status == .connected && s.voiceStaysLocal)  // the brain still refuses Live
        #expect(!s.disclosureText.contains("Your voice stays on this Mac"))
        #expect(!s.sendingText.contains("stays on this Mac"))
        #expect(s.sendingText.contains("your whole screen, voice and app text"))
    }

    /// The brain's `screen_local` is now passed on as it is, also for a brain
    /// on another computer (it used to be forced false there). That word is
    /// about the brain's own computer, so whatever it says, with a remote
    /// brain nothing reads as staying on this Mac and the indicator never
    /// names the voice alone.
    @Test func aRemoteBrainsWordNeverMakesAnythingStayOnThisMac() {
        for capture in [CaptureMode.screen, .app] {
            for provider in ["Local", "OpenAI"] {
                for screenLocal in [true, false, nil] as [Bool?] {
                    for voiceLocal in [true, false] {
                        for stt in ["off", "openai:whisper-1", "local"] {
                            for active in [false, true] {
                                let label = "\(capture) \(provider) screen_local=\(String(describing: screenLocal)) voice_local=\(voiceLocal) stt=\(stt) active=\(active)"
                                let s = app()
                                s.consent.accept(["OpenAI", name, "the Ollama server set in the brain's config"])  // all the brain reports below, so the session stays open
                                s.provider = provider
                                s.model = provider == "Local" ? "qwen2.5vl:7b" : "gpt-6-luna"
                                s.captureMode = capture
                                if capture == .app { s.privateApp = "Safari" }
                                s.brainURL = remote
                                s.consent.accept(s.shownRecipients)
                                var config = SessionConfig()
                                config.brainURL = URL(string: remote)!
                                let session = ClientSession(config: config)
                                s.session = session
                                s.wire(session)
                                var created = SessionCreated(session: "s-far", provider: provider == "Local" ? "ollama:qwen2.5vl:7b" : "openai:gpt-6-luna",
                                                             decider: "local", stt: stt, voice_local: voiceLocal)
                                created.screen_local = screenLocal
                                session.events.connected(created)
                                #expect(s.session === session, "\(label)")
                                s.label = active ? .working : .idle

                                #expect(s.remoteBrain == name, "\(label)")
                                #expect(s.recipients(includeLive: false).contains(name), "\(label)")
                                #expect(!s.onlyVoiceLeaves, "\(label)")
                                #expect(!s.voiceStaysOnThisMac, "\(label)")
                                for text in [s.disclosureText, s.sendingText, s.menuBarTitle,
                                             OnboardingView(state: s, flow: .walked(to: .agent)).dataLine(provider)] {
                                    #expect(!text.contains("on this Mac only"), "\(label): \(text)")
                                    #expect(!text.contains("stay on this Mac"), "\(label): \(text)")
                                    #expect(!text.contains("stays on this Mac"), "\(label): \(text)")
                                    #expect(!text.contains("Stays on this Mac"), "\(label): \(text)")
                                    #expect(!text.hasPrefix("Voice"), "\(label): \(text)")
                                }
                                s.session?.close()
                            }
                        }
                    }
                }
            }
        }
    }

    /// An address typed in Settings changes nothing about the open session.
    @Test func theOpenSessionsBrainIsNamedUntilTheNextConnect() {
        let s = app()
        s.session = ClientSession(config: SessionConfig())  // a brain on this Mac
        s.status = .connected
        s.brainURL = remote
        #expect(s.recipients(includeLive: false).isEmpty)
        s.connect()
        #expect(s.needsDisclosure && s.recipients(includeLive: false) == [name])
    }

    @Test func notesGoThroughTheRemoteBrainToTheModelsCompany() {
        let s = app()
        s.provider = "OpenAI"
        s.model = "gpt-6-luna"
        #expect(s.notesRecipient == "OpenAI")
        s.brainURL = remote
        #expect(s.notesRecipient == "OpenAI and \(name)")
    }
}
