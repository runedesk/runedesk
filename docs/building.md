# Building and releasing

The [README](../README.md#build-and-test) says how to build RuneDesk and run its tests. This page is about the packages and the releases. Paths are relative to [`desktop/`](../desktop).

`Cargo.lock` has the exact version of every dependency, and `rust-toolchain.toml` the version of Rust. Nothing needs CMake, NASM or Node. Comments in `Cargo.toml` say why some features are on or off.

## Building the packages

| System | Command, from `desktop/` | Needed besides Rust |
| --- | --- | --- |
| Windows, an installer and a portable archive | `packaging/windows/package.ps1` | The C++ tools of Visual Studio 2022, `cargo-about` 0.9.3, Inno Setup 6.7 |
| Linux | `RUNTIME=<file> packaging/linux/package.sh` | A C compiler, `pkg-config`, `libasound2-dev`, `libdbus-1-dev`, `cargo-about` 0.9.3, `nfpm` 2.49.2, `appimagetool` 1.9.1 and its runtime, `jq` |
| macOS, on a computer with Linux | `packaging/macos/sdk.sh <Zig> <new folder>` once, then `SDKROOT=<that folder> packaging/macos/package.sh` | `cargo-about` 0.9.3, Zig 0.16, Clang and LLVM 15, `rcodesign` 0.29, `icnsutils`, ImageMagick, `zip`, `jq` |
| Android, on a computer with Linux | `packaging/android/package.sh` | `rustup target add aarch64-linux-android x86_64-linux-android`, a JDK 17, Android's platform 36, build tools 35.0.1 and NDK in `ANDROID_HOME` and `ANDROID_NDK_HOME`, `cargo-about` 0.9.3, `zip`, `jq` |
| iPhone and iPad, on a Mac | `packaging/ios/package.sh` | `rustup target add aarch64-apple-ios aarch64-apple-ios-sim`, Xcode 16, `cargo-about` 0.9.3, `jq` |

They all end up in `packages` below Cargo's target folder.

The app for the Mac is made without Apple's SDK, because that may only be used on a Mac. Whether it asks a library of the Mac for something that is not there only shows when the app runs. [`ci.yml`](../.github/workflows/ci.yml) also builds it on a Mac, with the SDK.

The apps for phones are the same program, so there is no project for Gradle or Xcode. The one for Android has a few hundred lines of Java, for what Android only lets Java do. Neither app is signed: Android installs it after [Publishing a release](#publishing-a-release), and whoever wants it on an iPhone signs it for their own. Xcode 27 does not work yet, because a program that it builds has to start in another way than winit does.

[`packages.yml`](../.github/workflows/packages.yml) builds all of them with checked downloads, and then tries every package for Windows and Linux on a new system: it installs it, opens the window, and removes it. It also opens the app on Macs with an Apple and an Intel processor, and keeps a picture of the screen. As long as that is an experiment, it does not hold up a release. The apps for phones open on an emulator with Android 11, on one with Android 16, and in the simulator of an iPhone. A release waits for these. If GitHub has no free Mac, it cancels a job after a while, and that job has to be started again. On Windows it also checks that RuneDesk leaves alone what RuneDesk 0.1 has there. It runs for pull requests that change the packaging, by hand, and for tags that start with `v`.

The scripts called `check` in `packaging/` are only for machines and devices that nobody uses, because they install RuneDesk or open it with the data of the account.

## Publishing a release

Copies of RuneDesk only accept versions that are signed with the key of the maintainer. GitHub does not have that key, so a workflow can prepare a release but never publish one that anybody's copy would install.

1. Set the version in `Cargo.toml`, run `cargo check` so that `Cargo.lock` follows, and get that into `main`.

2. Push the tag `v<version>`. The workflow runs all tests, builds every package, tries them, and makes a draft of the release with the checksums. It stops if a test fails, if the tag and the version differ, or if a file is missing or too many.

3. Sign it. This works in Git Bash on Windows too. It needs OpenSSL 3, Java, and `apksigner.jar`, which is in the folder `lib` of Android's build tools. The script stops if a file is damaged, or if RuneDesk or Android would expect another key. It changes the app for Android, because the signature goes inside, so that has to go back up too:

   ```sh
   gh release download v<version> --repo runedesk/runedesk --dir release
   APKSIGNER=<apksigner.jar> desktop/packaging/sign.sh release <private key> <private key for Android>
   gh release upload v<version> --repo runedesk/runedesk --clobber \
       release/checksums.txt release/checksums.txt.sig release/*-android.apk
   ```

4. Write the notes in the draft, look at it, and publish it. A version without `checksums.txt.sig` is not even announced:

   ```sh
   gh release edit v<version> --repo runedesk/runedesk --draft=false --latest
   ```

   A preview has a `-` in its version and gets `--prerelease` instead of `--latest`. Only other previews then find it.

People get a published version by itself, so a fix is always a new version and never a changed one.

### The keys

- **Whoever has the first one can put any program on every computer that runs RuneDesk.** So it is in no repository, and in no secret of a workflow.
- **If it is lost, no copy out there can update itself any more.**
- The one for Android is just as private. Android takes a new version only from whoever signed the one before. **If that key is lost, everyone has to remove the app first, and their sessions with it.**

The first one was made like this. The second command prints the public half, which is `PUBLISHER_KEY` in `src/updates.rs`:

```sh
openssl genpkey -algorithm ed25519 -out key.pem
openssl pkey -in key.pem -pubout -outform DER | tail -c 32 | od -An -tx1 | tr -d ' \n'
```

And the one for Android like this. The certificate is its public half, and stays in the repository:

```sh
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:4096 |
    openssl pkcs8 -topk8 -nocrypt -outform DER -out android.pk8
openssl req -new -x509 -key android.pk8 -subj /CN=RuneDesk -days 36500 \
    -out packaging/android/certificate.pem
```

A fork needs keys of its own, its own repository in `src/updates.rs`, and another name than `app.runedesk.mobile` for its apps. Otherwise its copies would update to the versions from here.

## Licences of the dependencies

`cargo-about` collects the notices in `THIRD-PARTY.txt`, which is in every package. It stops the build if a dependency has a licence that is not in `packaging/about.toml`. RuneDesk is under the Apache License 2.0, so a licence that would put terms of its own on all of RuneDesk, such as the GPL, cannot go in there.
