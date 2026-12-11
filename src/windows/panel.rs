#[path = "popup.rs"]
pub(super) mod popup;

use super::{
    view::{PanelService, percent_text},
    wide,
};
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, POINT, SIZE},
        Graphics::{Gdi::*, GdiPlus::*},
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            WindowsAndMessaging::{
                SPI_GETHIGHCONTRAST, SystemParametersInfoW, ULW_ALPHA, UpdateLayeredWindow,
            },
        },
    },
    w,
};

// Top-down premultiplied BGRA, shared by the GDI+ bitmap and the layered window.
const PARGB: i32 = 0x000e200b;
const ICON_SIZE: usize = 48;
// Consecutive 48×48 alpha masks rendered from extension/{claude,codex}-symbolic.svg.
const ICONS: &[u8; 2 * ICON_SIZE * ICON_SIZE] = include_bytes!("panel-icons.alpha");

#[derive(Clone, Copy, PartialEq)]
struct Colors {
    foreground: u32,
    background: u32,
    logos: [u32; 2],
    weekly: u32,
}

impl Colors {
    fn taskbar() -> Self {
        let mut contrast = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        let high_contrast = unsafe {
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                contrast.cbSize,
                (&raw mut contrast).cast(),
                0,
            )
        } != 0
            && contrast.dwFlags & HCF_HIGHCONTRASTON != 0;
        if high_contrast {
            let system = |color| {
                let bgr = unsafe { GetSysColor(color) };
                0xff000000 | (bgr & 0xff) << 16 | (bgr & 0xff00) | (bgr >> 16)
            };
            let foreground = system(COLOR_WINDOWTEXT);
            return Self {
                foreground,
                background: system(COLOR_WINDOW),
                logos: [foreground; 2],
                weekly: foreground,
            };
        }

        let mut light: u32 = 0;
        let mut bytes = size_of::<u32>() as u32;
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                w!("SystemUsesLightTheme"),
                RRF_RT_REG_DWORD,
                null_mut(),
                (&raw mut light).cast(),
                &mut bytes,
            );
        }
        let (foreground, logos, weekly) = if light == 0 {
            (0xfff2f3f5, [0xffdf916c, 0xffadc9ea], 0xff82dbc9)
        } else {
            (0xff1d1d1f, [0xff983c19, 0xff2c5c8d], 0xff087061)
        };
        Self {
            foreground,
            // A nonzero alpha lets the whole panel surface receive clicks.
            background: 0x01000000,
            logos,
            weekly,
        }
    }
}

#[derive(PartialEq)]
struct Frame {
    services: [PanelService; 2],
    colors: Colors,
    mode: usize,
    dpi: u32,
    height: i32,
}

pub(super) struct Panel {
    token: usize,
    cached: RefCell<Option<(Frame, i32)>>,
}

impl Panel {
    pub fn new() -> Option<Self> {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            ..Default::default()
        };
        let mut token = 0;
        (unsafe { GdiplusStartup(&mut token, &input, null_mut()) } == Ok).then(|| Self {
            token,
            cached: RefCell::default(),
        })
    }

    pub fn update(
        &self,
        window: HWND,
        services: [PanelService; 2],
        mode: usize,
        dpi: u32,
        height: i32,
    ) -> Option<i32> {
        let frame = Frame {
            services,
            mode,
            dpi,
            height,
            colors: Colors::taskbar(),
        };
        if let Some((previous, width)) = self.cached.borrow().as_ref() {
            if previous == &frame {
                return Some(*width);
            }
        }
        let scale = dpi as f32 / 96.0;
        let surface = Surface::new((384.0 * scale).ceil() as i32, height)?;
        let width = surface.draw(&frame, scale)?;
        surface.present(window, width, height)?;
        self.cached.replace(Some((frame, width)));
        Some(width)
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        unsafe { GdiplusShutdown(self.token) };
    }
}

struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    original: HGDIOBJ,
    pixels: *mut u8,
    width: i32,
}

