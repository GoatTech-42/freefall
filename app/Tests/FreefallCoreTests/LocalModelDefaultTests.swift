import Foundation
import Testing
@testable import FreefallCore

/// X, 16 Dec: "overhyped, lots of options but not working very well". Picking
/// Local gave a 7B Qwen2.5-VL that clicks in pixels, while the README already
/// recommends the smaller Qwen3-VL 4B (0-1000 grid, mapped by the brain), and
/// onboarding only said "pull the model once" without naming it.
@Suite struct LocalModelDefaultTests {
    @Test func localDefaultsToTheModelTheReadmeRecommends() {
        #expect(BrainLaunch.provider(named: "Local").defaultModel == "qwen3-vl:4b-instruct")
        #expect(BrainLaunch.spec(provider: "Local", model: "") == "ollama:qwen3-vl:4b-instruct")
        #expect(BrainLaunch.spec(provider: "Local", model: "llava") == "ollama:llava", "a chosen model still wins")
    }

    @Test func onboardingNamesTheExactPullCommand() {
        let empty = BrainLaunch.localPullHint(model: "")
        #expect(empty.contains("ollama pull qwen3-vl:4b-instruct once in Terminal (a 3.3 GB download)"))
        #expect(empty.contains("Freefall never downloads it for you."))
        #expect(BrainLaunch.localPullHint(model: "qwen3-vl:4b-instruct") == empty)
        let other = BrainLaunch.localPullHint(model: " llava:13b ")
        #expect(other.contains("ollama pull llava:13b once in Terminal."))
        #expect(!other.contains("GB"), "the size is known only for the default")
        #expect(other.hasPrefix("Ollama on this Mac. No key, no cloud."))
    }

    /// A cloud tag runs on Ollama's servers: the hint never says "no cloud".
    @Test func aCloudTagIsNotCalledLocal() {
        for model in ["qwen3-vl:235b-cloud", "gemma4:cloud", " Qwen3-VL:CLOUD "] {
            let hint = BrainLaunch.localPullHint(model: model)
            #expect(!hint.contains("No key, no cloud"), "\(model)")
            #expect(!hint.contains("on this Mac."), "\(model)")
            #expect(hint.contains("Ollama's servers"), "\(model)")
            #expect(hint.contains("ollama pull \(model.trimmingCharacters(in: .whitespaces)) once in Terminal"), "\(model)")
            #expect(!hint.contains("GB"), "\(model)")
        }
    }
}
