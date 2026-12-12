//! Het icoon in het systeemvak, in code getekend: een schijf met een
//! statuslampje. Zo is er geen resourcebestand nodig.

use std::ffi::c_void;

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, ICONINFO};

const SIZE: i32 = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Niets gekoppeld.
    Idle,
    /// Bezig met koppelen of ontkoppelen.
    Busy,
    /// Minstens één schijf gekoppeld.
    Connected,
    /// Laatste poging mislukte.
    Error,
}

/// Maakt het icoon voor een status. Geeft `None` als Windows het weigert.
pub fn make(status: Status) -> Option<native_windows_gui::Icon> {
    let led = match status {
        Status::Idle => None,
        Status::Busy => Some([0xF5, 0xA6, 0x23]),
        Status::Connected => Some([0x2E, 0xB8, 0x5C]),
        Status::Error => Some([0xE0, 0x3E, 0x3E]),
    };
    let body = if status == Status::Idle {
        [0x8A, 0x93, 0x9E]
    } else {
        [0x2F, 0x6F, 0xD6]
    };
    let pixels = draw(body, led);
    let handle = unsafe { create_icon(&pixels)? };
    let mut icon = native_windows_gui::Icon::default();
    icon.handle = handle.cast();
    Some(icon)
}

/// Tekent het icoon als BGRA met voorvermenigvuldigde alfa, van boven naar beneden.
fn draw(body: [u8; 3], led: Option<[u8; 3]>) -> Vec<u8> {
    let mut out = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            // 4x4 steekproeven per pixel voor zachte randen.
            let mut acc = [0f32; 4];
            for sy in 0..4 {
                for sx in 0..4 {
                    let px = x as f32 + (sx as f32 + 0.5) / 4.0;
                    let py = y as f32 + (sy as f32 + 0.5) / 4.0;
                    if let Some(rgb) = sample(px, py, body, led) {
                        for c in 0..3 {
                            acc[c] += f32::from(rgb[c]);
                        }
                        acc[3] += 1.0;
                    }
                }
            }
            let alpha = acc[3] / 16.0;
            let i = ((y * SIZE + x) * 4) as usize;
            if acc[3] > 0.0 {
                // RGB gemiddeld over de geraakte steekproeven, dan maal alfa.
                for c in 0..3 {
                    let v = acc[c] / acc[3] * alpha;
                    out[i + 2 - c] = v.round() as u8;
                }
                out[i + 3] = (alpha * 255.0).round() as u8;
            }
        }
    }
    out
}

/// Kleur op een punt, of `None` als het transparant is.
fn sample(x: f32, y: f32, body: [u8; 3], led: Option<[u8; 3]>) -> Option<[u8; 3]> {
    if let Some(color) = led {
        let (dx, dy) = (x - 24.5, y - 21.5);
        let d = (dx * dx + dy * dy).sqrt();
        if d <= 4.5 {
            return Some(if d <= 3.2 { color } else { [0xFF, 0xFF, 0xFF] });
        }
    }
    if in_rounded_rect(x, y, 2.0, 8.0, 30.0, 25.0, 4.0) {
        // Lichte streep over de schijf.
        if (14.5..16.5).contains(&y) && (6.0..18.0).contains(&x) {
            return Some([0xFF, 0xFF, 0xFF]);
        }
        return Some(body);
    }
    None
}

fn in_rounded_rect(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> bool {
    if x < x0 || x > x1 || y < y0 || y > y1 {
        return false;
    }
    let cx = x.clamp(x0 + r, x1 - r);
    let cy = y.clamp(y0 + r, y1 - r);
    let (dx, dy) = (x - cx, y - cy);
    dx * dx + dy * dy <= r * r
}

unsafe fn create_icon(bgra: &[u8]) -> Option<*mut c_void> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE,
            // Negatief: van boven naar beneden.
            biHeight: -SIZE,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let color =
        unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) }.ok()?;
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(color.into());
        }
        return None;
    }
    unsafe { std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits.cast::<u8>(), bgra.len()) };
    // Het masker telt niet mee bij 32-bits iconen met alfa, maar moet bestaan.
    let mask_bits = vec![0u8; (SIZE * SIZE / 8) as usize];
    let mask = unsafe { CreateBitmap(SIZE, SIZE, 1, 1, Some(mask_bits.as_ptr().cast())) };
    let info = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask,
        hbmColor: color,
    };
    let icon = unsafe { CreateIconIndirect(&info) };
    unsafe {
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
    }
    icon.ok().map(|h| h.0)
}