impl Surface {
    fn new(width: i32, height: i32) -> Option<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return None;
            }
            let mut pixels = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
            if bitmap.is_null() {
                DeleteDC(dc);
                return None;
            }
            let original = SelectObject(dc, bitmap);
            if original.is_null() {
                DeleteObject(bitmap);
                DeleteDC(dc);
                return None;
            }
            Some(Self {
                dc,
                bitmap,
                original,
                pixels: pixels.cast(),
                width,
            })
        }
    }

    fn draw(&self, frame: &Frame, scale: f32) -> Option<i32> {
        let bitmap = Resource::new(GdipDisposeImage, |out| unsafe {
            GdipCreateBitmapFromScan0(
                self.width,
                frame.height,
                self.width * 4,
                PARGB,
                self.pixels,
                out.cast(),
            )
        })?;
        let graphics = Resource::new(GdipDeleteGraphics, |out| unsafe {
            GdipGetImageGraphicsContext(bitmap.ptr, out)
        })?;
        unsafe {
            GdipGraphicsClear(graphics.ptr, frame.colors.background);
            GdipSetSmoothingMode(graphics.ptr, SmoothingModeAntiAlias);
            GdipSetInterpolationMode(graphics.ptr, InterpolationModeHighQualityBicubic);
            GdipSetTextRenderingHint(graphics.ptr, TextRenderingHintAntiAliasGridFit);
            GdipScaleWorldTransform(graphics.ptr, scale, scale, MatrixOrderPrepend);
        }
        let height = frame.height as f32 / scale;
        let font_size = if frame.mode == 1 {
            ((height - 2.0) / 2.7).floor().clamp(8.0, 13.0)
        } else {
            12.0
        };
        let font_name = if frame.mode == 1 {
            w!("Consolas")
        } else {
            w!("Segoe UI")
        };
        let regular = Text::new(font_name, font_size, FontStyleRegular)?;
        let bold = Text::new(font_name, font_size, FontStyleBold)?;
        let canvas = Canvas {
            graphics: graphics.ptr,
            foreground: frame.colors.foreground,
            regular,
            bold,
        };
        let mut x = 4.0;
        for (index, service) in frame.services.iter().enumerate() {
            let ink = frame.colors.logos[index];
            let middle = height / 2.0;
            let stale = service.stale.iter().any(|&value| value);
            match frame.mode {
                2 => {
                    let size = (height - 4.0).clamp(16.0, 40.0);
                    canvas.rings(
                        x + size / 2.0,
                        middle,
                        size,
                        service.values,
                        [canvas.foreground, frame.colors.weekly],
                    );
                    canvas.logo(index, ink, x + size / 2.0, middle, (size * 0.43).round());
                    if stale {
                        canvas.clock(x + size, middle + size / 2.0, size);
                    }
                    x += size;
                }
                1 => {
                    let size = (height - 6.0).clamp(14.0, 22.0);
                    canvas.logo(index, ink, x + size / 2.0, middle, size);
                    x += size + 6.0;
                    for (row, key) in ["H", "W"].into_iter().enumerate() {
                        let y = if row == 0 { middle / 2.0 } else { middle * 1.5 };
                        canvas.text(&canvas.regular, key, x, y, canvas.foreground);
                        let amount = service.values[row].map_or_else(|| "—".into(), percent_text);
                        let width = canvas.bold.width(canvas.graphics, &amount);
                        canvas.text(
                            &canvas.bold,
                            &amount,
                            x + 44.0 - width,
                            y,
                            canvas.foreground,
                        );
                        if service.stale[row] {
                            canvas.text(&canvas.regular, "*", x + 44.0, y, canvas.foreground);
                        }
                    }
                    x += 52.0;
                }
                _ => {
                    let left = x;
                    let amounts: Vec<_> = service
                        .values
                        .into_iter()
                        .flatten()
                        .map(percent_text)
                        .collect();
                    let mut parts: Vec<_> = amounts.iter().map(String::as_str).collect();
                    if parts.is_empty() {
                        parts.push("—");
                    }
                    let separator_width = canvas.regular.width(canvas.graphics, "/") + 8.0;
                    let values_width = parts
                        .iter()
                        .map(|part| canvas.bold.width(canvas.graphics, part))
                        .sum::<f32>()
                        + (parts.len() - 1) as f32 * separator_width;
                    let flags_width = canvas.flags_width(&service.flags);
                    let size = (height - 6.0).clamp(14.0, 18.0);
                    let width = 6.0 + size + 4.0 + values_width + flags_width + 6.0;
                    let capsule_height = (height - 2.0).min(22.0);
                    canvas.rounded(
                        left,
                        middle - capsule_height / 2.0,
                        width,
                        capsule_height,
                        6.0,
                        0x2e808080,
                    );
                    canvas.logo(index, ink, left + 6.0 + size / 2.0, middle, size);
                    if stale {
                        canvas.clock(left + 6.0 + size, middle + size / 2.0, size);
                    }
                    x += 6.0 + size + 4.0;
                    for (part, value) in parts.iter().enumerate() {
                        if part != 0 {
                            canvas.text(&canvas.regular, "/", x + 4.0, middle, canvas.foreground);
                            x += separator_width;
                        }
                        x += canvas.text(&canvas.bold, value, x, middle, canvas.foreground);
                    }
                    canvas.flags(&service.flags, x, middle);
                    x = left + width + 6.0;
                    continue;
                }
            }
            let flag_y = if frame.mode == 1 {
                middle * 1.5
            } else {
                middle
            };
            canvas.flags(&service.flags, x, flag_y);
            x += canvas.flags_width(&service.flags) + 6.0;
        }
        unsafe { GdipFlush(graphics.ptr, FlushIntentionSync) };
        let width = ((x - 2.0) * scale).ceil() as i32;
        (width <= self.width).then_some(width)
    }

    fn present(&self, window: HWND, width: i32, height: i32) -> Option<()> {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        let size = SIZE {
            cx: width,
            cy: height,
        };
        (unsafe {
            UpdateLayeredWindow(
                window,
                null_mut(),
                null(),
                &size,
                self.dc,
                &POINT::default(),
                0,
                &blend,
                ULW_ALPHA,
            )
        } != 0)
            .then_some(())
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.original);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

