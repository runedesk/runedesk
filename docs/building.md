# Building and releasing

The [README](../README.md#build-and-test) says how to build RuneDesk and run its tests. This page is about the packages and the releases. Paths are relative to [`desktop/`](../desktop).

`Cargo.lock` has the exact version of every dependency, and `rust-toolchain.toml` the version of Rust. Nothing needs CMake, NASM or Node. Comments in `Cargo.toml` say why some features are on or off.

## Building the packages

| System | Command, from `desktop/` | Needed besides Rust |
| --- | --- | --- |
| Windows, an installer and a portable archive | `packaging/windows/package.ps1` | The C++ tools of Visual Studio 2022, `cargo-about` 0.9.3, Inno Setup 6.7 |
| Linux | `RUNTIME=<file> packaging/linux/package.sh` | A C compiler, `pkg-config`, `libasound2-dev`, `libdbus-1-dev`, `cargo-about` 0.9.3, `nfpm` 2.49.2, `appimagetool` 1.9.1 and its runtime, `jq` |
| macOS, on a computer with Linux | `packaging/macos/sdk.sh <Zig> <new folder>` once, then `SDKROOT=<that folder> packaging/macos/package.sh` | `cargo-about` 0.9.3, Zig 0.16, Clang and LLVM 15, `rcodesign` 0.29, `icnsutils`, ImageMagick, `zip`, `jq` |

They all end up in `packages` below Cargo's target folder.

The app for the Mac is made without Apple's SDK, because that may only be used on a Mac. Whether it asks a library of the Mac for something that is not there only shows when the app runs. [`ci.yml`](../.github/workflows/ci.yml) also builds it on a Mac, with the SDK.

[`packages.yml`](../.github/workflows/packages.yml) builds all of them with checked downloads, and then tries every package for Windows and Linux on a new system: it installs it, opens the window, and removes it. It also opens the app on Macs with an Apple and an Intel processor, and keeps a picture of the screen. As long as that is an experiment, it does not hold up a release. On Windows it also installs and removes RuneDesk 0.1.24, to see that neither one touches the other. It runs for pull requests that change the packaging, by hand, and for tags that start with `v`.

`packaging/windows/check.ps1`, `packaging/linux/check.sh` and `packaging/macos/check.sh` are only for machines that nobody uses, because they install RuneDesk or open it with the data of the account.

## Publishing a release

Copies of RuneDesk only accept versions that are signed with the key of the maintainer. GitHub does not have that key, so a workflow can prepare a release but never publish one that anybody's copy would install.

1. Set the version in `Cargo.toml`, run `cargo check` so that `Cargo.lock` follows, and get that into `main`.

2. Push the tag `v<version>`. The workflow runs all tests, builds every package, tries them, and makes a draft of the release with the checksums. It stops if a test fails, if the tag and the version differ, or if a file is missing or too many.

3. Sign it. This works in Git Bash on Windows too, and needs OpenSSL 3. The script stops if a file is damaged, or if RuneDesk trusts another key:

   ```sh
   gh release download v<version> --repo runedesk/runedesk --dir release
   desktop/packaging/sign.sh release <private key>
   gh release upload v<version> --repo runedesk/runedesk release/checksums.txt.sig
   ```

4. Write the notes in the draft, look at it, and publish it. A version without `checksums.txt.sig` is not even announced:

   ```sh
   gh release edit v<version> --repo runedesk/runedesk --draft=false --latest
   ```

   A preview has a `-` in its version and gets `--prerelease` instead of `--latest`. Only other previews then find it.

People get a published version by itself, so a fix is always a new version and never a changed one.

### The key

- **Whoever has it can put any program on every computer that runs RuneDesk.** So it is in no repository, and in no secret of a workflow.
- **If it is lost, no copy out there can update itself any more.**

It was made like this. The second command prints the public half, which is `PUBLISHER_KEY` in `src/updates.rs`:

```sh
openssl genpkey -algorithm ed25519 -out key.pem
openssl pkey -in key.pem -pubout -outform DER | tail -c 32 | od -An -tx1 | tr -d ' \n'
```

A fork needs a key of its own, and its own repository in `src/updates.rs`. Otherwise its copies would update to the versions from here.

## Licences of the dependencies

`cargo-about` collects the notices in `THIRD-PARTY.txt`, which is in every package. It stops the build if a dependency has a licence that is not in `packaging/about.toml`. RuneDesk is under the Apache License 2.0, so a licence that would put terms of its own on all of RuneDesk, such as the GPL, cannot go in there.
