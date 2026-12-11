use super::{Canvas, Colors, Resource, Surface, Text, brush, pen};
use crate::windows::{
    self,
    view::{DetailRow, DetailService, Display, SERVICES},
};
use serde_json::Value;
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{Gdi::*, GdiPlus::*},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_HOTLIGHT, ODS_NOFOCUSRECT, ODS_SELECTED},
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Input::KeyboardAndMouse::{
                GetFocus, SetActiveWindow, SetFocus, VK_DOWN, VK_ESCAPE, VK_NEXT, VK_PRIOR,
                VK_RETURN, VK_TAB, VK_UP,
            },
            WindowsAndMessaging::*,
        },
    },
    w,
};

const CLASS: *const u16 = w!("AIUsageTrayDetails");
const TITLE: *const u16 = w!("사용 한도");
const REFRESH: usize = 1;
const SETTINGS: usize = 2;
const PADDING: f32 = 20.0;
const HEADER: f32 = 64.0;
const TIP: f32 = 8.0;

#[derive(Clone, Copy, PartialEq)]
enum Style {
    Meters,
    List,
    Columns,
    Cards,
}

impl Style {
    fn for_display(display: Display) -> Self {
        match display.layout {
            1 => Self::List,
            3 => Self::Columns,
            4 => Self::Cards,
            0 if display.panel != 2 => Self::List,
            _ => Self::Meters,
        }
    }
}

#[derive(PartialEq)]
struct Content {
    services: [DetailService; 2],
    notice: String,
    style: Style,
}

impl Content {
    fn new(state: &Value, display: Display, now: f64) -> Self {
        Self {
            services: SERVICES.map(|(key, name)| DetailService::new(name, &state[key], now)),
            notice: state["notice"]
                .as_str()
                .unwrap_or_default()
                .replace('\n', " "),
            style: Style::for_display(display),
        }
    }

    fn column_height(&self, service: &DetailService) -> f32 {
        (if self.style == Style::Cards {
            153.0
        } else {
            47.0
        }) + service.rows.len() as f32 * 39.0
    }

    fn stacked_cards(&self, width: f32) -> bool {
        width < 420.0
    }

