# Code signing policy

This policy says how Toolcrab's release files are built, signed and checked. It covers the
files on the [releases page](https://github.com/toolcrab/toolcrab/releases) only.

## Today

From 0.1.3, the macOS app is signed with a Developer ID and notarised by
Apple. Release 0.1.2 and earlier are ad-hoc signed and not notarised.

| Platform | File | Signature | What you see the first time |
| --- | --- | --- | --- |
| macOS | `.dmg` disk image with the app (from 0.1.4) | The image and the app inside: Developer ID Application: Oleksandr Kever (8S7Z2T53LB), notarised, ticket stapled; the app with the hardened runtime | Nothing: the image and the app open with a double click. |
| macOS | `.zip` with the app (what the in-app update downloads) | The app: as in the `.dmg` | Nothing. |
| Windows | Installer `.exe` | None | SmartScreen warns about an unknown publisher. Choose More info, then Run anyway. |
| Linux | `.deb`, AppImage | None | Nothing. |

What protects the release files today:

- The release workflow (`.github/workflows/release.yml`) builds every file on GitHub Actions
  from a pushed `v*` tag. No file is built on a personal computer.
- Each release has a `SHA256SUMS` file with the SHA-256 of every file.
- Each file has a GitHub build provenance attestation. It names the workflow and the commit
  that built the file.
- `v*` tags cannot be moved or deleted.
- `main` takes changes only through a pull request with green checks.
- The in-app update checks the downloaded file against `SHA256SUMS` before it installs it.
  On macOS it updates from the `.zip`, not the `.dmg`, and also checks that the new app has our
  bundle id, the offered version, a valid Developer ID signature of team 8S7Z2T53LB and
  Gatekeeper's approval as notarised.

## macOS signing

The Developer ID certificate and the App Store Connect API key used for notarisation are kept
only as GitHub Actions secrets of the repository. The release workflow's macOS job reads them
only when it runs in the repository's `signing` environment, which only `main` and `v*` tags can
use. It imports them into a keychain of that run, which it deletes at the end. Pull requests
build the app and the disk image unsigned and never read the secrets.
`packaging/macos/build.sh` signs the app (through `scripts/bundle.sh`), notarises and staples
it, packs it into the `.zip` and the `.dmg`, then signs, notarises and staples the `.dmg`; the
app's only entitlement is the microphone (`packaging/macos/Toolcrab.entitlements`).

To check a downloaded disk image:

```sh
codesign -dv --verbose=2 Toolcrab-*.dmg    # Authority=Developer ID Application: Oleksandr Kever (8S7Z2T53LB)
spctl -a -t open --context context:primary-signature -vv Toolcrab-*.dmg   # accepted, source=Notarized Developer ID
xcrun stapler validate Toolcrab-*.dmg      # The validate action worked!
```

To check the app, open the image (or unzip the `.zip`) and run:

```sh
codesign -dv --verbose=2 Toolcrab.app      # Authority=Developer ID Application: Oleksandr Kever (8S7Z2T53LB)
spctl -a -vv Toolcrab.app                  # accepted, source=Notarized Developer ID
xcrun stapler validate Toolcrab.app        # The validate action worked!
```

## What gets signed

Only files that the release workflow builds from this repository's source code. The project
never signs files built elsewhere or software from other projects. Release files may contain
unsigned libraries from other open-source projects.

## Team roles

The project has one maintainer, the owner of the GitHub organization, who holds all roles.

| Role | Who | Duty |
| --- | --- | --- |
| Committers and reviewers | [Contributors](https://github.com/toolcrab/toolcrab/graphs/contributors) | Change the code through pull requests. The maintainer reviews every pull request from others. |
| Approvers | [Organization owners](https://github.com/orgs/toolcrab/people?query=role%3Aowner) | Approve each release, and each signing request once signing is active. |

Every team member must use multi-factor authentication for GitHub, and for SignPath once
signing is active.

## Privacy

Toolcrab sends no telemetry and no usage or crash data. It connects to the network only for:

| What | Where | When |
| --- | --- | --- |
| Update check | `api.github.com`, then GitHub's release downloads | On a timer (turn off with `check = false` under `[update]`) and when you ask. |
| Speech, text and voice models | `huggingface.co` | Only when you start a download. |
| Homebrew updates (macOS, Linux) | Homebrew's own servers, through `brew` | When the Homebrew tool checks. |

These services have their own privacy policies:
[GitHub](https://docs.github.com/site-policy/privacy-policies/github-general-privacy-statement),
[Hugging Face](https://huggingface.co/privacy) and [Homebrew](https://docs.brew.sh/Analytics).
The system monitor reads Ollama and LM Studio on this computer only (`localhost`).
An error report stays on this computer; it leaves only when you submit the prefilled GitHub
issue page.

## How to verify a download

Download `SHA256SUMS` from the same release, next to the file. Then run:

| System | Command |
| --- | --- |
| macOS | `shasum -a 256 -c --ignore-missing SHA256SUMS` |
| Linux | `sha256sum -c --ignore-missing SHA256SUMS` |
| Windows (PowerShell) | `Get-FileHash <file> -Algorithm SHA256`, then compare it with the line in `SHA256SUMS` |

To check that GitHub Actions built the file from this repository, install the
[GitHub CLI](https://cli.github.com) and run `gh attestation verify <file> -R toolcrab/toolcrab`.

## Planned

- Windows: signing through the [SignPath Foundation](https://signpath.org) free programme for
  open-source projects. Once it is active, this applies to the Windows files:
  Free code signing provided by [SignPath.io](https://signpath.io), certificate by
  [SignPath Foundation](https://signpath.org).
- Updates: a project signature over `SHA256SUMS`, checked by the in-app update.
