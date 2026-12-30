# 0112. Known limit: the update does not verify a signature of SHA256SUMS

- Status: Accepted
- Date: 2026-12-29

## Context

The in-app update downloads `SHA256SUMS` from the GitHub release and checks the package against the
hash in it. The list and the package come from the same release, and the list has no signature. The
hash finds a damaged download, not a forged one.

Whoever can change the files of a release can replace the package and the list together, or publish
a higher version: a stolen maintainer account or token, a compromised release workflow, or GitHub
itself.

- **Windows and Linux:** nothing else stops such a package. The packages are not signed. After
  Restart the Windows installer runs silently, and the new AppImage replaces the old one and starts.
- **macOS:** `bundle::check` also requires our bundle id, the announced version, our Developer ID
  signature and Gatekeeper's consent, after the download and again before the swap. A forger also
  needs our signing key.
- **The network:** every build but an `update-test` one takes only `https`, with Mozilla's root
  certificates and not those of the machine. Someone between the user and GitHub cannot swap the
  files.

## Decision

The update trusts the list as the server sends it. The owner accepted this limit on 2026-12-28.

It is not fixed now because a signature needs a key pair that the owner makes and keeps, and a
release process that protects the private key. Code that takes a signature and does not check it is
worse than none, so there is no parameter for one.

The proper fix:

1. The owner makes an Ed25519 key pair (for example with minisign) and an offline backup of it.
2. The list is signed offline before the draft release is published, or by a key in a protected
   GitHub environment. Signing offline also covers a compromised workflow.
3. The release carries the signature as a file, and the saved release keeps its address.
4. The app has the public key built in, and a second one for a change of keys. It verifies the exact
   bytes of the list before it parses them. A missing or wrong signature stops the update with an
   error of its own.
5. At least one release is signed before the app requires a signature.

`ring`, already linked through rustls, can verify Ed25519. It would still be a new direct
dependency, which the owner approves first.

## Options considered

- **Check GitHub's build attestation in the app.** The release workflow already publishes one for
  every file, the list included, and `gh attestation verify` checks it by hand. It needs no key of
  ours. It lost because the app would need a large Sigstore client, and it does not stop a
  compromised workflow.

## Consequences

- On Windows and Linux the safety of an update rests on the GitHub account and the release workflow.
- We look again when the owner has made the key, or when code signing for Windows is set up.

## Code

- `crates/toolcrab_update/src/service/mod.rs`: `sha256_of`.
- `crates/toolcrab_update/src/bundle.rs`: `check`, the extra check on macOS.
- `.github/workflows/release.yml`: writes `SHA256SUMS` and the attestation.