    fn meter_rows<'a>(
        &self,
        service: &'a DetailService,
    ) -> impl Iterator<Item = (&'a DetailRow, f32)> {
        let show_placeholders = self.style == Style::List;
        service
            .rows
            .iter()
            .filter(move |row| show_placeholders || row.value.is_some() || !row.note.is_empty())
            .map(|row| (row, if row.model { 24.0 } else { 28.0 }))
    }

    fn body_height(&self, width: f32) -> f32 {
        let mut height: f32 = match self.style {
            Style::Cards | Style::Columns => {
                let [first, second] = self
                    .services
                    .each_ref()
                    .map(|service| self.column_height(service));
                if self.stacked_cards(width) {
                    first + second + 10.0
                } else {
                    first.max(second)
                }
            }
            Style::List | Style::Meters => {
                self.services
                    .iter()
                    .map(|service| {
                        26.0 + self
                            .meter_rows(service)
                            .map(|(_, height)| height)
                            .sum::<f32>()
                    })
                    .sum::<f32>()
                    + 17.0
            }
        };
        if !self.notice.is_empty() {
            height += 26.0;
        }
        height
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Placement {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    scale: f32,
    arrow_x: f32,
    arrow_above: bool,
}

impl Placement {
    fn new(anchor: &RECT, content: &Content) -> Option<Self> {
        let monitor = unsafe { MonitorFromRect(anchor, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
            return None;
        }
        let (mut dpi, mut vertical_dpi) = (96, 96);
        unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut vertical_dpi) };
        let scale = dpi.max(96) as f32 / 96.0;
        Some(Self::fit(&info.rcWork, anchor, content, scale))
    }

    fn fit(work: &RECT, anchor: &RECT, content: &Content, scale: f32) -> Self {
        let px = |value: f32| (value * scale).round() as i32;
        let center = (anchor.left + anchor.right) / 2;
        let edge = px(8.0);
        let gap = px(5.0);
        let left = work.left + edge;
        let right = (work.right - edge).max(left + 1);
        let top = work.top + edge;
        let bottom = (work.bottom - edge).max(top + 1);
        let width = px(478.0).min(right - left);
        let logical_width = width as f32 / scale;
        let above_end = (anchor.top - gap).clamp(top, bottom);
        let below_start = (anchor.bottom + gap).clamp(top, bottom);
        let above = above_end - top;
        let below = bottom - below_start;
        let full_height = px(HEADER + content.body_height(logical_width) + PADDING + TIP);
        let arrow_above = above < full_height && below > above;
        let height = full_height
            .min(if arrow_above { below } else { above })
            .max(1);
        let x = (center - width / 2).clamp(left, right - width);
        let arrow_x = ((center - x) as f32 / scale).clamp(22.0, (logical_width - 22.0).max(22.0));
        Self {
            x,
            y: if arrow_above {
                below_start
            } else {
                above_end - height
            },
            width,
            height,
            scale,
            arrow_x,
            arrow_above,
        }
    }

    fn px(self, value: f32) -> i32 {
        (value * self.scale).round() as i32
    }
    fn body_top(self) -> f32 {
        if self.arrow_above { TIP } else { 0.0 }
    }
    fn body_bottom(self) -> f32 {
        self.body_top() + self.height as f32 / self.scale - TIP
    }
    fn width(self) -> f32 {
        self.width as f32 / self.scale
    }

    fn tip(self) -> [PointF; 3] {
        let edge = if self.arrow_above {
            self.body_top()
        } else {
            self.body_bottom()
        };
        let direction = if self.arrow_above { -1.0 } else { 1.0 };
        [
            PointF {
                X: self.arrow_x - 8.0,
                Y: edge - direction,
            },
            PointF {
                X: self.arrow_x,
                Y: edge + direction * TIP,
            },
            PointF {
                X: self.arrow_x + 8.0,
                Y: edge - direction,
            },
        ]
    }

    fn apply_region(self, window: HWND) {
        let points = self.tip().map(|p| POINT {
            x: self.px(p.X),
            y: self.px(p.Y),
        });
        unsafe {
            let region = CreateRoundRectRgn(
                0,
                self.px(self.body_top()),
                self.width + 1,
                self.px(self.body_bottom()) + 1,
                self.px(40.0),
                self.px(40.0),
            );
            if region.is_null() {
                return;
            }
            let tip = CreatePolygonRgn(points.as_ptr(), points.len() as i32, WINDING);
            if !tip.is_null() {
                CombineRgn(region, region, tip, RGN_OR);
                DeleteObject(tip);
            }
            if SetWindowRgn(window, region, 1) == 0 {
                DeleteObject(region);
            }
        }
    }
}

struct Open {
    anchor: RECT,
    content: Content,
    placement: Placement,
    scroll: f32,
}

impl Open {
    fn scroll_limit(&self) -> f32 {
        (self.content.body_height(self.placement.width()) + HEADER + PADDING + TIP
            - self.placement.height as f32 / self.placement.scale)
            .max(0.0)
    }
}

pub(in crate::windows) struct Popup {
    window: HWND,
    buttons: [HWND; 2],
    open: Box<RefCell<Option<Open>>>,
}

