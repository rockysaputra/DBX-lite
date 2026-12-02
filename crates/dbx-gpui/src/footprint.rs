//! Own-process memory, read in-process from Mach `task_info(TASK_VM_INFO)`.

/// Memory of this process at one instant (bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemorySample {
    /// `phys_footprint`: the number Apple's `footprint` tool and Activity
    /// Monitor's "Memory" column report.
    pub phys_footprint: u64,
    /// `resident_size` (RSS).
    pub resident: u64,
    /// `internal`: resident anonymous memory (heap, stacks, ...).
    pub internal: u64,
    /// `compressed`: anonymous memory held by the compressor.
    pub compressed: u64,
    /// Ledger: memory tagged as graphics (Metal/IOSurface) charged to the
    /// footprint, resident + compressed. `None` before `TASK_VM_INFO` rev 3.
    pub graphics: Option<u64>,
    /// Ledger: lifetime peak of `phys_footprint`. `None` before rev 3.
    pub peak_phys_footprint: Option<u64>,
    /// Live malloc heap: `size_in_use` summed over all malloc zones. Unlike
    /// `phys_footprint` it drops when the allocator frees blocks. `None` off macOS.
    pub heap_in_use: Option<u64>,
}

#[cfg(target_os = "macos")]
mod mach {
    use std::ffi::{c_char, c_int, c_void};

    /// `<mach/task_info.h>` `TASK_VM_INFO`.
    pub const TASK_VM_INFO: u32 = 22;
    pub const KERN_SUCCESS: c_int = 0;
    /// `TASK_VM_INFO_REV1_COUNT`: words up to and including `phys_footprint`.
    pub const REV1_COUNT: u32 = 38;
    /// `TASK_VM_INFO_REV3_COUNT`: words up to the end of the rev 3 ledgers.
    pub const REV3_COUNT: u32 = 84;

    /// `struct task_vm_info` up to rev 3 (MacOSX.sdk `mach/task_info.h`).
    /// The header declares it under `#pragma pack(4)`.
    #[repr(C, packed(4))]
    #[derive(Default)]
    pub struct TaskVmInfoRev3 {
        pub virtual_size: u64,
        pub region_count: i32,
        pub page_size: i32,
        pub resident_size: u64,
        pub resident_size_peak: u64,
        pub device: u64,
        pub device_peak: u64,
        pub internal: u64,
        pub internal_peak: u64,
        pub external: u64,
        pub external_peak: u64,
        pub reusable: u64,
        pub reusable_peak: u64,
        pub purgeable_volatile_pmap: u64,
        pub purgeable_volatile_resident: u64,
        pub purgeable_volatile_virtual: u64,
        pub compressed: u64,
        pub compressed_peak: u64,
        pub compressed_lifetime: u64,
        // rev 1
        pub phys_footprint: u64,
        // rev 2
        pub min_address: u64,
        pub max_address: u64,
        // rev 3
        pub ledger_phys_footprint_peak: i64,
        pub ledger_purgeable_nonvolatile: i64,
        pub ledger_purgeable_novolatile_compressed: i64,
        pub ledger_purgeable_volatile: i64,
        pub ledger_purgeable_volatile_compressed: i64,
        pub ledger_tag_network_nonvolatile: i64,
        pub ledger_tag_network_nonvolatile_compressed: i64,
        pub ledger_tag_network_volatile: i64,
        pub ledger_tag_network_volatile_compressed: i64,
        pub ledger_tag_media_footprint: i64,
        pub ledger_tag_media_footprint_compressed: i64,
        pub ledger_tag_media_nofootprint: i64,
        pub ledger_tag_media_nofootprint_compressed: i64,
        pub ledger_tag_graphics_footprint: i64,
        pub ledger_tag_graphics_footprint_compressed: i64,
        pub ledger_tag_graphics_nofootprint: i64,
        pub ledger_tag_graphics_nofootprint_compressed: i64,
        pub ledger_tag_neural_footprint: i64,
        pub ledger_tag_neural_footprint_compressed: i64,
        pub ledger_tag_neural_nofootprint: i64,
        pub ledger_tag_neural_nofootprint_compressed: i64,
    }

    const _: () = assert!(std::mem::size_of::<TaskVmInfoRev3>() == REV3_COUNT as usize * 4);

    /// `malloc_statistics_t` from `<malloc/malloc.h>`.
    #[repr(C)]
    #[derive(Default)]
    pub struct MallocStatistics {
        pub blocks_in_use: u32,
        pub size_in_use: usize,
        pub max_size_in_use: usize,
        pub size_allocated: usize,
    }

    // libSystem (always linked on macOS).
    extern "C" {
        /// A null zone sums the statistics of every zone.
        pub fn malloc_zone_statistics(zone: *mut c_void, stats: *mut MallocStatistics);
        pub static mach_task_self_: u32;
        pub fn task_info(task: u32, flavor: u32, info: *mut i32, count: *mut u32) -> c_int;
        pub fn sysctlbyname(
            name: *const c_char,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *mut c_void,
            newlen: usize,
        ) -> c_int;
    }
}

