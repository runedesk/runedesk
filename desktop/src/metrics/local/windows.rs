use std::ptr;

use windows::Wdk::System::SystemServices::RtlGetVersion;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_ROW2};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::SystemInformation::{
    GetTickCount64, GetWindowsDirectoryW, GlobalMemoryStatusEx, MEMORYSTATUSEX, OSVERSIONINFOEXW,
};
use windows::Win32::System::SystemServices::VER_NT_WORKSTATION;
use windows::Win32::System::Threading::GetSystemTimes;
use windows::core::PCWSTR;

use super::{Sample, Usage, used};
use crate::metrics::Counters;

pub(super) fn name() -> Option<String> {
    let mut version = OSVERSIONINFOEXW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOEXW>() as u32,
        ..Default::default()
    };
    // SAFETY: RtlGetVersion accepts both layouts. The size says which it gets.
    unsafe { RtlGetVersion(ptr::from_mut(&mut version).cast()).ok().ok()? };
    Some(version_name(&version))
}

fn version_name(version: &OSVERSIONINFOEXW) -> String {
    let build = version.dwBuildNumber;
    if u32::from(version.wProductType) != VER_NT_WORKSTATION {
        return format!("Windows Server ({build})");
    }
    let major = version.dwMajorVersion;
    let minor = version.dwMinorVersion;
    match (major, minor) {
        (10, 0) if build >= 22000 => format!("Windows 11 ({build})"),
        (10, 0) => format!("Windows 10 ({build})"),
        _ => format!("Windows {major}.{minor} ({build})"),
    }
}

#[derive(Default)]
pub(super) struct Meter(Counters);

impl Meter {
    pub(super) fn sample(&mut self) -> Sample {
        // SAFETY: GetTickCount64 takes no pointers.
        let uptime = Some(unsafe { GetTickCount64() } as f64 / 1000.0);
        let now = Counters { cpu: ticks(), network: network(), uptime };
        let last = std::mem::replace(&mut self.0, now);
        Sample {
            cpu: now.busy_since(last),
            memory: memory(),
            disk: disk(),
            network: now.rate_since(last),
            uptime,
        }
    }
}

fn ticks() -> Option<(u64, u64)> {
    let (mut idle, mut kernel, mut user) = Default::default();
    // SAFETY: All three FILETIMEs live through the call.
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).ok()? };
    let ticks =
        |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    // Windows includes the idle time in the kernel time.
    let total = ticks(kernel).checked_add(ticks(user))?;
    Some((total.checked_sub(ticks(idle))?, total))
}

fn memory() -> Option<Usage> {
    let mut status =
        MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: The size is that of the buffer passed in.
    unsafe { GlobalMemoryStatusEx(&mut status).ok()? };
    used(status.ullTotalPhys, status.ullAvailPhys)
}

fn disk() -> Option<Usage> {
    let mut folder = [0; 260];
    let (mut total, mut free) = (0, 0);
    // SAFETY: Only a name that fit, with its final zero, goes to the second call.
    unsafe {
        let length = GetWindowsDirectoryW(Some(&mut folder)) as usize;
        if length == 0 || length >= folder.len() {
            return None;
        }
        // The first count of free bytes is only what this account may use.
        GetDiskFreeSpaceExW(PCWSTR(folder.as_ptr()), None, Some(&mut total), Some(&mut free))
            .ok()?;
    }
    used(total, free)
}

fn network() -> Option<u64> {
    let mut table = ptr::null_mut();
    // SAFETY: On success Windows owns a table with NumEntries rows. Nothing
    // borrows them after traffic returns, and the table is freed once.
    unsafe {
        GetIfTable2(&mut table).ok().ok()?;
        let rows = ptr::addr_of!((*table).Table).cast::<MIB_IF_ROW2>();
        let bytes = traffic(std::slice::from_raw_parts(rows, (*table).NumEntries as usize));
        FreeMibTable(table.cast());
        bytes
    }
}

fn traffic(rows: &[MIB_IF_ROW2]) -> Option<u64> {
    const HARDWARE: u8 = 1;
    const FILTER: u8 = 2;
    // Hyper-V and the WFP filters can each repeat the traffic of the same wire.
    rows.iter()
        .filter(|row| row.InterfaceAndOperStatusFlags._bitfield & (HARDWARE | FILTER) == HARDWARE)
        .try_fold(0_u64, |sum, row| sum.checked_add(row.InOctets)?.checked_add(row.OutOctets))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_and_a_desktop_can_have_the_same_build() {
        let mut version = OSVERSIONINFOEXW {
            dwMajorVersion: 10,
            dwBuildNumber: 21999,
            wProductType: 1,
            ..Default::default()
        };
        assert_eq!(version_name(&version), "Windows 10 (21999)");
        version.dwBuildNumber = 22000;
        assert_eq!(version_name(&version), "Windows 11 (22000)");
        version.wProductType = 3;
        assert_eq!(version_name(&version), "Windows Server (22000)");
    }

    #[test]
    fn only_the_wire_counts_once_in_both_directions() {
        let row = |flags| {
            let mut row =
                MIB_IF_ROW2 { InOctets: 5_000_000_000, OutOctets: 37, ..Default::default() };
            row.InterfaceAndOperStatusFlags._bitfield = flags;
            row
        };
        let ethernet = row(0x81);
        let external = row(0x80);
        let filters = [row(3), row(2), row(0x83)];
        let rows = [ethernet, external, filters[0], filters[1], filters[2]];
        assert_eq!(traffic(&rows), Some(5_000_000_037));
    }
}
