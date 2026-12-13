//! Fast Windows desktop capture via GDI `BitBlt`.
//!
//! `xcap` on this machine was spending multiple seconds per shot; GDI BitBlt of
//! a monitor DC is typically tens of milliseconds and is what WeChat-style
//! tools historically used for the "freeze" frame.

use image::RgbaImage;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
    SRCCOPY,
};

/// Capture the physical-pixel rectangle `(x, y, w, h)` from the virtual screen.
pub fn capture_rect_bgra(x: i32, y: i32, w: i32, h: i32) -> Result<RgbaImage, String> {
    if w <= 0 || h <= 0 {
        return Err(format!("Invalid capture size {w}x{h}"));
    }
    let width = w as u32;
    let height = h as u32;

    unsafe {
        let hdc_screen = GetDC(std::ptr::null_mut());
        if hdc_screen.is_null() {
            return Err("GetDC(NULL) failed".into());
        }

        let hdc_mem = CreateCompatibleDC(hdc_screen);
        if hdc_mem.is_null() {
            ReleaseDC(std::ptr::null_mut(), hdc_screen);
            return Err("CreateCompatibleDC failed".into());
        }

        let hbmp = CreateCompatibleBitmap(hdc_screen, w, h);
        if hbmp.is_null() {
            DeleteDC(hdc_mem);
            ReleaseDC(std::ptr::null_mut(), hdc_screen);
            return Err("CreateCompatibleBitmap failed".into());
        }

        let old = SelectObject(hdc_mem, hbmp as HGDIOBJ);
        let blit_ok = BitBlt(hdc_mem, 0, 0, w, h, hdc_screen, x, y, SRCCOPY);
        if blit_ok == 0 {
            SelectObject(hdc_mem, old);
            DeleteObject(hbmp as HGDIOBJ);
            DeleteDC(hdc_mem);
            ReleaseDC(std::ptr::null_mut() as HWND, hdc_screen);
            return Err("BitBlt failed".into());
        }

        // Bottom-up BGRA DIB.
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB as u32,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [std::mem::zeroed()],
        };

        let mut bgra = vec![0u8; (width as usize) * (height as usize) * 4];
        let got = GetDIBits(
            hdc_mem,
            hbmp,
            0,
            height,
            bgra.as_mut_ptr() as *mut _,
            &mut info,
            DIB_RGB_COLORS,
        );

        SelectObject(hdc_mem, old);
        DeleteObject(hbmp as HGDIOBJ);
        DeleteDC(hdc_mem);
        ReleaseDC(std::ptr::null_mut() as HWND, hdc_screen);

        if got == 0 {
            return Err("GetDIBits failed".into());
        }

        // BGRA → RGBA
        for px in bgra.chunks_exact_mut(4) {
            px.swap(0, 2);
        }

        RgbaImage::from_raw(width, height, bgra)
            .ok_or_else(|| "Failed to build RgbaImage from GDI buffer".to_string())
    }
}
