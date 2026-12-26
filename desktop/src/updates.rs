//! New versions: finding one, downloading it and putting it in the place of this one.
//!
//! RuneDesk only installs and announces what the maintainer signed. Where it cannot replace
//! itself, it says what someone has to do.

use std::fmt::{self, Display};

use fastframe_update::{
    Launch, PackageManager, Prereleases, Release, ReqwestTransport, Source, Unsupported,
    UpdateConfig, Updater,
};

use crate::identity;

/// The public half of the key that signs releases, in hexadecimal. A copy with another one
/// accepts none of the maintainer's versions, so it never changes.
const PUBLISHER_KEY: &str = "01f0a639c2ff2c92fa80080089192e4f0e4c120955b917e60c54a5c8e49d3f3f";

pub const CONFIG: UpdateConfig = UpdateConfig {
    legacy_names: &[identity::PREVIEW_NAME],
    publisher_key: Some(PUBLISHER_KEY),
    prereleases: Prereleases::WhenRunningPrerelease,
    ..UpdateConfig::new(
        // In exactly these letters, because the updater compares them with what GitHub says.
        "runedesk/runedesk",
        identity::PRODUCT,
        identity::NAME,
        identity::VERSION,
    )
};

/// Where people find every version.
pub fn page() -> String {
    format!("https://github.com/{}/releases", CONFIG.repository)
}

/// A version that is newer than this one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    pub version: String,
    pub way: Way,
}

impl Update {
    /// Where people find this version.
    pub fn page(&self) -> String {
        format!("{}/tag/v{}", page(), self.version)
    }
}

/// How a new version gets to where this copy is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Way {
    /// RuneDesk can install it.
    Here,
    /// Someone has to do what this says.
    ByHand(String),
}

/// Something to do for an update, once and away from the window, because it can take long.
pub struct Job(Box<dyn FnOnce() -> Result<(), String> + Send>);

impl Job {
    pub fn new(work: impl FnOnce() -> Result<(), String> + Send + 'static) -> Self {
        Self(Box::new(work))
    }

    pub fn run(self) -> Result<(), String> {
        (self.0)()
    }
}

impl fmt::Debug for Job {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Job")
    }
}

/// Finds and downloads new versions. Every call waits for the network.
pub trait Updates: Send + Sync {
    /// The newest version, or `None` if this is it.
    fn look(&self) -> Result<Option<Update>, String>;

    /// Downloads a version, checks who made it, and says how many percent are here. The
    /// job then installs it as soon as this program has ended, and starts it.
    fn download(&self, version: &str, progress: &dyn Fn(u8)) -> Result<Job, String>;
}

/// The releases that a maintainer publishes.
pub struct Releases {
    config: UpdateConfig,
    source: Source,
}

impl Releases {
    pub fn published() -> Self {
        Self::new(CONFIG, Source::github())
    }

    /// For rehearsals, which have a key and a source of their own.
    pub fn new(config: UpdateConfig, source: Source) -> Self {
        Self { config, source }
    }

    fn updater(&self) -> Result<Updater, String> {
        let transport = ReqwestTransport::new(client()).map_err(explain)?;
        Ok(Updater::new(self.config, transport).with_source(self.source.clone()))
    }

    /// `None` if there is nothing in the release for this system.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn way(updater: &Updater, release: &Release) -> Result<Option<Way>, String> {
        // Also for a copy that someone has to replace. Nobody should hear of a version that
        // the maintainer did not sign.
        let verified = updater.verify(release).map_err(explain)?;
        Ok(Some(match updater.installable(&verified) {
            Ok(_) => Way::Here,
            Err(reason) => Way::ByHand(by_hand(reason)),
        }))
    }

    /// The same for phones, which the library does not know. An app cannot replace itself
    /// there.
    #[cfg(any(target_os = "android", target_os = "ios"))]
    fn way(_: &Updater, release: &Release) -> Result<Option<Way>, String> {
        let client = client().build().map_err(explain)?;
        let version = &release.version;
        let fetch = |name: &str| {
            let address = format!("{}/download/v{version}/{name}", page());
            let answer = client.get(address).send().and_then(|answer| answer.error_for_status());
            answer.and_then(|answer| answer.bytes()).map_err(explain)
        };
        let checksums = fetch("checksums.txt")?;
        if !is_signed(&checksums, &fetch("checksums.txt.sig")?) {
            return Err(format!("The maintainer did not sign version {version}."));
        }
        let (package, advice) = if cfg!(target_os = "android") {
            ("android.apk", "Download the .apk file and open it. Your sessions stay.")
        } else {
            ("ios.ipa", "Download the .ipa file and install it the same way as this copy.")
        };
        let package = format!("runedesk-app-{version}-{package}");
        let is_there = String::from_utf8_lossy(&checksums).lines().any(|it| it.ends_with(&package));
        Ok(is_there.then(|| Way::ByHand(advice.to_owned())))
    }
}

/// What asks GitHub.
fn client() -> reqwest::blocking::ClientBuilder {
    let client = reqwest::blocking::Client::builder();
    // Reading them in the usual way takes Java code that RuneDesk does not have.
    #[cfg(target_os = "android")]
    let client = {
        let trusted = rustls_native_certs::load_native_certs().certs;
        client
            .tls_certs_only(trusted.iter().filter_map(|it| reqwest::Certificate::from_der(it).ok()))
    };
    client
}