impl Popup {
    pub fn new(owner: HWND) -> Option<Self> {
        unsafe {
            let module = GetModuleHandleW(null());
            let class = WNDCLASSW {
                style: CS_DROPSHADOW,
                lpfnWndProc: Some(proc),
                hInstance: module,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                lpszClassName: CLASS,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return None;
            }
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                CLASS,
                TITLE,
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                0,
                0,
                owner,
                null_mut(),
                module,
                null(),
            );
            if window.is_null() {
                return None;
            }
            let mut popup = Self {
                window,
                buttons: [null_mut(); 2],
                open: Box::default(),
            };
            SetWindowLongPtrW(window, GWLP_USERDATA, &*popup.open as *const _ as isize);
            let buttons = [
                (REFRESH, w!("사용량 새로고침")),
                (SETTINGS, w!("트레이 설정")),
            ]
            .map(|(id, label)| {
                CreateWindowExW(
                    0,
                    w!("BUTTON"),
                    label,
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
                    0,
                    0,
                    0,
                    0,
                    window,
                    id as _,
                    module,
                    null(),
                )
            });
            if buttons.iter().any(|button| button.is_null()) {
                return None;
            }
            popup.buttons = buttons;
            Some(popup)
        }
    }

    pub fn hide(&self) {
        unsafe { ShowWindow(self.window, SW_HIDE) };
    }

    fn visible(&self) -> bool {
        unsafe { IsWindowVisible(self.window) != 0 }
    }

    pub fn toggle(&self, anchor: RECT, state: &Value, display: Display, keyboard: bool) -> bool {
        if self.visible() {
            self.hide();
            return true;
        }
        let content = Content::new(state, display, crate::common::now());
        let Some(placement) = Placement::new(&anchor, &content) else {
            return false;
        };
        self.open.replace(Some(Open {
            anchor,
            content,
            placement,
            scroll: 0.0,
        }));
        self.place(placement);
        unsafe {
            SetForegroundWindow(self.window);
            SetActiveWindow(self.window);
            SetFocus(if keyboard {
                self.buttons[0]
            } else {
                self.window
            });
        }
        true
    }

    pub fn sync(&self, state: &Value, display: Display) {
        if !self.visible() {
            return;
        }
        let placement = {
            let mut open = self.open.borrow_mut();
            let Some(open) = open.as_mut() else { return };
            let content = Content::new(state, display, crate::common::now());
            let Some(placement) = Placement::new(&open.anchor, &content) else {
                return;
            };
            if open.content == content && open.placement == placement {
                return;
            }
            let resize = (open.placement != placement).then_some(placement);
            open.content = content;
            open.placement = placement;
            open.scroll = open.scroll.min(open.scroll_limit());
            resize
        };
        if let Some(placement) = placement {
            self.place(placement);
        } else {
            unsafe { InvalidateRect(self.window, null(), 0) };
        }
    }

    fn place(&self, p: Placement) {
        for (index, button) in self.buttons.iter().enumerate() {
            let x = p.width() - PADDING - if index == 0 { 68.0 } else { 30.0 };
            unsafe {
                SetWindowPos(
                    *button,
                    null_mut(),
                    p.px(x),
                    p.px(p.body_top() + 17.0),
                    p.px(30.0),
                    p.px(30.0),
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )
            };
        }
        p.apply_region(self.window);
        unsafe {
            SetWindowPos(
                self.window,
                HWND_TOPMOST,
                p.x,
                p.y,
                p.width,
                p.height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            InvalidateRect(self.window, null(), 0);
        }
    }

    pub fn key(&self, message: &MSG) -> bool {
        if message.message != WM_KEYDOWN
            || !self.visible()
            || (message.hwnd != self.window && !self.buttons.contains(&message.hwnd))
        {
            return false;
        }
        match message.wParam as u16 {
            VK_ESCAPE => self.hide(),
            VK_TAB => unsafe {
                let focus = GetFocus();
                let button = if focus == self.buttons[0] {
                    self.buttons[1]
                } else {
                    self.buttons[0]
                };
                SetFocus(button);
            },
            VK_RETURN if self.buttons.contains(&message.hwnd) => unsafe {
                SendMessageW(message.hwnd, BM_CLICK, 0, 0);
            },
            VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT => {
                let delta = match message.wParam as u16 {
                    VK_UP => -28.0,
                    VK_DOWN => 28.0,
                    VK_PRIOR => -160.0,
                    _ => 160.0,
                };
                scroll(self.window, &self.open, delta);
            }
            _ => return false,
        }
        true
    }
}