struct Resource<T> {
    ptr: *mut T,
    free: unsafe extern "system" fn(*mut T) -> Status,
}

impl<T> Resource<T> {
    fn new(
        free: unsafe extern "system" fn(*mut T) -> Status,
        create: impl FnOnce(*mut *mut T) -> Status,
    ) -> Option<Self> {
        let mut ptr = null_mut();
        (create(&mut ptr) == Ok).then_some(Self { ptr, free })
    }
}

impl<T> Drop for Resource<T> {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { (self.free)(self.ptr) };
        }
    }
}

struct Text {
    font: Resource<GpFont>,
    format: Resource<GpStringFormat>,
}

impl Text {
    fn new(name: *const u16, size: f32, style: i32) -> Option<Self> {
        let family = Resource::new(GdipDeleteFontFamily, |out| unsafe {
            GdipCreateFontFamilyFromName(name, null_mut(), out)
        })
        .or_else(|| {
            Resource::new(GdipDeleteFontFamily, |out| unsafe {
                GdipGetGenericFontFamilySansSerif(out)
            })
        })?;
        let font = Resource::new(GdipDeleteFont, |out| unsafe {
            GdipCreateFont(family.ptr, size, style, UnitPixel, out)
        })?;
        let format = Resource::new(GdipDeleteStringFormat, |out| unsafe {
            GdipStringFormatGetGenericTypographic(out)
        })?;
        Some(Self { font, format })
    }

    fn measure(&self, graphics: *mut GpGraphics, value: &[u16]) -> RectF {
        let mut bounds = RectF::default();
        unsafe {
            GdipMeasureString(
                graphics,
                value.as_ptr(),
                -1,
                self.font.ptr,
                &RectF::default(),
                self.format.ptr,
                &mut bounds,
                null_mut(),
                null_mut(),
            );
        }
        bounds
    }

    fn width(&self, graphics: *mut GpGraphics, value: &str) -> f32 {
        self.measure(graphics, &wide(value)).Width.ceil()
    }
}

