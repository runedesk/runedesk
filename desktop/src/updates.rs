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
        let transport =
            ReqwestTransport::new(reqwest::blocking::Client::builder()).map_err(explain)?;
        Ok(Updater::new(self.config, transport).with_source(self.source.clone()))
    }

    fn way(&self, updater: &Updater, release: &Release) -> Result<Way, String> {
        // Also for a copy that someone has to replace. Nobody should hear of a version that
        // the maintainer did not sign.
        let verified = updater.verify(release).map_err(explain)?;
        Ok(match updater.installable(&verified) {
            Ok(_) => Way::Here,
            Err(reason) => Way::ByHand(by_hand(reason)),
        })
    }
}

impl Updates for Releases {
    fn look(&self) -> Result<Option<Update>, String> {
        let updater = self.updater()?;
        let Some(release) = updater.check().map_err(explain)? else { return Ok(None) };
        let way = self.way(&updater, &release)?;
        Ok(Some(Update { version: release.version, way }))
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
