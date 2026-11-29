# Security policy

## Supported versions

Toolcrab is early (0.x). Only the latest release gets security fixes. Before you report,
please check that the problem is still there in the latest release.

How release files are built, signed and verified: [Code signing policy](CODE_SIGNING.md).

## Reporting a vulnerability

Please do not report a vulnerability in a public issue, pull request or discussion.

Report it privately through GitHub: open the repository's **Security** tab and choose
**Report a vulnerability**. Only you and the maintainers can see the report.

Please include:

- what the problem is and what an attacker could do with it;
- the Toolcrab version (`toolcrab --version`) and your operating system and its version;
- the steps to reproduce it, and a proof of concept if you have one;
- the output of `toolcrab doctor` if it helps (it holds no personal data).

## What to expect

This is a small project, so answers are best effort, with no fixed time. You will get a
reply in the report, and we will tell you when a fix is ready. Once a fixed release is out,
the report is published as a security advisory, with credit to you if you want it.
