use anyhow::{Context, Result};
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11_USAGE_STAGING,
    D3D11_TEXTURE2D_DESC, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_BIND_FLAG, D3D11_RESOURCE_MISC_FLAG,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{
    IDXGIOutput1, IDXGIOutputDuplication,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};

unsafe extern "system" {
    fn OpenInputDesktop(dwFlags: u32, fInherit: i32, dwDesiredAccess: u32) -> isize;
    fn SetThreadDesktop(hDesktop: isize) -> i32;
    fn CloseDesktop(hDesktop: isize) -> i32;
}

pub fn attach_to_input_desktop() {
    unsafe {
        let hdesk = OpenInputDesktop(0, 0, 0x10000000 /* GENERIC_ALL */);
        if hdesk != 0 {
            let _ = SetThreadDesktop(hdesk);
            let _ = CloseDesktop(hdesk);
        }
    }
}

#[derive(Debug, Clone)]
pub struct DisplayInfo {
    pub index: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
}

pub fn list_displays() -> Vec<DisplayInfo> {
    attach_to_input_desktop();
    let mut displays = Vec::new();
    unsafe {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return displays;
        };
        let mut idx = 0u32;
        for a_idx in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(a_idx) else {
                break;
            };
            for o_idx in 0.. {
                let Ok(output) = adapter.EnumOutputs(o_idx) else {
                    break;
                };
                if let Ok(desc) = output.GetDesc() {
                    if desc.AttachedToDesktop.as_bool() {
                        let name = String::from_utf16_lossy(&desc.DeviceName)
                            .trim_matches('\0')
                            .to_string();
                        let width = (desc.DesktopCoordinates.right - desc.DesktopCoordinates.left).max(0) as u32;
                        let height = (desc.DesktopCoordinates.bottom - desc.DesktopCoordinates.top).max(0) as u32;
                        displays.push(DisplayInfo {
                            index: idx,
                            name,
                            width,
                            height,
                        });
                        idx += 1;
                    }
                }
            }
        }
    }
    displays
}

pub struct CaptureSession {
    pub d3d_device: ID3D11Device,
    pub d3d_context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    staging_texture: Option<ID3D11Texture2D>,
    width: u32,
    height: u32,
}

impl CaptureSession {
    pub fn new(output_idx: u32) -> Result<Self> {
        attach_to_input_desktop();
        unsafe {
            use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
            use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;

            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            
            let mut selected_adapter = None;
            let mut selected_output = None;
            let mut current_idx = 0;

            for a_idx in 0.. {
                let adapter = match factory.EnumAdapters1(a_idx) {
                    Ok(a) => a,
                    Err(_) => break,
                };

                for o_idx in 0.. {
                    let output = match adapter.EnumOutputs(o_idx) {
                        Ok(o) => o,
                        Err(_) => break,
                    };

                    let desc = match output.GetDesc() {
                        Ok(d) => d,
                        Err(_) => continue,
                    };

                    if desc.AttachedToDesktop.as_bool() {
                        if current_idx == output_idx {
                            selected_adapter = Some(adapter);
                            selected_output = Some(output);
                            break;
                        }
                        current_idx += 1;
                    }
                }

                if selected_output.is_some() {
                    break;
                }
            }

            let adapter = selected_adapter.context("No suitable DXGI adapter found")?;
            let output = selected_output.context("Output index not found")?;
            let output1: IDXGIOutput1 = output.cast()?;
            let desc = output.GetDesc()?;

            let width = (desc.DesktopCoordinates.right - desc.DesktopCoordinates.left) as u32;
            let height = (desc.DesktopCoordinates.bottom - desc.DesktopCoordinates.top) as u32;

            let mut d3d_device = None;
            let mut d3d_context = None;
            let mut feature_level = D3D_FEATURE_LEVEL_11_0;

            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                windows::Win32::Foundation::HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut d3d_device),
                Some(&mut feature_level),
                Some(&mut d3d_context),
            )?;

            let d3d_device = d3d_device.context("Failed to create D3D11 device")?;
            let d3d_context = d3d_context.context("Failed to create D3D11 context")?;

            let mut duplication = None;
            let mut last_err = None;

