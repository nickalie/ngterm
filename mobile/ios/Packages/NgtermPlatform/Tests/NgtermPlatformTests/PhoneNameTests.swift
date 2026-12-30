import NgtermPlatform
import Testing

/// The name a machine lists this device under, as the machine keeps it (ngterm-core's phones/lines.rs).
@Suite("the device's name on a machine")
internal struct PhoneNameTests {
    @Test("spaces, quotes, controls and invisible characters go, and a long name is cut")
    internal func clean() {
        #expect(PhoneName.clean(" My\tiPhone\n") == "MyiPhone")
        #expect(PhoneName.clean("a\"b'c`d\u{2018}e\u{2019}f\u{201C}g\u{201D}h") == "abcdefgh")
        #expect(PhoneName.clean("a\u{0007}b\u{200B}c\u{00AD}d") == "abcd")
        #expect(PhoneName.clean("Émile-12.x_y") == "Émile-12.x_y")
        #expect(PhoneName.clean(String(repeating: "x", count: 65)) == String(repeating: "x", count: 64))
    }

    @Test("a model makes a name of its letters and digits, and none makes the fallback")
    internal func ofModel() {
        #expect(PhoneName.ofModel("iPhone") == "iPhone")
        #expect(PhoneName.ofModel(" iPad (A16)!") == "iPad-A16")
        #expect(PhoneName.ofModel("\u{7535}\u{8bdd}") == PhoneName.fallback)
        #expect(PhoneName.ofModel("") == PhoneName.fallback)
    }
}