struct Canvas {
    graphics: *mut GpGraphics,
    foreground: u32,
    regular: Text,
    bold: Text,
}

impl Canvas {
    fn text(&self, text: &Text, value: &str, x: f32, y: f32, color: u32) -> f32 {
        let value = wide(value);
        let bounds = text.measure(self.graphics, &value);
        if let Some(brush) = brush(color) {
            unsafe {
                GdipDrawString(
                    self.graphics,
                    value.as_ptr(),
                    -1,
                    text.font.ptr,
                    &RectF {
                        X: x,
                        Y: y - bounds.Height / 2.0,
                        Width: 0.0,
                        Height: 0.0,
                    },
                    text.format.ptr,
                    brush.ptr,
                );
            }
        }
        bounds.Width.ceil()
    }

    fn rounded(&self, x: f32, y: f32, width: f32, height: f32, radius: f32, color: u32) {
        let Some(brush) = brush(color) else { return };
        if radius <= 0.0 {
            unsafe { GdipFillRectangle(self.graphics, brush.ptr, x, y, width, height) };
            return;
        }
        if let Some(path) = Resource::new(GdipDeletePath, |out| unsafe {
            GdipCreatePath(FillModeAlternate, out)
        }) {
            let d = radius * 2.0;
            unsafe {
                GdipAddPathArc(path.ptr, x, y, d, d, 180.0, 90.0);
                GdipAddPathArc(path.ptr, x + width - d, y, d, d, 270.0, 90.0);
                GdipAddPathArc(path.ptr, x + width - d, y + height - d, d, d, 0.0, 90.0);
                GdipAddPathArc(path.ptr, x, y + height - d, d, d, 90.0, 90.0);
                GdipClosePathFigure(path.ptr);
                GdipFillPath(self.graphics, brush.ptr, path.ptr);
            }
        }
    }

    fn logo(&self, index: usize, color: u32, x: f32, y: f32, size: f32) {
        let offset = index * ICON_SIZE * ICON_SIZE;
        let mask = &ICONS[offset..offset + ICON_SIZE * ICON_SIZE];
        let channel =
            |shift: u32, alpha: u8| (((color >> shift & 255) * u32::from(alpha) + 127) / 255) as u8;
        let pixels: Vec<_> = mask
            .iter()
            .flat_map(|&a| [channel(0, a), channel(8, a), channel(16, a), a])
            .collect();
        if let Some(icon) = Resource::new(GdipDisposeImage, |out| unsafe {
            GdipCreateBitmapFromScan0(
                ICON_SIZE as i32,
                ICON_SIZE as i32,
                (ICON_SIZE * 4) as i32,
                PARGB,
                pixels.as_ptr(),
                out.cast(),
            )
        }) {
            unsafe {
                GdipDrawImageRect(
                    self.graphics,
                    icon.ptr,
                    x - size / 2.0,
                    y - size / 2.0,
                    size,
                    size,
                )
            };
        }
    }

    fn clock(&self, right: f32, bottom: f32, size: f32) {
        let side = (size / 3.0).round().max(9.0);
        self.rounded(
            right - side,
            bottom - side,
            side,
            side,
            side / 2.0,
            0xff3b3b40,
        );
        if let Some(pen) = pen(0xfff2f3f5, 1.0) {
            let x = right - side / 2.0;
            let y = bottom - side / 2.0;
            unsafe {
                GdipDrawLine(self.graphics, pen.ptr, x, y, x, y - side / 3.0);
                GdipDrawLine(self.graphics, pen.ptr, x, y, x + side / 3.0, y);
            }
        }
    }

