use crate::hardware::Hardware;

#[cfg(test)]
#[path = "../linux/hardware.rs"]
mod linux_tests;

/// The adapter the launcher reports and its descriptor: the first hardware
/// adapter DXGI prefers for high performance, so hybrid systems name the GPU
/// the game runs on.
fn adapter() -> Option<(windows::Win32::Graphics::Dxgi::IDXGIAdapter1, windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_DESC1)> {
    use windows::{
        core::Interface,
        Win32::Graphics::Dxgi::{
            CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
            IDXGIAdapter1, IDXGIFactory1, IDXGIFactory6,
        },
    };
    // DXGI fills the factory and adapter descriptors we own.
    unsafe {
        CreateDXGIFactory1::<IDXGIFactory1>()
            .ok()
            .and_then(|factory| {
                let preferred = factory.cast::<IDXGIFactory6>().ok();
                (0..)
                    .map_while(|index| {
                        preferred
                            .as_ref()
                            .map_or_else(
                                || factory.EnumAdapters1(index),
                                |factory| {
                                    factory.EnumAdapterByGpuPreference::<IDXGIAdapter1>(
                                        index,
                                        DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                                    )
                                },
                            )
                            .ok()
                    })
                    .filter_map(|adapter| adapter.GetDesc1().ok().map(|desc| (adapter, desc)))
                    .find(|(_, desc)| {
                        desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0
                            && (desc.DedicatedVideoMemory > 0
                                || matches!(desc.VendorId, 0x10de | 0x1002 | 0x8086))
                    })
            })
    }
}

pub fn detect() -> Hardware {
    use windows::{
        Wdk::System::SystemServices::RtlGetVersion,
        Win32::{
            Graphics::Dxgi::IDXGIDevice,
            System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX, OSVERSIONINFOW},
        },
        core::Interface,
    };

    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // ntdll fills the sized version structure.
    let adapter = adapter();
    let os = if unsafe { RtlGetVersion(&mut version) }.is_ok() {
        let name = if version.dwBuildNumber >= 22000 {
            "Windows 11"
        } else {
            "Windows"
        };
        format!(
            "{name} · {}.{}.{}",
            version.dwMajorVersion, version.dwMinorVersion, version.dwBuildNumber
        )
    } else {
        "Windows".into()
    };
    // Query the same adapter we name, including on hybrid systems.
    let driver = adapter.as_ref().and_then(|(device, desc)| {
        let version = unsafe { device.CheckInterfaceSupport(&IDXGIDevice::IID) }.ok()? as u64;
        (version != 0).then(|| driver_version(desc.VendorId, version))
    });
    // Physical memory, for the conservative profile's CPU/RAM tiers.
    let ram_bytes = {
        let mut memory = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: the structure is sized and writable.
        unsafe { GlobalMemoryStatusEx(&mut memory) }
            .is_ok()
            .then_some(memory.ullTotalPhys as usize)
    };
    let adapter = adapter.map(|(_, desc)| desc);
    Hardware {
        driver,
        gpu: adapter.as_ref().map(|desc| {
            String::from_utf16_lossy(&desc.Description)
                .trim_end_matches('\0')
                .to_owned()
        }),
        vendor_id: adapter.as_ref().map(|desc| desc.VendorId),
        vram_bytes: adapter.map(|desc| desc.DedicatedVideoMemory),
        ram_bytes,
        logical_cores: std::thread::available_parallelism().map_or(1, usize::from),
        os,
    }
}

/// Physical cores: Windows reports one entry per core for `RelationProcessorCore`.
fn physical_cores() -> Option<usize> {
    use windows::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, RelationProcessorCore,
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };
    let mut needed = 0u32;
    // SAFETY: a size query with no buffer.
    unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut needed) }.ok()?;
    if needed == 0 {
        return None;
    }
    let mut buffer = vec![0u8; needed as usize];
    // SAFETY: the buffer has room for `needed` bytes, which the call fills.
    unsafe {
        GetLogicalProcessorInformationEx(
            RelationProcessorCore,
            Some(buffer.as_mut_ptr().cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>()),
            &mut needed,
        )
    }
    .ok()?;
    let (mut cores, mut offset) = (0usize, 0usize);
    while offset < needed as usize {
        // SAFETY: the call returned entries back to back, each with its size.
        let entry = unsafe {
            &*buffer
                .as_ptr()
                .add(offset)
                .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>()
        };
        if entry.Size == 0 {
            break;
        }
        cores += 1;
        offset += entry.Size as usize;
    }
    Some(cores)
}

/// CPU, memory and GPU facts for the diagnostics report: everything the
/// one-line [`detect`] summary leaves out.
pub fn system_resources() -> crate::hardware::Resources {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut memory = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: the structure is sized and writable.
    let memory = unsafe { GlobalMemoryStatusEx(&mut memory) }
        .is_ok()
        .then_some(memory);
    let desc = adapter().map(|(_, desc)| desc);
    crate::hardware::Resources {
        cpu: crate::platform::checks::reg_value(
            r"HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0",
            "ProcessorNameString",
        ),
        physical_cores: physical_cores(),
        arch: Some(std::env::consts::ARCH.to_owned()),
        ram_total: memory.as_ref().map(|m| m.ullTotalPhys),
        ram_available: memory.as_ref().map(|m| m.ullAvailPhys),
        commit_limit: memory.as_ref().map(|m| m.ullTotalPageFile),
        commit_available: memory.as_ref().map(|m| m.ullAvailPageFile),
        memory_load: memory.as_ref().map(|m| m.dwMemoryLoad),
        pagefile: crate::platform::checks::reg_value(
            r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management",
            "PagingFiles",
        ),
        gpu_device_id: desc.as_ref().map(|d| d.DeviceId),
        gpu_shared_bytes: desc.map(|d| d.SharedSystemMemory as u64),
    }
}

#[cfg(any(windows, test))]
fn driver_version(vendor: u32, version: u64) -> String {    if vendor == 0x10de {
        let (major, minor) = crate::pcsetup::nvidia_version(version);
        return format!("{major}.{minor:02}");
    }
    let [a, b, c, d] = [48, 32, 16, 0].map(|shift| (version >> shift) & 0xffffu64);
    format!("UMD {a}.{b}.{c}.{d}")
}

#[test]
fn only_nvidia_uses_marketing_driver_numbers() {
    let version = (32u64 << 48) | (15 << 16) | 7216;
    assert_eq!(driver_version(0x10de, version), "572.16");
    assert_eq!(driver_version(0x1002, version), "UMD 32.0.15.7216");
}