impl Drop for Popup {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(self.window) != 0 {
                DestroyWindow(self.window);
            }
        }
    }
}

fn scroll(window: HWND, open: &RefCell<Option<Open>>, delta: f32) {
    let changed = open.borrow_mut().as_mut().is_some_and(|open| {
        let next = (open.scroll + delta).clamp(0.0, open.scroll_limit());
        let changed = next != open.scroll;
        open.scroll = next;
        changed
    });
    if changed {
        unsafe { InvalidateRect(window, null(), 0) };
    }
}

unsafe extern "system" fn proc(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let data = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const RefCell<Option<Open>>;
    let Some(open) = (unsafe { data.as_ref() }) else {
        return unsafe { DefWindowProcW(window, msg, wparam, lparam) };
    };
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = unsafe { BeginPaint(window, &mut ps) };
            if let Some(open) = open.borrow().as_ref() {
                paint(open, dc);
            }
            unsafe { EndPaint(window, &ps) };
        }
        WM_ERASEBKGND => return 1,
        WM_SYSCOLORCHANGE | WM_THEMECHANGED | WM_SETTINGCHANGE => {
            unsafe { InvalidateRect(window, null(), 0) };
        }
        WM_ACTIVATE if wparam as u16 == WA_INACTIVE as u16 => unsafe {
            ShowWindow(window, SW_HIDE);
        },
        WM_MOUSEWHEEL => scroll(window, open, -f32::from((wparam >> 16) as i16) * 0.3),
        WM_DRAWITEM => {
            let item = unsafe { &*(lparam as *const DRAWITEMSTRUCT) };
            if let Some(open) = open.borrow().as_ref() {
                draw_button(item, open.placement.scale);
                return 1;
            }
        }
        WM_COMMAND if wparam >> 16 == BN_CLICKED as usize => unsafe {
            let owner = GetWindow(window, GW_OWNER);
            match wparam & 0xffff {
                REFRESH => {
                    PostMessageW(owner, windows::POPUP_REFRESH, 0, 0);
                }
                SETTINGS => {
                    let anchor = windows::rect(lparam as HWND).unwrap_or_default();
                    let point =
                        (anchor.left as u16 as usize) | ((anchor.bottom as u16 as usize) << 16);
                    ShowWindow(window, SW_HIDE);
                    PostMessageW(owner, windows::POPUP_SETTINGS, point, 0);
                }
                _ => {}
            }
        },
        _ => return unsafe { DefWindowProcW(window, msg, wparam, lparam) },
    }
    0
}

#[derive(Clone, Copy)]
struct Palette {
    text: u32,
    muted: u32,
    popup: u32,
    card: u32,
    edge: u32,
    track: u32,
    button: u32,
    logos: [u32; 2],
    weekly: u32,
}

impl Palette {
    fn current() -> Self {
        let theme = Colors::taskbar();
        if theme.background >> 24 == 255 {
            return Self {
                text: theme.foreground,
                muted: theme.foreground,
                popup: theme.background,
                card: theme.background,
                edge: theme.foreground,
                track: theme.foreground,
                button: theme.background,
                logos: theme.logos,
                weekly: theme.weekly,
            };
        }
        let (popup, card, edge, track, muted, button) = if theme.foreground & 255 > 128 {
            (
                0xff343437, 0xff3b3b3e, 0xff505054, 0xff616165, 0xffc3c4c8, 0xff464649,
            )
        } else {
            (
                0xfff8f8f9, 0xffefeff1, 0xffcdced1, 0xffceced3, 0xff4b4c55, 0xffe3e4e8,
            )
        };
        Self {
            text: theme.foreground,
            muted,
            popup,
            card,
            edge,
            track,
            button,
            logos: theme.logos,
            weekly: theme.weekly,
        }
    }
}

