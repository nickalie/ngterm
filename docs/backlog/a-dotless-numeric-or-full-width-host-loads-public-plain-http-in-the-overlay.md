---
worth: yes
where: crates/ngterm-core/src/link_policy.rs:527
added: 2026-12-09
---
# A dotless numeric or full-width host loads public plain http in the overlay

`loads_plain_http` accepts each host that has no ASCII `.` or `:` as an unqualified name before it does the IP range
test. The WHATWG URL parser of the web engine changes some of these hosts to a public address or a dotted domain: a
decimal or hex IPv4 number (`http://1572395042/`, `http://0x5DB8D822/`), an ideographic full stop
(`http://example。com/`), or full-width digits. When links go to the overlay, a link-modifier click on such a link loads
plain http from a public host in the overlay. Upstream has the same rule, but App Transport Security of WKWebView
blocks the load there. WPE and WebView2 have no such check.

Possible fix: before the unqualified-name test, parse the host as the engine does (`url::Host::parse`). Do the IPv4 and
IPv6 range test on the result. Treat a name as unqualified only when it has no dot after IDNA mapping. Add tests for
the decimal, hex and full-width forms.

Reported in the revmux review of task #1354 (link routing to local IP ranges), round 3.