/// Whether these are the checksums of the maintainer.
#[cfg(any(target_os = "android", target_os = "ios", test))]
fn is_signed(checksums: &[u8], signature: &[u8]) -> bool {
    use ring::signature::{ED25519, UnparsedPublicKey};

    let (digits, _) = PUBLISHER_KEY.as_bytes().as_chunks::<2>();
    let byte = |two: &[u8; 2]| u8::from_str_radix(str::from_utf8(two).ok()?, 16).ok();
    let key: Option<Vec<_>> = digits.iter().map(byte).collect();
    key.is_some_and(|key| {
        UnparsedPublicKey::new(&ED25519, key).verify(checksums, signature).is_ok()
    })
}

impl Updates for Releases {
    fn look(&self) -> Result<Option<Update>, String> {
        let updater = self.updater()?;
        let Some(release) = updater.check().map_err(explain)? else { return Ok(None) };
        let way = Self::way(&updater, &release)?;
        Ok(way.map(|way| Update { version: release.version, way }))
    }

    fn download(&self, version: &str, progress: &dyn Fn(u8)) -> Result<Job, String> {
        let updater = self.updater()?;
        // From the last time, if nobody restarted RuneDesk then. The library checks it again,
        // and removes one that is not right any more.
        let kept = updater.kept().ok().flatten().filter(|kept| kept.version() == version);
        let prepared = if let Some(kept) = kept {
            kept
        } else {
            let release =
                Release { version: version.to_owned(), url: String::new(), published_at: None };
            let percent = |received: u64, total: u64| {
                progress(u8::try_from(received * 100 / total.max(1)).unwrap_or(100));
            };
            updater.download(&release, percent).map_err(explain)?
        };
        Ok(Job::new(move || updater.handoff(prepared, Vec::new()).map_err(explain)))
    }
}

/// The whole reason, not only what failed last.
fn explain(error: impl Display) -> String {
    format!("{error:#}")
}

/// What someone has to do when RuneDesk cannot replace itself.
#[cfg_attr(
    any(target_os = "android", target_os = "ios"),
    expect(dead_code, reason = "phones have only one way to install a version")
)]
fn by_hand(reason: Unsupported) -> String {
    let package = |manager, file| {
        format!(
            "This copy was installed with {manager}. Download the new {file} file and install it \
             the same way."
        )
    };
    match reason {
        // A Mac only takes an update from a program that Apple knows, so no release has one.
        Unsupported::MissingAsset
        | Unsupported::MoveToApplications
        | Unsupported::ForeignBundle => {
            "Download it and put it in the place of this copy.".to_owned()
        }
        Unsupported::SystemPackage(PackageManager::Apt) => package("apt", ".deb"),
        Unsupported::SystemPackage(PackageManager::Dnf) => package("dnf", ".rpm"),
        Unsupported::SystemPackage(PackageManager::Pacman) => package("pacman", ".pkg.tar.zst"),
        Unsupported::NotPortable => {
            "Download it and use it instead of this copy. RuneDesk can only replace itself if it \
             was installed, or if everything from the portable archive is still in one folder."
                .to_owned()
        }
        reason => reason.to_string(),
    }
}

/// What an update left to say and to do when RuneDesk starts.
#[derive(Debug, Default)]
pub struct Aftermath {
    /// Why the version from before is back.
    pub problem: Option<String>,
    /// Keeps this version. Unless someone does that within a minute, or if RuneDesk ends
    /// before, the version from before comes back.
    pub keep: Option<Job>,
}

impl From<Launch> for Aftermath {
    fn from(launch: Launch) -> Self {
        let problem = launch.error.map(|message| {
            let message = if message == Launch::RESTORED {
                "The update did not work, so the version from before is back.".to_owned()
            } else {
                message
            };
            launch.failure.map_or(message.clone(), |reason| format!("{message} {reason}"))
        });
        let keep =
            launch.receipt.map(|receipt| Job::new(move || receipt.acknowledge().map_err(explain)));
        Self { problem, keep }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_updater_accepts_what_it_is_told_about_runedesk() {
        CONFIG.validate().unwrap();
    }

    #[test]
    fn only_the_maintainer_can_sign_checksums() {
        // Those of version 0.2.3.
        let checksums = include_bytes!("../tests/fixtures/checksums-0.2.3.txt");
        let signature = include_bytes!("../tests/fixtures/checksums-0.2.3.txt.sig");
        assert!(is_signed(checksums, signature));
        let other = checksums.to_ascii_uppercase();
        assert!(!is_signed(&other, signature));
        assert!(!is_signed(checksums, &[0; 64]));
        assert!(!is_signed(checksums, &[]));
    }

    #[test]
    fn a_package_is_replaced_with_the_same_kind_of_package() {
        for (manager, file) in [
            (PackageManager::Apt, ".deb"),
            (PackageManager::Dnf, ".rpm"),
            (PackageManager::Pacman, ".pkg.tar.zst"),
        ] {
            let advice = by_hand(Unsupported::SystemPackage(manager));
            assert!(advice.contains(file), "{advice}");
        }
    }

    #[test]
    fn a_failed_update_is_explained_when_the_version_from_before_starts() {
        let launch = |error: &str, failure: Option<&str>| Launch {
            arguments: Vec::new(),
            receipt: None,
            error: Some(error.to_owned()),
            failure: failure.map(str::to_owned),
        };
        let restored = Aftermath::from(launch(Launch::RESTORED, Some("Update failed: disk full")));
        assert_eq!(
            restored.problem.as_deref(),
            Some(
                "The update did not work, so the version from before is back. \
                 Update failed: disk full"
            )
        );
        let other = Aftermath::from(launch("Restart your computer.", None));
        assert_eq!(other.problem.as_deref(), Some("Restart your computer."));
    }
}