fn graphics(dc: HDC, scale: f32) -> Option<Resource<GpGraphics>> {
    let graphics = Resource::new(GdipDeleteGraphics, |out| unsafe {
        GdipCreateFromHDC(dc, out)
    })?;
    unsafe {
        GdipSetSmoothingMode(graphics.ptr, SmoothingModeAntiAlias);
        GdipSetTextRenderingHint(graphics.ptr, TextRenderingHintAntiAliasGridFit);
        GdipSetInterpolationMode(graphics.ptr, InterpolationModeHighQualityBicubic);
        GdipScaleWorldTransform(graphics.ptr, scale, scale, MatrixOrderPrepend);
    }
    Some(graphics)
}

fn font(size: f32, weight: i32) -> Option<Text> {
    Text::new(w!("Segoe UI"), size, weight)
}

fn draw_button(item: &DRAWITEMSTRUCT, scale: f32) {
    let colors = Palette::current();
    let area = item.rcItem;
    let (pixel_width, pixel_height) = (area.right - area.left, area.bottom - area.top);
    if pixel_width <= 0 || pixel_height <= 0 {
        return;
    }
    let Some(surface) = Surface::new(pixel_width, pixel_height) else {
        return;
    };
    let Some(graphics) = graphics(surface.dc, scale) else {
        return;
    };
    let width = pixel_width as f32 / scale;
    let height = pixel_height as f32 / scale;
    unsafe { GdipGraphicsClear(graphics.ptr, colors.popup) };
    if item.itemState & (ODS_HOTLIGHT | ODS_SELECTED) != 0 {
        if let Some(fill) = brush(colors.button) {
            unsafe { GdipFillEllipse(graphics.ptr, fill.ptr, 1.0, 1.0, width - 2.0, height - 2.0) };
        }
    }
    if let Some(outline) = pen(colors.text, 1.5) {
        unsafe { GdipSetPenLineCap197819(outline.ptr, LineCapRound, LineCapRound, DashCapRound) };
        if item.itemState & (ODS_FOCUS | ODS_NOFOCUSRECT) == ODS_FOCUS {
            unsafe {
                GdipDrawEllipse(
                    graphics.ptr,
                    outline.ptr,
                    2.0,
                    2.0,
                    width - 4.0,
                    height - 4.0,
                )
            };
        }
        let (x, y) = (width / 2.0, height / 2.0);
        let lines = |points: &[(f32, f32)]| {
            let points: Vec<_> = points
                .iter()
                .map(|&(dx, dy)| PointF {
                    X: x + dx,
                    Y: y + dy,
                })
                .collect();
            unsafe {
                GdipDrawLines(
                    graphics.ptr,
                    outline.ptr,
                    points.as_ptr(),
                    points.len() as i32,
                )
            };
        };
        if item.CtlID as usize == REFRESH {
            unsafe {
                GdipDrawArc(
                    graphics.ptr,
                    outline.ptr,
                    x - 6.0,
                    y - 6.0,
                    12.0,
                    12.0,
                    208.0,
                    130.0,
                );
                GdipDrawArc(
                    graphics.ptr,
                    outline.ptr,
                    x - 6.0,
                    y - 6.0,
                    12.0,
                    12.0,
                    28.0,
                    130.0,
                );
            }
            lines(&[(6.0, -6.0), (6.0, -2.0), (2.0, -2.0)]);
            lines(&[(-6.0, 6.0), (-6.0, 2.0), (-2.0, 2.0)]);
        } else {
            let points: Vec<_> = (0..=32)
                .map(|step| {
                    let angle = (step as f32 - 1.5) * std::f32::consts::TAU / 32.0;
                    let radius = if step % 4 < 2 { 7.0 } else { 5.4 };
                    (radius * angle.sin(), radius * angle.cos())
                })
                .collect();
            lines(&points);
            unsafe { GdipDrawEllipse(graphics.ptr, outline.ptr, x - 2.4, y - 2.4, 4.8, 4.8) };
        }
    }
    drop(graphics);
    unsafe {
        BitBlt(
            item.hDC,
            area.left,
            area.top,
            pixel_width,
            pixel_height,
            surface.dc,
            0,
            0,
            SRCCOPY,
        )
    };
}