            for _attempt in 0..10 {
                attach_to_input_desktop();
                match output1.DuplicateOutput(&d3d_device) {
                    Ok(d) => {
                        duplication = Some(d);
                        break;
                    }
                    Err(e) => {
                        last_err = Some(e);
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                }
            }

            let duplication = duplication.ok_or_else(|| {
                anyhow::anyhow!("DuplicateOutput failed after retries: {:?}", last_err)
            })?;

            Ok(Self {
                d3d_device,
                d3d_context,
                duplication,
                staging_texture: None,
                width,
                height,
            })
        }
    }

    pub fn width(&self) -> u32 { self.width }
    pub fn height(&self) -> u32 { self.height }

    /// Tries to acquire the next desktop frame.
    /// Returns Ok(true) if a new frame was captured into out_buffer.
    /// Returns Ok(false) if the screen hasn't changed (timeout).
    pub fn capture_frame_to_bgra(&mut self, timeout_ms: u32, out_buffer: &mut Vec<u8>) -> Result<bool> {
        unsafe {
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;

            match self.duplication.AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource) {
                Ok(_) => {
                    if frame_info.LastPresentTime == 0 {
                        // Cursor-only update, no desktop content change
                        let _ = self.duplication.ReleaseFrame();
                        return Ok(false);
                    }

                    let resource = resource.unwrap();
                    let texture: ID3D11Texture2D = resource.cast()?;
                    
                    // Copy to staging texture and ensure ReleaseFrame is called
                    let copy_res = self.copy_to_staging(&texture);
                    let _ = self.duplication.ReleaseFrame();
                    copy_res?;

                    // Read staging texture to CPU buffer
                    self.read_staging_to_buffer(out_buffer)?;
                    
                    Ok(true)
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    Ok(false) // Timeout, no new frame
                }
                Err(e) => {
                    // Try to release frame on error just in case
                    let _ = self.duplication.ReleaseFrame();
                    Err(e.into())
                }
            }
        }
    }

    unsafe fn copy_to_staging(&mut self, src: &ID3D11Texture2D) -> Result<()> {
        unsafe {
            if self.staging_texture.is_none() {
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                src.GetDesc(&mut desc);

                desc.Usage = D3D11_USAGE_STAGING;
                desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                desc.BindFlags = D3D11_BIND_FLAG(0).0 as u32;
                desc.MiscFlags = D3D11_RESOURCE_MISC_FLAG(0).0 as u32;
                desc.MipLevels = 1;
                desc.ArraySize = 1;
                desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;

                let mut staging = None;
                self.d3d_device.CreateTexture2D(&desc, None, Some(&mut staging))?;
                self.staging_texture = staging;
            }

            let staging = self.staging_texture.as_ref().unwrap();
            
            let src_resource: windows::Win32::Graphics::Direct3D11::ID3D11Resource = src.cast()?;
            let dst_resource: windows::Win32::Graphics::Direct3D11::ID3D11Resource = staging.cast()?;

            self.d3d_context.CopyResource(&dst_resource, &src_resource);
            Ok(())
        }
    }

    unsafe fn read_staging_to_buffer(&self, out_buffer: &mut Vec<u8>) -> Result<()> {
        unsafe {
            let staging = self.staging_texture.as_ref().context("No staging texture")?;
            let dst_resource: windows::Win32::Graphics::Direct3D11::ID3D11Resource = staging.cast()?;

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.d3d_context.Map(
                &dst_resource,
                0,
                D3D11_MAP_READ,
                0,
                Some(&mut mapped),
            )?;

            let pitch = mapped.RowPitch as usize;
            let expected_pitch = (self.width * 4) as usize;
            let expected_size = expected_pitch * (self.height as usize);

            out_buffer.resize(expected_size, 0);

            let data = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), pitch * self.height as usize);

            if pitch == expected_pitch {
                out_buffer.copy_from_slice(&data[0..expected_size]);
            } else {
                for y in 0..(self.height as usize) {
                    let src_start = y * pitch;
                    let src_end = src_start + expected_pitch;
                    let dst_start = y * expected_pitch;
                    let dst_end = dst_start + expected_pitch;
                    out_buffer[dst_start..dst_end].copy_from_slice(&data[src_start..src_end]);
                }
            }

            self.d3d_context.Unmap(&dst_resource, 0);
            Ok(())
        }
    }
}