    fn rings(&self, x: f32, y: f32, size: f32, values: [Option<f64>; 2], colors: [u32; 2]) {
        let scale = size / 44.0;
        for ((radius, color), value) in [20.0, 15.5].into_iter().zip(colors).zip(values) {
            let radius = radius * scale;
            let diameter = radius * 2.0;
            let alpha = if value.is_some() { 0x47 } else { 0xa3 };
            if let Some(track) = pen((self.foreground & 0xffffff) | alpha << 24, 2.8 * scale) {
                unsafe {
                    if value.is_none() {
                        GdipSetPenDashArray(track.ptr, [3.0 / 2.8; 2].as_ptr(), 2);
                    }
                    GdipDrawArc(
                        self.graphics,
                        track.ptr,
                        x - radius,
                        y - radius,
                        diameter,
                        diameter,
                        -90.0,
                        360.0,
                    );
                }
            }
            if let Some(amount) = value.filter(|&amount| amount > 0.0) {
                if let Some(progress) = pen(color, 2.8 * scale) {
                    unsafe {
                        GdipSetPenStartCap(progress.ptr, LineCapRound);
                        GdipSetPenEndCap(progress.ptr, LineCapRound);
                        GdipDrawArc(
                            self.graphics,
                            progress.ptr,
                            x - radius,
                            y - radius,
                            diameter,
                            diameter,
                            -90.0,
                            amount.min(100.0) as f32 * 3.6,
                        );
                    }
                }
            }
        }
    }

    fn flags_width(&self, flags: &str) -> f32 {
        flags
            .chars()
            .map(|flag| self.bold.width(self.graphics, &flag.to_string()) + 6.0)
            .sum()
    }

    fn flags(&self, flags: &str, mut x: f32, y: f32) {
        for flag in flags.chars() {
            let flag = flag.to_string();
            let width = self.bold.width(self.graphics, &flag) + 4.0;
            x += 2.0;
            self.rounded(x, y - 7.0, width, 14.0, 4.0, 0xffe5a50a);
            self.text(&self.bold, &flag, x + 2.0, y, 0xff241f31);
            x += width;
        }
    }
}

fn brush(color: u32) -> Option<Resource<GpBrush>> {
    Resource::new(GdipDeleteBrush, |out| unsafe {
        GdipCreateSolidFill(color, out.cast())
    })
}

fn pen(color: u32, width: f32) -> Option<Resource<GpPen>> {
    Resource::new(GdipDeletePen, |out| unsafe {
        GdipCreatePen1(color, width, UnitWorld, out)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_panel_style_draws_on_a_transparent_surface() {
        let _panel = Panel::new().unwrap();
        for (dpi, height) in [(96, 44), (144, 66)] {
            let mut frame = Frame {
                services: [
                    PanelService {
                        values: [Some(99.9), Some(0.01)],
                        stale: [true, false],
                        flags: "F".into(),
                    },
                    PanelService {
                        values: [None, Some(100.0)],
                        stale: [false; 2],
                        flags: String::new(),
                    },
                ],
                colors: Colors {
                    foreground: 0xfff2f3f5,
                    background: 0x01000000,
                    logos: [0xffdf916c, 0xffadc9ea],
                    weekly: 0xff82dbc9,
                },
                mode: 0,
                dpi,
                height,
            };
            let scale = dpi as f32 / 96.0;
            let surface = Surface::new((384.0 * scale) as i32, height).unwrap();
            for mode in 0..3 {
                frame.mode = mode;
                let width = surface.draw(&frame, scale).unwrap();
                assert!((60.0..320.0).contains(&(width as f32 / scale)));
                let bytes = unsafe {
                    std::slice::from_raw_parts(
                        surface.pixels,
                        (surface.width * height * 4) as usize,
                    )
                };
                assert_eq!(&bytes[..4], &[0, 0, 0, 1]);
                let colors = bytes.chunks_exact(4);
                for logo in frame.colors.logos {
                    let [blue, green, red, _] = logo.to_le_bytes();
                    assert!(
                        colors.clone().any(|pixel| {
                            pixel[3] > 128
                                && (i32::from(pixel[2]) * 255 / i32::from(pixel[3])
                                    - i32::from(red))
                                .abs()
                                    < 10
                                && (i32::from(pixel[1]) * 255 / i32::from(pixel[3])
                                    - i32::from(green))
                                .abs()
                                    < 10
                                && (i32::from(pixel[0]) * 255 / i32::from(pixel[3])
                                    - i32::from(blue))
                                .abs()
                                    < 10
                        }),
                        "no logo {logo:x} in mode {mode} at {dpi} dpi"
                    );
                }
            }
        }
    }
}