struct Painter<'a> {
    canvas: &'a Canvas,
    colors: Palette,
    small: Text,
    title: Text,
    number: Text,
}

impl Painter<'_> {
    fn text(
        &self,
        text: &Text,
        value: &str,
        left: f32,
        right: f32,
        y: f32,
        color: u32,
        align_right: bool,
    ) {
        if right <= left || value.is_empty() {
            return;
        }
        let width = right - left;
        let full = text.width(self.canvas.graphics, value);
        let mut shortened = String::new();
        let (value, measured) = if full > width {
            shortened.push_str(value);
            loop {
                if shortened.pop().is_none() {
                    return;
                }
                let label = format!("{shortened}…");
                let measured = text.width(self.canvas.graphics, &label);
                if measured <= width {
                    shortened = label;
                    break (shortened.as_str(), measured);
                }
            }
        } else {
            (value, full)
        };
        self.canvas.text(
            text,
            value,
            if align_right { right - measured } else { left },
            y,
            color,
        );
    }

    fn line(&self, x: f32, y: f32, right: f32) {
        self.canvas
            .rounded(x, y, right - x, 1.0, 0.0, self.colors.edge);
    }

    fn name(&self, index: usize, service: &DetailService, x: f32, y: f32) {
        self.canvas
            .logo(index, self.colors.logos[index], x + 9.0, y, 18.0);
        self.canvas.text(
            &self.canvas.bold,
            service.name,
            x + 25.0,
            y,
            self.colors.text,
        );
    }

    fn meters(&self, content: &Content, width: f32, mut y: f32) -> f32 {
        let right = width - PADDING;
        let amount = PADDING + if width < 380.0 { 92.0 } else { 110.0 };
        let note = right - if width < 380.0 { 103.0 } else { 115.0 };
        for (index, service) in content.services.iter().enumerate() {
            if index != 0 {
                self.line(PADDING, y + 5.0, right);
                y += 17.0;
            }
            self.name(index, service, PADDING, y + 9.0);
            self.text(
                &self.small,
                &service.status,
                PADDING + 135.0,
                right,
                y + 9.0,
                self.colors.muted,
                true,
            );
            y += 26.0;
            for (row, height) in content.meter_rows(service) {
                let center = y + height / 2.0;
                let font = if row.model {
                    &self.small
                } else {
                    &self.canvas.regular
                };
                if row.model {
                    self.canvas.rounded(
                        PADDING + 5.0,
                        center - 6.0,
                        1.0,
                        7.0,
                        0.0,
                        self.colors.muted,
                    );
                    self.line(PADDING + 5.0, center, PADDING + 11.0);
                }
                self.text(
                    font,
                    &row.name,
                    PADDING + if row.model { 15.0 } else { 4.0 },
                    amount - if row.model { 38.0 } else { 46.0 },
                    center,
                    self.colors.text,
                    false,
                );
                self.text(
                    if row.model {
                        &self.canvas.bold
                    } else {
                        &self.number
                    },
                    &row.amount,
                    amount - 55.0,
                    amount,
                    center,
                    self.colors.text,
                    true,
                );
                if content.style == Style::Meters && note > amount + 16.0 && row.value.is_some() {
                    let track = note - amount - 16.0;
                    let thickness = if row.model { 3.0 } else { 4.0 };
                    self.canvas.rounded(
                        amount + 8.0,
                        center - thickness / 2.0,
                        track,
                        thickness,
                        thickness / 2.0,
                        self.colors.track,
                    );
                    let fill =
                        track * row.value.unwrap_or_default().clamp(0.0, 100.0) as f32 / 100.0;
                    if fill > 0.0 {
                        self.canvas.rounded(
                            amount + 8.0,
                            center - thickness / 2.0,
                            fill,
                            thickness,
                            (fill / 2.0).min(thickness / 2.0),
                            self.colors.logos[index],
                        );
                    }
                }
                self.text(
                    &self.small,
                    &row.note,
                    if row.value.is_some() {
                        note
                    } else {
                        amount + 8.0
                    },
                    right,
                    center,
                    self.colors.muted,
                    true,
                );
                y += height;
            }
        }
        y
    }

    fn columns(&self, content: &Content, width: f32, y: f32) -> f32 {
        let stacked = content.stacked_cards(width);
        let card = content.style == Style::Cards;
        let gap = 10.0;
        let usable = width - PADDING * 2.0;
        let column = if stacked {
            usable
        } else {
            (usable - gap) / 2.0
        };
        let equal = content
            .services
            .iter()
            .map(|s| content.column_height(s))
            .fold(0.0, f32::max);
        let mut bottom: f32 = y;
        for (index, service) in content.services.iter().enumerate() {
            let x = PADDING
                + if stacked {
                    0.0
                } else {
                    index as f32 * (column + gap)
                };
            let top = if stacked && index != 0 {
                bottom + gap
            } else {
                y
            };
            let height = if stacked {
                content.column_height(service)
            } else {
                equal
            };
            if card {
                self.canvas
                    .rounded(x, top, column, height, 12.0, self.colors.edge);
                self.canvas.rounded(
                    x + 1.0,
                    top + 1.0,
                    column - 2.0,
                    height - 2.0,
                    11.0,
                    self.colors.card,
                );
            }
            let left = x + 12.0;
            let right = x + column - 12.0;
            self.name(index, service, left, top + 22.0);
            self.text(
                &self.small,
                &service.status,
                left,
                right,
                top + 44.0,
                self.colors.muted,
                false,
            );
            if card {
                let (cx, cy) = (x + column / 2.0, top + 98.0);
                self.canvas.rings(
                    cx,
                    cy,
                    72.0,
                    service.periods,
                    [self.colors.logos[index], self.colors.weekly],
                );
                self.canvas
                    .logo(index, self.colors.logos[index], cx, cy, 28.0);
                if service.stale {
                    self.canvas.clock(cx + 36.0, cy + 36.0, 30.0);
                }
            }
            let mut row_y = top + if card { 147.0 } else { 53.0 };
            for (row_index, row) in service.rows.iter().enumerate() {
                if row.model && row_index > 0 && !service.rows[row_index - 1].model {
                    self.line(left, row_y - 4.0, right);
                }
                self.text(
                    &self.canvas.regular,
                    &row.name,
                    left,
                    right - 57.0,
                    row_y + 9.0,
                    self.colors.text,
                    false,
                );
                self.text(
                    &self.canvas.bold,
                    &row.amount,
                    right - 60.0,
                    right,
                    row_y + 9.0,
                    self.colors.text,
                    true,
                );
                self.text(
                    &self.small,
                    &row.note,
                    left,
                    right,
                    row_y + 26.0,
                    self.colors.muted,
                    false,
                );
                row_y += 39.0;
            }
            bottom = bottom.max(top + height);
        }
        bottom
    }
}

