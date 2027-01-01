import Foundation
import NgtermCore
import NgtermCoreFakes
import NgtermDesign
import Testing
import WebKit

@testable import NgtermFeatures

/// What Retry asks for again, with the calls of WebKit made here: a test cannot load a web site, and only some versions
/// of WebKit tell the two loads of a step to what a form brought.
@MainActor
@Suite("what Retry asks for, from the calls of WebKit")
internal struct PageRetryTests {
    private static let ground: RGB = "#1b2226"
    private static let page = "https://docs.example/"
    private static let result = "https://docs.example/result"

    private let web = WKWebView()
    private let loads = PageLoads(setup: fakePageSetup(), background: Self.ground)

    private static func request(_ address: String, isForm: Bool = false) throws -> URLRequest {
        var made = URLRequest(url: try #require(URL(string: address)))
        made.httpMethod = isForm ? "POST" : "GET"
        return made
    }

    private func begin(_ request: URLRequest, by type: WKNavigationType) {
        loads.allows(request, by: type, in: web)
        loads.starts(nil, in: web)
    }

    // a document of `request` comes and shows
    private func show(_ request: URLRequest, by type: WKNavigationType = .other, as mime: String = "text/html") throws {
        begin(request, by: type)
        let url = try #require(request.url)
        let response = URLResponse(url: url, mimeType: mime, expectedContentLength: 0, textEncodingName: nil)
        loads.comes(response, in: web)
        loads.commits(nil, in: web)
    }

    private func refuse(
        _ request: URLRequest,
        by type: WKNavigationType,
        _ report: PageReport = .failed(reason: FakeMobileCore.noSuchFile)
    ) {
        begin(request, by: type)
        loads.fails(nil, report, in: web)
    }

    @Test("a step to what a form brought is the same step when WebKit asks again to send the form")
    internal func stepToForm() throws {
        let form = try Self.request(Self.result, isForm: true)
        try show(Self.request(Self.page))
        refuse(form, by: .backForward, .cancelled)
        #expect(loads.refused == nil)
        refuse(form, by: .formResubmitted)
        #expect(loads.refused?.url == form.url)
        #expect(loads.refused?.isStep == true)
    }

    @Test("a reload of what a form brought stays with the core, after a step there too")
    internal func reloadOfForm() throws {
        let form = try Self.request(Self.result, isForm: true)
        try show(form, by: .formSubmitted)
        refuse(form, by: .formResubmitted)
        #expect(loads.refused == nil)
        try show(form, by: .backForward)
        refuse(form, by: .formResubmitted)
        #expect(loads.refused == nil)
        refuse(form, by: .backForward)
        #expect(loads.refused?.isStep == true)
        refuse(form, by: .formResubmitted)
        #expect(loads.refused == nil)
    }

    @Test(
        "a link refused in a PDF file is asked for again, but not in one from the core, whose address answers once",
        arguments: [("https://docs.example/guide.pdf", true), ("ngterm-page://page-1/pdf/1", false)]
    )
    internal func linkInPdf(address: String, isAskedAgain: Bool) throws {
        let pdf = try Self.request(address)
        loads.opens(try #require(pdf.url))
        try show(pdf, as: "application/pdf")
        refuse(try Self.request(Self.page), by: .linkActivated)
        #expect((loads.refused != nil) == isAskedAgain)
    }
}
