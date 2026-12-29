use std::time::Instant;

use sysinfo::{Networks, System};

use super::{Sample, Usage, used};
use crate::metrics::Counters;

#[cfg(target_os = "linux")]
pub(super) fn name() -> Option<String> {
    Some(format!("Linux {}", System::kernel_version().ok()?))
}

#[cfg(target_os = "macos")]
pub(super) fn name() -> Option<String> {
    Some(format!("macOS {}", System::os_version().ok()?))
}

pub(super) struct Meter {
    system: Option<System>,
    networks: Option<Networks>,
    start: Instant,
    last: Counters,
}

impl Default for Meter {
    fn default() -> Self {
        Self {
            system: System::new().ok(),
            networks: Networks::new().ok(),
            start: Instant::now(),
            last: Counters::default(),
        }
    }
}

impl Meter {
    pub(super) fn sample(&mut self) -> Sample {
        let mut sample = Sample::default();
        if let Some(system) = &mut self.system {
            system.refresh_memory();
            sample.memory = used(system.total_memory(), system.available_memory());
            system.refresh_cpu_usage();
            // sysinfo needs two looks. The first one always says 100%.
            if self.last.uptime.is_some() && !system.cpus().is_empty() {
                let busy = system.global_cpu_usage() / 100.0;
                sample.cpu = busy.is_finite().then(|| busy.clamp(0.0, 1.0));
            }
        }
        // sysinfo gives whole seconds. Use our own clock for the interval.
        let now = Counters {
            network: self.networks.as_mut().and_then(traffic),
            uptime: Some(self.start.elapsed().as_secs_f64()),
            cpu: None,
        };
        sample.network = now.rate_since(self.last);
        self.last = now;
        sample.uptime = System::uptime().ok().map(|seconds| seconds as f64);
        sample.disk = disk();
        sample
    }
}

fn traffic(networks: &mut Networks) -> Option<u64> {
    networks.refresh(true);
    let mut bytes = 0_u64;
    for (name, network) in &*networks {
        #[cfg(target_os = "macos")]
        if !name.as_encoded_bytes().starts_with(b"en") {
            continue;
        }
        #[cfg(target_os = "linux")]
        if name.as_encoded_bytes() == b"lo" {
            continue;
        }
        bytes = bytes
            .checked_add(network.total_received())?
            .checked_add(network.total_transmitted())?;
    }
    Some(bytes)
}

fn disk() -> Option<Usage> {
    // Never ask another drive. It could be asleep or on a network that is gone.
    let root = rustix::fs::statvfs("/").ok()?;
    used(root.f_blocks.checked_mul(root.f_frsize)?, root.f_bfree.checked_mul(root.f_frsize)?)
}
