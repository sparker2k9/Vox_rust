//! Adapter enumeration and selection.
//!
//! The client must work on a machine with only a software rasterizer (the
//! WARP / llvmpipe fallback) as well as on a real GPU, and it must be
//! possible to see *every* adapter the process can reach before one is
//! chosen. This module enumerates adapters, logs them, and picks one:
//! hardware is preferred over software, a software-only machine still runs
//! (with a loud warning), and `--adapter` pins a specific device by name.
//!
//! It also centralises the "downlevel-friendly where it costs nothing"
//! limit choice: the renderer only needs tiny buffers and a small atlas, so
//! requesting [`wgpu::Limits::downlevel_defaults`] is always valid (every
//! adapter supports at least that set) and never costs us anything.

use wgpu::{Adapter, Backends, Instance};

/// A snapshot of one adapter's identity, safe to log and compare.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterReport {
    pub name: String,
    pub backend: wgpu::Backend,
    pub device_type: wgpu::DeviceType,
    pub driver_info: String,
    /// True for WARP, llvmpipe, "Microsoft Basic Render Driver", etc.
    pub is_software: bool,
}

impl AdapterReport {
    pub fn from_info(info: &wgpu::AdapterInfo) -> AdapterReport {
        AdapterReport {
            name: info.name.clone(),
            backend: info.backend,
            device_type: info.device_type,
            driver_info: info.driver_info.clone(),
            is_software: is_software(info),
        }
    }
}

/// Whether an adapter is a CPU/software rasterizer rather than a real GPU.
///
/// `DeviceType::Cpu` is the spec-level signal; the name check catches
/// drivers that misreport (WARP has historically shown up as `Other`).
pub fn is_software(info: &wgpu::AdapterInfo) -> bool {
    is_software_impl(&info.name, info.device_type)
}

fn is_software_impl(name: &str, device_type: wgpu::DeviceType) -> bool {
    if matches!(device_type, wgpu::DeviceType::Cpu) {
        return true;
    }
    let name = name.to_ascii_lowercase();
    name.contains("warp")
        || name.contains("llvmpipe")
        || name.contains("softpipe")
        || name.contains("basic render")
        || name.contains("software")
}

/// Which adapter to use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    /// Use the first adapter whose name contains this string (case-insensitive).
    ByName(String),
    /// Prefer hardware, fall back to software with a warning.
    PreferHardware,
}

/// One enumerated adapter plus its report.
pub struct Candidate {
    pub adapter: Adapter,
    pub report: AdapterReport,
}

/// Enumerates every adapter the instance can reach for `backends`.
///
/// When `surface` is given, adapters that cannot present to it are dropped,
/// because a device created for them could not render to the window.
pub fn enumerate(
    instance: &Instance,
    backends: Backends,
    surface: Option<&wgpu::Surface<'static>>,
) -> Vec<Candidate> {
    pollster::block_on(instance.enumerate_adapters(backends))
        .into_iter()
        .filter(|adapter| {
            surface
                .map(|surface| !surface.get_capabilities(adapter).formats.is_empty())
                .unwrap_or(true)
        })
        .map(|adapter| {
            let mut report = AdapterReport::from_info(&adapter.get_info());
            if report.driver_info.is_empty() {
                report.driver_info = driver_info(&report).unwrap_or_default();
            }
            Candidate { adapter, report }
        })
        .collect()
}

/// Best-effort driver description for an adapter.
///
/// wgpu's D3D12 backend leaves `AdapterInfo::driver_info` empty, so on
/// Windows we query DXGI for the matching adapter and report its description
/// and vendor/device ids.
fn driver_info(report: &AdapterReport) -> Option<String> {
    #[cfg(windows)]
    {
        dxgi_driver_info(&report.name).or_else(|| {
            Some(format!("{} ({:?})", report.name, report.backend))
        })
    }
    #[cfg(not(windows))]
    {
        let _ = report;
        None
    }
}

#[cfg(windows)]
fn dxgi_driver_info(name: &str) -> Option<String> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    // SAFETY: the DXGI calls below are the documented, non-destructive way to
    // enumerate adapters; `CreateDXGIFactory1`/`EnumAdapters1`/`GetDesc1` only
    // read adapter metadata and do not touch any caller memory. The whole
    // function is `#[cfg(windows)]`, so other targets never compile it.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut index = 0u32;
        loop {
            let adapter = factory.EnumAdapters1(index).ok()?;
            index += 1;
            let desc = adapter.GetDesc1().ok()?;
            let description = String::from_utf16_lossy(&desc.Description);
            if description == name {
                return Some(format!(
                    "{description} (vendor {:#06x}, device {:#06x})",
                    desc.VendorId, desc.DeviceId
                ));
            }
        }
    }
}

