# Changelog for `@opentf/esrun-smtp`

All notable changes to **`@opentf/esrun-smtp`**, the SMTP client for ES Runtime,
are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

This package is versioned **separately from `esrun`**: it is an ordinary npm
package written entirely in JavaScript over `runtime:net`. See the root
[CHANGELOG.md](../../CHANGELOG.md) for the runtime itself.

## [Unreleased]

## [0.3.0] - 2026-12-31

### Added

- **Calendar invitations.** `calendar` takes an iCalendar invitation, update or
  cancellation, which mail clients show with buttons to answer.
- **One-click unsubscribe.** `unsubscribe: { url, email }` writes
  `List-Unsubscribe` and `List-Unsubscribe-Post`, which Gmail and Yahoo require of
  bulk senders.
- **Conversations.** `inReplyTo` and `references` keep a message with the ones it
  answers.
- **Cancelling.** `send()` and `sendRaw()` take `{ signal }`, an `AbortSignal`.
- **A sending rate.** `maxRecipientsPerSecond` spaces messages out over every
  session, for providers that refuse mail above a rate.
- **`accessToken` can be a function** that returns a current token, async or not.
  It is called at each login, so a transport outlives its OAuth tokens. If the
  server refuses a token, the function is called once more with that token as
  `refused`, and a different one is tried.
- **An empty envelope `from` sends as the null sender, `<>`,** for bounces and
  automatic replies.

### Changed

- **Large attachments need far less memory.** They are encoded, signed and sent in
  blocks, so a send needs about the size of its attachments instead of many times
  that.
- **`ERR_SMTP_UNCONFIRMED` is a new error code.** The whole message was sent, and
  the connection was lost or timed out before the server confirmed it. A timeout
  there was `ERR_SMTP_TIMEOUT` before.
- **A string holding several addresses is refused.** `"a@x.com,b@y.com"` went to
  the server as one address, and `"A <a@x.com>, B <b@y.com>"` was sent to B only.
  Pass an array.

### Fixed

- **A message could be delivered twice.** When a reused connection was lost after
  the message was sent and before it was confirmed, it was sent again.
- **`send()` could wait forever** on a server that accepted the connection and
  never answered the TLS handshake, or stopped reading. `timeout` covers both.
- **A send failed after the server restarted** if more than one session was
  pooled, or if the session had only been used by `verify()`. A `421` from a
  server closing an idle session was reported as a refused sender.
- **`envelope` addresses are sent as bare addresses with ASCII domains.**
  `"Ada <ada@example.com>"` was written into `MAIL FROM` as it was.
- **Escaped quotes in a display name** were escaped a second time.
- **A server's reply is limited to 64 KiB.** One that never ended was kept in
  memory until the timeout.

## [0.2.2] - 2026-10-01

_Dependency updates._

## [0.2.1] - 2026-10-01

_Dependency updates._

## [0.2.0] - 2026-09-29

### Added

- **DKIM signing** (DECISIONS D136, amended). `createTransport({ dkim })` signs
  every message, raw ones included, with `rsa-sha256` or `ed25519-sha256`
  (RFC 8463), chosen by the key: a PKCS#8 or PKCS#1 PEM, or a `CryptoKey`.
  `relaxed/relaxed`, the whole body, and the identity headers oversigned; a list
  of signers adds one signature each. A key that cannot sign fails with the new
  `ERR_SMTP_DKIM` before anything is sent, or at `verify()`. Checked against
  RFC 8463's published signatures byte for byte, and on the message Mailpit
  stored.

## [0.1.2] - 2026-09-28

_Dependency updates._

## [0.1.1] - 2026-09-25

### Added

- **The SMTP client** (DECISIONS D136). `createTransport()` connects with
  implicit TLS or a required `STARTTLS`, certificates always verified and a
  private authority added with `ca`; logs in with PLAIN, LOGIN or XOAUTH2, and
  refuses to do so over plaintext unless `allowPlaintextAuth` says otherwise.
  `send()` builds an RFC 5322 message — text and HTML, attachments, inline
  images, encoded-word headers, RFC 2231 filenames, always 7-bit — and sends it
  with `PIPELINING`, `SIZE`, `8BITMIME` and `SMTPUTF8` where the server offers
  them. `sendRaw()` sends a message built elsewhere. Sessions are pooled, a
  dropped one is replaced, and every error carries a code and whether a retry
  can help. Verified against a scriptable server and against Mailpit with a
  private certificate authority.