/// Check if the Windows system cursor is currently visible.
/// Returns false during 3D gaming (first-person mouse capture) when the cursor is hidden.
pub fn is_cursor_showing() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorInfo, CURSORINFO, CURSOR_SHOWING};
    unsafe {
        let mut ci = CURSORINFO {
            cbSize: std::mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if GetCursorInfo(&mut ci).is_err() {
            return false;
        }
        (ci.flags.0 & CURSOR_SHOWING.0) != 0
    }
}

/// Draw the Windows system cursor onto a BGRA pixel buffer at its current screen position.
/// Uses a lightweight 128x128 GDI DIB section (~64 KB) instead of allocating and copying
/// the entire 4.2 MB full-screen framebuffer.
pub fn draw_cursor_on_bgra(buffer: &mut [u8], width: u32, height: u32) {
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
        SelectObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorInfo, GetIconInfo, DrawIconEx, CURSORINFO, CURSOR_SHOWING,
        DI_NORMAL, ICONINFO,
    };

    unsafe {
        // 1. Get cursor info (position + handle)
        let mut ci = CURSORINFO {
            cbSize: std::mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if GetCursorInfo(&mut ci).is_err() || (ci.flags.0 & CURSOR_SHOWING.0 == 0) {
            return;
        }

        // 2. Get cursor hotspot
        let mut ii: ICONINFO = std::mem::zeroed();
        if GetIconInfo(ci.hCursor.into(), &mut ii).is_err() {
            return;
        }
        let cursor_x = ci.ptScreenPos.x - ii.xHotspot as i32;
        let cursor_y = ci.ptScreenPos.y - ii.yHotspot as i32;

        // Clean up GDI bitmap objects returned by GetIconInfo
        if !ii.hbmMask.is_invalid() { let _ = DeleteObject(ii.hbmMask.into()); }
        if !ii.hbmColor.is_invalid() { let _ = DeleteObject(ii.hbmColor.into()); }

        const CURSOR_BOX: i32 = 128;
        if cursor_x >= width as i32 || cursor_y >= height as i32
            || cursor_x + CURSOR_BOX <= 0 || cursor_y + CURSOR_BOX <= 0
        {
            return;
        }

        let start_x = cursor_x.max(0);
        let start_y = cursor_y.max(0);
        let end_x = (cursor_x + CURSOR_BOX).min(width as i32);
        let end_y = (cursor_y + CURSOR_BOX).min(height as i32);
        let box_w = (end_x - start_x) as usize;

        // 3. Create a small 128x128 memory DC backed by DIB section (64 KB)
        let hdc_screen = GetDC(None);
        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: CURSOR_BOX,
                biHeight: -CURSOR_BOX, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let hbm = CreateDIBSection(
            Some(hdc_mem),
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            None,
            0,
        );

        if let Ok(hbm) = hbm {
            let old_bm = SelectObject(hdc_mem, hbm.into());
            let dib_ptr = bits_ptr as *mut u8;
            let stride = (width * 4) as usize;
            let dib_stride = (CURSOR_BOX * 4) as usize;

            // Copy only the 128x128 bounding box from screen buffer into the DIB
            for y in start_y..end_y {
                let dib_y = (y - cursor_y) as usize;
                let dib_x = (start_x - cursor_x) as usize;
                let src_offset = (y as usize) * stride + (start_x as usize) * 4;
                let dst_offset = dib_y * dib_stride + dib_x * 4;
                std::ptr::copy_nonoverlapping(
                    buffer.as_ptr().add(src_offset),
                    dib_ptr.add(dst_offset),
                    box_w * 4,
                );
            }

            // Draw cursor icon onto the DIB with alpha blending
            let _ = DrawIconEx(
                hdc_mem,
                0,
                0,
                ci.hCursor.into(),
                0, 0, 0,
                None,
                DI_NORMAL,
            );

            // Copy composited sub-rectangle back to screen buffer
            for y in start_y..end_y {
                let dib_y = (y - cursor_y) as usize;
                let dib_x = (start_x - cursor_x) as usize;
                let dst_offset = (y as usize) * stride + (start_x as usize) * 4;
                let src_offset = dib_y * dib_stride + dib_x * 4;
                std::ptr::copy_nonoverlapping(
                    dib_ptr.add(src_offset),
                    buffer.as_mut_ptr().add(dst_offset),
                    box_w * 4,
                );
            }

            SelectObject(hdc_mem, old_bm);
            let _ = DeleteObject(hbm.into());
        }

        let _ = DeleteDC(hdc_mem);
        let _ = ReleaseDC(None, hdc_screen);
    }
}