/// Logs every candidate at INFO so a run shows exactly what was available.
pub fn log_candidates(candidates: &[Candidate]) {
    for candidate in candidates {
        tracing::info!(
            adapter = %candidate.report.name,
            backend = ?candidate.report.backend,
            device_type = ?candidate.report.device_type,
            driver = %candidate.report.driver_info,
            software = candidate.report.is_software,
            "available adapter"
        );
    }
}

/// Picks an adapter according to `selection`, logging the full candidate
/// list first. Returns a human error when nothing matches.
pub fn select(
    instance: &Instance,
    backends: Backends,
    surface: Option<&wgpu::Surface<'static>>,
    selection: Selection,
) -> Result<(Adapter, AdapterReport), String> {
    let candidates = enumerate(instance, backends, surface);
    if candidates.is_empty() {
        return Err(format!(
            "no usable GPU adapter for backends {backends:?}. \
             This client needs a Direct3D 12 (or Vulkan/OpenGL) capable adapter and driver."
        ));
    }
    log_candidates(&candidates);

    match selection {
        Selection::ByName(needle) => {
            let needle = needle.to_ascii_lowercase();
            let index = candidates
                .iter()
                .position(|candidate| candidate.report.name.to_ascii_lowercase().contains(&needle));
            match index {
                Some(index) => {
                    let candidate = candidates.into_iter().nth(index).expect("valid index");
                    Ok((candidate.adapter, candidate.report))
                }
                None => {
                    let names: Vec<&str> = candidates
                        .iter()
                        .map(|candidate| candidate.report.name.as_str())
                        .collect();
                    Err(format!(
                        "no adapter matching {needle:?}; available: {}",
                        names.join(", ")
                    ))
                }
            }
        }
        Selection::PreferHardware => {
            let hardware = candidates
                .iter()
                .position(|candidate| !candidate.report.is_software);
            if let Some(index) = hardware {
                let candidate = candidates.into_iter().nth(index).expect("valid index");
                return Ok((candidate.adapter, candidate.report));
            }
            // Only software adapters exist. Use one, but make it unmissable.
            let software = candidates.into_iter().next().expect("non-empty");
            tracing::warn!(
                adapter = %software.report.name,
                backend = ?software.report.backend,
                "only a software (CPU) adapter is available — rendering will be very slow. \
                 Install a GPU driver or enable hardware acceleration."
            );
            Ok((software.adapter, software.report))
        }
    }
}

/// The limits to request from the device.
///
/// The renderer's buffers and atlas are tiny, so the downlevel set is always
/// sufficient and is supported by every adapter; requesting it maximises the
/// chance of getting a device on old or software drivers.
pub fn request_limits() -> wgpu::Limits {
    wgpu::Limits::downlevel_defaults()
}

/// Parses a `--backend` value into a [`Backends`] mask.
pub fn parse_backends(value: Option<&str>) -> Backends {
    match value.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("dx12") | Some("d3d12") | Some("directx12") => Backends::DX12,
        Some("vulkan") => Backends::VULKAN,
        Some("gl") | Some("opengl") => Backends::GL,
        Some("metal") => Backends::METAL,
        Some("primary") => Backends::PRIMARY,
        Some("all") | None => Backends::all(),
        Some(other) => {
            tracing::warn!(
                backend = other,
                "unknown --backend value; using all backends"
            );
            Backends::all()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_backends_maps_known_values() {
        assert_eq!(parse_backends(Some("dx12")), Backends::DX12);
        assert_eq!(parse_backends(Some("Vulkan")), Backends::VULKAN);
        assert_eq!(parse_backends(Some("gl")), Backends::GL);
        assert_eq!(parse_backends(Some("all")), Backends::all());
        assert_eq!(parse_backends(None), Backends::all());
    }

    #[test]
    fn software_detection_uses_name_when_type_is_wrong() {
        assert!(is_software_impl(
            "Microsoft Basic Render Driver",
            wgpu::DeviceType::Other
        ));
        assert!(!is_software_impl(
            "Intel(R) UHD Graphics",
            wgpu::DeviceType::IntegratedGpu
        ));
    }
}
