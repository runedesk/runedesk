# v1 profile fixtures

Hand-written `runedesk.json` files in the shape that RuneDesk 0.1 writes, the
old app made with Electron. Every value is invented: hosts use `.example` or
documentation address ranges, and each `vault` value is the base64 of
`inert-fixture-placeholder`, which no `safeStorage` can decrypt.

Never add a real profile, key, host inventory or log here.

| File | What it exercises |
| --- | --- |
| `empty.json` | A fresh profile with every default setting. |
| `settings-missing.json` | Partial `settings`: only `accent` and `autoLockMinutes: 0`. The rest must come from the defaults, and `0` must survive. |
| `mixed-protocols.json` | SSH, RDP and SFTP in an explicit order that matches neither creation nor last use. Custom port, inactive option blocks, saved forwards, multi-line notes, IPv6, Unicode, and session-owned vault keys for both RDP and SSH. |
| `shared-credentials.json` | One credential used by two sessions, all four credential types, a session whose `credentialId` no longer exists, a credential without a stored secret, and an orphaned vault entry. |
| `incomplete-import.json` | What the old SSH config import leaves behind: no `username`, no `sshOptions`, and no `settings` block at all. |
| `known-hosts.json` | The extra root `knownHosts` array. Fingerprints are the first 64 characters of the base64 key, exactly as v1 stores them, so they must never grant trust. |
| `duplicate-ids.json` | Two sessions sharing an ID. Must be rejected with both locations. |
| `future-schema.json` | `schemaVersion: 2`. Must be refused, not guessed at. |
| `malformed.json` | Truncated mid-string. Must be reported as damaged, never as an empty library. |