#[cfg(target_os = "macos")]
pub fn sample() -> Result<MemorySample, String> {
    let mut info = mach::TaskVmInfoRev3::default();
    let mut count = mach::REV3_COUNT;
    // SAFETY: `info` is a writable buffer of exactly `count` natural_t words;
    // the kernel writes at most `count` words and stores the written count.
    let status =
        unsafe { mach::task_info(mach::mach_task_self_, mach::TASK_VM_INFO, (&raw mut info).cast(), &mut count) };
    if status != mach::KERN_SUCCESS {
        return Err(format!("task_info(TASK_VM_INFO) failed: kern_return {status}"));
    }
    if count < mach::REV1_COUNT {
        return Err(format!(
            "task_info(TASK_VM_INFO) returned {count} words, phys_footprint needs {}",
            mach::REV1_COUNT
        ));
    }
    let rev3 = count >= mach::REV3_COUNT;
    let ledger = |value: i64| rev3.then_some(value.max(0) as u64);
    Ok(MemorySample {
        phys_footprint: info.phys_footprint,
        resident: info.resident_size,
        internal: info.internal,
        compressed: info.compressed,
        graphics: ledger(
            info.ledger_tag_graphics_footprint.saturating_add(info.ledger_tag_graphics_footprint_compressed),
        ),
        peak_phys_footprint: ledger(info.ledger_phys_footprint_peak),
        heap_in_use: Some(heap_in_use()),
    })
}

#[cfg(target_os = "macos")]
fn heap_in_use() -> u64 {
    let mut stats = mach::MallocStatistics::default();
    // SAFETY: a null zone is documented as "all zones"; `stats` is a valid out-pointer.
    unsafe { mach::malloc_zone_statistics(std::ptr::null_mut(), &mut stats) };
    stats.size_in_use as u64
}

#[cfg(not(target_os = "macos"))]
pub fn sample() -> Result<MemorySample, String> {
    Err("phys_footprint is only available on macOS".into())
}

/// `kern.osproductversion`, e.g. "26.1", or "unknown".
pub fn macos_version() -> String {
    #[cfg(target_os = "macos")]
    {
        let mut buf = [0u8; 64];
        let mut len = buf.len();
        // SAFETY: NUL-terminated name; `buf`/`len` describe a writable buffer.
        let status = unsafe {
            mach::sysctlbyname(
                c"kern.osproductversion".as_ptr(),
                buf.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if status == 0 {
            if let Ok(version) = std::ffi::CStr::from_bytes_until_nul(&buf[..len.min(buf.len())]) {
                return version.to_string_lossy().into_owned();
            }
        }
    }
    "unknown".into()
}

/// This process's `phys_footprint` in bytes.
pub fn phys_footprint_bytes() -> Result<u64, String> {
    sample().map(|sample| sample.phys_footprint)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    #[test]
    fn footprint_is_positive_and_grows_with_allocation() {
        let start = sample().unwrap();
        assert!(start.phys_footprint > 0 && start.resident > 0, "{start:?}");

        // Other tests in this binary run on parallel threads and may free memory
        // between the two readings; retry so only that race can fail an attempt.
        let mut growth = Vec::new();
        for _ in 0..3 {
            let before = phys_footprint_bytes().unwrap();
            let block = std::hint::black_box(vec![1u8; (64 * MIB) as usize]); // writes every page
            let after = phys_footprint_bytes().unwrap();
            drop(block);
            growth.push(after.saturating_sub(before) / MIB);
            if after >= before + 48 * MIB {
                return;
            }
        }
        panic!("64 MiB touched allocation grew phys_footprint only by {growth:?} MiB");
    }

    #[test]
    fn heap_in_use_grows_with_allocation() {
        let mut growth = Vec::new();
        for _ in 0..3 {
            let before = sample().unwrap().heap_in_use.expect("malloc stats on macOS");
            let block: Vec<Box<[u8; 80]>> = (0..(64 * MIB / 80)).map(|_| Box::new([1u8; 80])).collect();
            let block = std::hint::black_box(block);
            let after = sample().unwrap().heap_in_use.unwrap();
            drop(block);
            growth.push(after.saturating_sub(before) / MIB);
            if after >= before + 60 * MIB {
                return;
            }
        }
        panic!("64 MiB of small boxes grew heap_in_use only by {growth:?} MiB");
    }

    /// Rev 3 ledgers line up with the struct: the lifetime peak is at least the
    /// current footprint, and the graphics share is part of it.
    #[test]
    fn rev3_ledgers_are_consistent() {
        let now = sample().unwrap();
        let peak = now.peak_phys_footprint.expect("TASK_VM_INFO rev 3 on this macOS");
        let graphics = now.graphics.expect("TASK_VM_INFO rev 3 on this macOS");
        assert!(peak >= now.phys_footprint, "{now:?}");
        assert!(graphics <= now.phys_footprint, "{now:?}");
        assert!(now.internal > 0 && now.internal <= now.resident, "{now:?}");
    }
}
