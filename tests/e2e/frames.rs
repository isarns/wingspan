//! The frames Windows puts on a screen, only listened to: reading the screen (`BitBlt`, `GetPixel`) makes Windows compose, which hides what shows for a single frame.

use windows::Win32::Foundation::{HMODULE, POINT, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_FLAG, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter1,
    IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource,
};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
use windows::core::Interface;

/// One row of a screen, frame by frame.
pub struct Frames {
    duplication: IDXGIOutputDuplication,
    context: ID3D11DeviceContext,
    /// Holds the row; read by the CPU.
    copy: ID3D11Texture2D,
    row: D3D11_BOX,
}

impl Frames {
    /// Row `y` (screen coordinates) of the screen at `monitor`.
    pub fn of(monitor: RECT, y: i32) -> windows::core::Result<Frames> {
        let corner = POINT {
            x: monitor.left,
            y: monitor.top,
        };
        // SAFETY: plain query.
        let wanted = unsafe { MonitorFromPoint(corner, MONITOR_DEFAULTTONEAREST) };
        // SAFETY: COM calls on interfaces held here; every out pointer outlives its call.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let mut found: Option<(IDXGIAdapter1, IDXGIOutput1)> = None;
            let mut n = 0;
            while let (None, Ok(adapter)) = (&found, factory.EnumAdapters1(n)) {
                n += 1;
                let mut m = 0;
                while let Ok(output) = adapter.EnumOutputs(m) {
                    m += 1;
                    if output.GetDesc()?.Monitor == wanted {
                        found = Some((adapter.clone(), output.cast()?));
                        break;
                    }
                }
            }
            let (adapter, output) = found.ok_or_else(windows::core::Error::empty)?;
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let (Some(device), Some(context)) = (device, context) else {
                return Err(windows::core::Error::empty());
            };
            let duplication = output.DuplicateOutput(&device)?;
            let screen = duplication.GetDesc().ModeDesc;
            let desc = D3D11_TEXTURE2D_DESC {
                Width: screen.Width,
                Height: 1,
                MipLevels: 1,
                ArraySize: 1,
                // Always, whatever the screen's own (`ModeDesc`, 10 bit with HDR on): a copy to another copies nothing.
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..Default::default()
            };
            let mut copy = None;
            device.CreateTexture2D(&desc, None, Some(&mut copy))?;
            let top = (y - monitor.top) as u32;
            Ok(Frames {
                duplication,
                context,
                copy: copy.ok_or_else(windows::core::Error::empty)?,
                row: D3D11_BOX {
                    left: 0,
                    top,
                    front: 0,
                    right: screen.Width,
                    bottom: top + 1,
                    back: 1,
                },
            })
        }
    }

    /// The row in the next frame (0xRRGGBB each), or `None` if none came within `wait_ms`.
    pub fn next(&self, wait_ms: u32) -> windows::core::Result<Option<Vec<u32>>> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        // SAFETY: COM calls on interfaces held here; the mapped row is read before it is unmapped.
        unsafe {
            match self
                .duplication
                .AcquireNextFrame(wait_ms, &mut info, &mut resource)
            {
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
                other => other?,
            }
            let read = || -> windows::core::Result<Vec<u32>> {
                let frame: ID3D11Texture2D = resource
                    .as_ref()
                    .ok_or_else(windows::core::Error::empty)?
                    .cast()?;
                self.context.CopySubresourceRegion(
                    &self.copy,
                    0,
                    0,
                    0,
                    0,
                    &frame,
                    0,
                    Some(&self.row),
                );
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(&self.copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                let row =
                    std::slice::from_raw_parts(mapped.pData.cast::<u32>(), self.row.right as usize)
                        .iter()
                        .map(|p| p & 0x00FF_FFFF)
                        .collect();
                self.context.Unmap(&self.copy, 0);
                Ok(row)
            };
            // Only the pointer moved: the picture is as it was.
            let row = (info.LastPresentTime != 0).then(read).transpose();
            let _ = self.duplication.ReleaseFrame();
            row
        }
    }
}

/// The first adapter is a real GPU; else Windows draws with the processor (its Basic Render Driver).
pub fn has_gpu() -> windows::core::Result<bool> {
    const BASIC_RENDER_DRIVER: (u32, u32) = (0x1414, 0x8C);
    // SAFETY: COM calls on interfaces held here.
    let desc = unsafe {
        CreateDXGIFactory1::<IDXGIFactory1>()?
            .EnumAdapters1(0)?
            .GetDesc1()?
    };
    Ok((desc.VendorId, desc.DeviceId) != BASIC_RENDER_DRIVER)
}
