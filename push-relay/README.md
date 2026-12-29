# ngterm push relay

A Cloudflare Worker that sends the alerts of a host to the ngterm iPhone app through Apple's push service (APNs). The
signing key for APNs cannot be in the open source of ngterm. The relay has the key, and a host has only registrations
that the relay sealed.

It is a port of the push relay of [agterm](https://github.com/umputun/agterm) (`push-relay/` at v0.47.2), under the MIT
license of agterm in [LICENSE](LICENSE). The differences are the names, the app id, and the Apple team, which is a
secret here.

**No relay runs today.** ngterm has no Apple push key and no signed iPhone app. A host sends alerts only if its build has
the address of a relay (docs/development.md, "Phone alerts").

Only the ngterm iPhone app can register. The phone shows with Apple App Attest that it runs an App Store, TestFlight or
ad-hoc build. The relay keeps no state: it seals credentials and registrations with AES-GCM under one secret.

## Routes

- `GET /challenge`: a signed challenge, valid for 5 minutes.
- `POST /attest {keyId, attestation, challenge}`: checks the App Attest attestation against Apple's pinned root. It
  returns an app credential: the attested public key, sealed, with no end date.
- `POST /register {credential, clientData, assertion}`: checks an App Attest assertion over the exact `clientData` text
  (`{"v":1,"op":"register","challenge","token","host"}`). It returns a registration for that device token and host, which
  ends 30 days after the relay gave the challenge.
- `POST /push {registration, hostName, sessionName, window, session, pane, question?, expiresIn}`: sends
  `<hostName>: <sessionName> needs you`. `410` means that the phone is gone and the host must drop the registration.

## Secrets and bindings

- `APNS_KEY`: the `.p8` key from the Apple developer account, PEM text.
- `APNS_KEY_ID`: the id of that key.
- `APPLE_TEAM`: the id of the Apple team that signs the app.
- `SEAL_KEY`: 32 random bytes, base64url. A new one ends every credential and registration.
- `PUSH_LIMIT`: the rate limit binding, 30 alerts a minute for each device token.

## Develop and deploy

```bash
npm ci --ignore-scripts
npm test
```

The tests need no secret and contact no server. Before a deploy with `cf deploy`, put the domain of the relay in
`domains` of `cloudflare.config.ts`: the `workers.dev` and preview addresses stay off.
