# Security

RuneDesk holds passwords and keys and opens connections to servers, so reports about security matter most here.

**Please do not open a public issue.** Use [Report a vulnerability](https://github.com/runedesk/runedesk/security/advisories/new) instead, which only the maintainers can read. If that does not work for you, write to hello@runedesk.app.

Helpful to know: the version (Settings, About), the system, what somebody could do with it, and the steps to get there. Never send real passwords, keys or host names.

Only the latest version gets fixes. On Windows and as an AppImage, RuneDesk updates itself.

What RuneDesk protects and what it does not is in [How RuneDesk behaves, and why](docs/design.md). In short: secrets are protected by DPAPI on Windows, the Secret Service on Linux, the keychain on a Mac and on iOS, and the Keystore on Android. The lock of the app is a gate and not encryption.
