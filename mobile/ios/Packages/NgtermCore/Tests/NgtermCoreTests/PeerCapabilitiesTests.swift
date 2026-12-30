import NgtermCore
import Testing

/// What each app offers, as the linked core says (peer.rs's `peer_capabilities`).
@Suite("what a machine's app offers")
internal struct PeerCapabilitiesTests {
    @Test("agterm offers renames and page companions but no chat view or clipboard bridge, and says so in one sentence")
    internal func agterm() {
        let offers = peerCapabilities(peer: .agterm)
        #expect(!offers.agentChat && !offers.clipboardBridge && offers.followsRenames && offers.pageCompanions)
        let note =
            "Attached from agterm: the agent chat view and Kitty clipboard paste are not available"
        #expect(offers.note == note)
    }

    @Test("ngterm offers everything, with nothing to say; a session that doesn't say is ngterm's")
    internal func ngterm() {
        let offers = peerCapabilities(peer: .ngterm)
        #expect(offers.agentChat && offers.clipboardBridge && offers.followsRenames && offers.pageCompanions)
        #expect(offers.note == nil)
        #expect(peerCapabilities(peer: nil) == offers)
    }
}