fn paint(open: &Open, dc: HDC) {
    let p = open.placement;
    let Some(surface) = Surface::new(p.width, p.height) else {
        return;
    };
    let Some(graphics) = graphics(surface.dc, p.scale) else {
        return;
    };
    let (Some(regular), Some(bold), Some(small), Some(title), Some(number)) = (
        font(13.0, FontStyleRegular),
        font(16.0, FontStyleBold),
        font(12.0, FontStyleRegular),
        Text::new(w!("Malgun Gothic"), 18.0, FontStyleBold),
        font(17.0, FontStyleBold),
    ) else {
        return;
    };
    let colors = Palette::current();
    let canvas = Canvas {
        graphics: graphics.ptr,
        foreground: colors.text,
        regular,
        bold,
    };
    let painter = Painter {
        canvas: &canvas,
        colors,
        small,
        title,
        number,
    };
    let width = p.width();
    let top = p.body_top();
    let bottom = p.body_bottom();
    unsafe { GdipGraphicsClear(graphics.ptr, colors.edge) };
    canvas.rounded(0.0, top, width, bottom - top, 20.0, colors.edge);
    canvas.rounded(
        1.0,
        top + 1.0,
        width - 2.0,
        bottom - top - 2.0,
        19.0,
        colors.popup,
    );
    if let Some(fill) = brush(colors.popup) {
        let tip = p.tip();
        unsafe {
            GdipFillPolygon(
                graphics.ptr,
                fill.ptr,
                tip.as_ptr(),
                tip.len() as i32,
                FillModeAlternate,
            )
        };
    }
    canvas.text(
        &painter.title,
        "사용 한도",
        PADDING,
        top + 32.0,
        colors.text,
    );
    unsafe {
        GdipSetClipRect(
            graphics.ptr,
            1.0,
            top + HEADER - 6.0,
            width - 2.0,
            (bottom - top - HEADER).max(1.0),
            CombineModeReplace,
        )
    };
    let y = top + HEADER - open.scroll;
    let end = match open.content.style {
        Style::Meters | Style::List => painter.meters(&open.content, width, y),
        Style::Cards | Style::Columns => painter.columns(&open.content, width, y),
    };
    painter.text(
        &painter.small,
        &open.content.notice,
        PADDING,
        width - PADDING,
        end + 14.0,
        colors.muted,
        false,
    );
    let scroll_limit = open.scroll_limit();
    if scroll_limit > 0.0 {
        let track = (bottom - top - HEADER - 8.0).max(1.0);
        let thumb = (track * track / (track + scroll_limit))
            .max(12.0)
            .min(track);
        let offset = (track - thumb) * open.scroll / scroll_limit;
        canvas.rounded(
            width - 9.0,
            top + HEADER + offset,
            3.0,
            thumb,
            1.5,
            colors.track,
        );
    }
    drop(graphics);
    unsafe { BitBlt(dc, 0, 0, p.width, p.height, surface.dc, 0, 0, SRCCOPY) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn meters_compact_the_waiting_service_but_keep_zero_and_expired_limits() {
        let state = json!({
            "claude": {"status": "waiting"},
            "codex": {"status": "ok", "windows": [
                {"minutes": 300, "percent": 0, "resets": 2000},
                {"minutes": 10080, "percent": 90, "resets": 500},
            ]},
        });
        let display = Display::load(&Value::Null);
        let content = Content::new(&state, display, 1000.0);
        let [claude, codex] = content.services.each_ref();
        assert_eq!(content.meter_rows(claude).count(), 0);
        let rows: Vec<_> = content.meter_rows(codex).map(|(row, _)| row).collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].amount, "0%");
        assert_eq!(rows[1].note, "초기화 후 새 값 대기");
        assert_eq!(content.body_height(478.0), 125.0);
    }

    #[test]
    fn buttons_paint_the_whole_background_at_supported_scales() {
        let _panel = super::super::Panel::new().unwrap();
        let background = Palette::current().popup.to_le_bytes();
        for (scale, size) in [(1.0, 30), (1.25, 38), (1.5, 45)] {
            let width = size + 8;
            let surface = Surface::new(width, width).unwrap();
            let area = RECT {
                left: 3,
                top: 4,
                right: 3 + size,
                bottom: 4 + size,
            };
            let item = DRAWITEMSTRUCT {
                CtlID: REFRESH as u32,
                hDC: surface.dc,
                rcItem: area,
                ..Default::default()
            };
            draw_button(&item, scale);
            unsafe { GdiFlush() };
            let pixel = |x, y| unsafe {
                std::slice::from_raw_parts(surface.pixels.add(((y * width + x) * 4) as usize), 3)
            };
            for x in area.left..area.right {
                assert_eq!(pixel(x, area.top), &background[..3]);
                assert_eq!(pixel(x, area.bottom - 1), &background[..3]);
            }
            for y in area.top..area.bottom {
                assert_eq!(pixel(area.left, y), &background[..3]);
                assert_eq!(pixel(area.right - 1, y), &background[..3]);
            }
        }
    }
}
