use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::Result;
use gtk4::cairo;
use gtk4::glib;
use gtk4::prelude::*;

use gmkctl::media::image::{
    crop_and_resize, load_raw_frames, rgb565_quantize, subsample_indices, CropRect, FitMode,
    RawAnimation,
};
use gmkctl::protocol::packet::{DISPLAY_HEIGHT, DISPLAY_WIDTH};

use crate::i18n::tr;

const HANDLE_RADIUS: f64 = 7.0;
const HIT_RADIUS: f64 = 14.0;
const MIN_NORM_SIZE: f64 = 0.05;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragMode {
    Move,
    ResizeTL,
    ResizeTR,
    ResizeBL,
    ResizeBR,
    NewRect,
}

struct DragState {
    mode: DragMode,
    start_x: f64,
    start_y: f64,
    initial_crop: CropRect,
}

struct PreviewState {
    raw: Option<RawAnimation>,
    surfaces: Vec<cairo::ImageSurface>,
    crop: CropRect,
    aspect_locked: bool,
    playing: bool,
    frame_cursor: usize,
    last_tick: Instant,
    delay_override: Option<u16>,
    max_frames: Option<usize>,
    drag: Option<DragState>,
}

impl Default for PreviewState {
    fn default() -> Self {
        Self {
            raw: None,
            surfaces: Vec::new(),
            crop: CropRect::full(),
            aspect_locked: true,
            playing: true,
            frame_cursor: 0,
            last_tick: Instant::now(),
            delay_override: None,
            max_frames: None,
            drag: None,
        }
    }
}

impl PreviewState {
    fn active_indices(&self) -> Vec<usize> {
        match &self.raw {
            Some(raw) => subsample_indices(raw.frames.len(), self.max_frames),
            None => Vec::new(),
        }
    }

    fn current_frame_index(&self) -> Option<usize> {
        let indices = self.active_indices();
        if indices.is_empty() {
            return None;
        }
        Some(indices[self.frame_cursor % indices.len()])
    }

    fn effective_delay_ms(&self) -> u16 {
        let base = self.raw.as_ref().map(|r| r.delay_ms).unwrap_or(100);
        self.delay_override.unwrap_or(base).max(60)
    }
}

#[derive(Clone)]
pub struct CropPreviewWidget {
    container: gtk4::Box,
    source_area: gtk4::DrawingArea,
    lcd_area: gtk4::DrawingArea,
    frame_label: gtk4::Label,
    play_btn: gtk4::Button,
    ratio_locked_btn: gtk4::ToggleButton,
    ratio_free_btn: gtk4::ToggleButton,
    reset_btn: gtk4::Button,
    placeholder_choose_btn: gtk4::Button,
    state: Rc<RefCell<PreviewState>>,
    suppress_controls: Rc<Cell<bool>>,
    on_crop_changed: Rc<RefCell<Option<Box<dyn Fn()>>>>,
}

fn rgba_to_cairo_surface(img: &image::DynamicImage) -> Result<cairo::ImageSurface> {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, w as i32, h as i32)?;
    {
        let mut data = surface.data()?;
        let src = rgba.as_raw();
        for (dst_px, src_px) in data.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
            let r = src_px[0] as u16;
            let g = src_px[1] as u16;
            let b = src_px[2] as u16;
            let a = src_px[3] as u16;
            // Cairo ARGB32 on little-endian is premultiplied BGRA.
            dst_px[0] = ((b * a + 127) / 255) as u8;
            dst_px[1] = ((g * a + 127) / 255) as u8;
            dst_px[2] = ((r * a + 127) / 255) as u8;
            dst_px[3] = a as u8;
        }
    }
    Ok(surface)
}

fn rgb_to_quantized_cairo_surface(rgb: &image::RgbImage) -> Result<cairo::ImageSurface> {
    let (w, h) = rgb.dimensions();
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, w as i32, h as i32)?;
    {
        let mut data = surface.data()?;
        for (dst_px, src_px) in data.chunks_exact_mut(4).zip(rgb.pixels()) {
            let (r, g, b) = rgb565_quantize(src_px.0[0], src_px.0[1], src_px.0[2]);
            dst_px[0] = b;
            dst_px[1] = g;
            dst_px[2] = r;
            dst_px[3] = 255;
        }
    }
    Ok(surface)
}

/// Computes `(draw_x, draw_y, draw_w, draw_h)` of the source image fitted inside `(area_w, area_h)`.
fn fitted_image_box(area_w: f64, area_h: f64, src_w: u32, src_h: u32) -> (f64, f64, f64, f64) {
    if area_w <= 1.0 || area_h <= 1.0 || src_w == 0 || src_h == 0 {
        return (0.0, 0.0, area_w, area_h);
    }
    let scale = (area_w / src_w as f64).min(area_h / src_h as f64);
    let dw = src_w as f64 * scale;
    let dh = src_h as f64 * scale;
    let dx = (area_w - dw) * 0.5;
    let dy = (area_h - dh) * 0.5;
    (dx, dy, dw, dh)
}

fn clamp_crop_move(mut c: CropRect) -> CropRect {
    c.w = c.w.clamp(MIN_NORM_SIZE, 1.0);
    c.h = c.h.clamp(MIN_NORM_SIZE, 1.0);
    c.x = c.x.clamp(0.0, 1.0 - c.w);
    c.y = c.y.clamp(0.0, 1.0 - c.h);
    c
}

fn apply_drag(
    drag: &DragState,
    dx_px: f64,
    dy_px: f64,
    img_w_px: f64,
    img_h_px: f64,
    src_w: u32,
    src_h: u32,
    aspect_locked: bool,
) -> CropRect {
    if img_w_px <= 1.0 || img_h_px <= 1.0 {
        return drag.initial_crop;
    }
    let ndx = dx_px / img_w_px;
    let ndy = dy_px / img_h_px;
    let init = drag.initial_crop;

    if drag.mode == DragMode::Move {
        return clamp_crop_move(CropRect {
            x: init.x + ndx,
            y: init.y + ndy,
            w: init.w,
            h: init.h,
        });
    }

    // Target ratio in normalized coordinates: (w * src_w) / (h * src_h) = 240 / 135
    let norm_aspect = if src_w > 0 && src_h > 0 {
        (DISPLAY_WIDTH as f64 / DISPLAY_HEIGHT as f64) * (src_h as f64 / src_w as f64)
    } else {
        1.0
    };

    let (anchor_x, anchor_y, free_x, free_y) = match drag.mode {
        DragMode::ResizeTL => (init.x + init.w, init.y + init.h, init.x + ndx, init.y + ndy),
        DragMode::ResizeTR => (init.x, init.y + init.h, init.x + init.w + ndx, init.y + ndy),
        DragMode::ResizeBL => (init.x + init.w, init.y, init.x + ndx, init.y + init.h + ndy),
        DragMode::ResizeBR => (init.x, init.y, init.x + init.w + ndx, init.y + init.h + ndy),
        DragMode::NewRect => {
            let sx = ((drag.start_x) / img_w_px).clamp(0.0, 1.0);
            let sy = ((drag.start_y) / img_h_px).clamp(0.0, 1.0);
            (sx, sy, sx + ndx, sy + ndy)
        }
        DragMode::Move => unreachable!(),
    };

    let fx = free_x.clamp(0.0, 1.0);
    let fy = free_y.clamp(0.0, 1.0);

    if !aspect_locked {
        let x0 = anchor_x.min(fx);
        let y0 = anchor_y.min(fy);
        let w = (anchor_x - fx).abs().max(MIN_NORM_SIZE).min(1.0 - x0);
        let h = (anchor_y - fy).abs().max(MIN_NORM_SIZE).min(1.0 - y0);
        return clamp_crop_move(CropRect { x: x0, y: y0, w, h });
    }

    let dir_x = if fx >= anchor_x { 1.0 } else { -1.0 };
    let dir_y = if fy >= anchor_y { 1.0 } else { -1.0 };

    let max_w = if dir_x > 0.0 { 1.0 - anchor_x } else { anchor_x };
    let max_h = if dir_y > 0.0 { 1.0 - anchor_y } else { anchor_y };

    let mut w = (fx - anchor_x).abs().max(MIN_NORM_SIZE);
    let mut h = w / norm_aspect;

    if h > max_h {
        h = max_h;
        w = h * norm_aspect;
    }
    if w > max_w {
        w = max_w;
        h = w / norm_aspect;
    }

    let x = if dir_x > 0.0 { anchor_x } else { anchor_x - w };
    let y = if dir_y > 0.0 { anchor_y } else { anchor_y - h };
    clamp_crop_move(CropRect { x, y, w, h })
}

impl CropPreviewWidget {
    pub fn new() -> Self {
        let state = Rc::new(RefCell::new(PreviewState::default()));

        let container = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        container.set_margin_top(6);
        container.set_margin_bottom(4);

        let panes = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
        panes.set_halign(gtk4::Align::Center);

        // --- Left pane: Source + Crop ---
        let left_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        let left_title = gtk4::Label::new(Some(tr(
            "Source area (drag to crop)",
            "Zone source (glisser pour recadrer)",
        )));
        left_title.add_css_class("caption");
        left_title.add_css_class("dim-label");

        let source_frame = gtk4::Frame::new(None);
        let source_overlay = gtk4::Overlay::new();
        let source_area = gtk4::DrawingArea::new();
        source_area.set_content_width(300);
        source_area.set_content_height(190);
        source_overlay.set_child(Some(&source_area));

        let placeholder_choose_btn = gtk4::Button::from_icon_name("document-open-symbolic");
        placeholder_choose_btn.add_css_class("circular");
        placeholder_choose_btn.set_tooltip_text(Some(tr(
            "Choose or drop an image / GIF…",
            "Choisir ou déposer une image / GIF…",
        )));
        placeholder_choose_btn.set_halign(gtk4::Align::Center);
        placeholder_choose_btn.set_valign(gtk4::Align::Center);
        source_overlay.add_overlay(&placeholder_choose_btn);
        source_frame.set_child(Some(&source_overlay));

        left_box.append(&left_title);
        left_box.append(&source_frame);

        // --- Right pane: Live 240x135 LCD preview ---
        let right_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        let right_title = gtk4::Label::new(Some(tr(
            "240×135 LCD preview (RGB565)",
            "Aperçu écran 240×135 (RGB565)",
        )));
        right_title.add_css_class("caption");
        right_title.add_css_class("dim-label");

        let lcd_frame = gtk4::Frame::new(None);
        lcd_frame.set_valign(gtk4::Align::Center);
        let lcd_area = gtk4::DrawingArea::new();
        lcd_area.set_content_width(DISPLAY_WIDTH as i32);
        lcd_area.set_content_height(DISPLAY_HEIGHT as i32);
        lcd_frame.set_child(Some(&lcd_area));

        let playback_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        playback_row.set_halign(gtk4::Align::Center);
        let play_btn = gtk4::Button::from_icon_name("media-playback-start-symbolic");
        play_btn.add_css_class("flat");
        play_btn.add_css_class("circular");
        play_btn.set_sensitive(false);
        play_btn.set_tooltip_text(Some(tr("Play / Pause", "Lecture / Pause")));

        let frame_label = gtk4::Label::new(Some("— / —"));
        frame_label.add_css_class("caption");
        frame_label.add_css_class("dim-label");
        frame_label.add_css_class("numeric");
        frame_label.set_xalign(0.0);

        playback_row.append(&play_btn);
        playback_row.append(&frame_label);

        right_box.append(&right_title);
        right_box.append(&lcd_frame);
        right_box.append(&playback_row);

        panes.append(&left_box);
        panes.append(&right_box);

        // --- Controls bar ---
        let controls = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        controls.set_halign(gtk4::Align::Center);

        let ratio_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        ratio_box.add_css_class("linked");
        let ratio_locked_btn =
            gtk4::ToggleButton::with_label(tr("16:9 ratio (screen)", "Ratio 16:9 (écran)"));
        let ratio_free_btn =
            gtk4::ToggleButton::with_label(tr("Free ratio (stretch)", "Ratio libre (étiré)"));
        ratio_free_btn.set_group(Some(&ratio_locked_btn));
        ratio_locked_btn.set_active(true);
        ratio_locked_btn.set_sensitive(false);
        ratio_free_btn.set_sensitive(false);
        ratio_box.append(&ratio_locked_btn);
        ratio_box.append(&ratio_free_btn);

        let reset_btn = gtk4::Button::with_label(tr("Reset", "Réinitialiser"));
        reset_btn.set_sensitive(false);

        controls.append(&ratio_box);
        controls.append(&reset_btn);

        container.append(&panes);
        container.append(&controls);

        let widget = Self {
            container,
            source_area,
            lcd_area,
            frame_label,
            play_btn,
            ratio_locked_btn,
            ratio_free_btn,
            reset_btn: reset_btn.clone(),
            placeholder_choose_btn,
            state,
            suppress_controls: Rc::new(Cell::new(false)),
            on_crop_changed: Rc::new(RefCell::new(None)),
        };

        widget.wire_drawing();
        widget.wire_gestures();
        widget.wire_controls(reset_btn);
        widget.start_animation_timer();
        widget
    }

    pub fn widget(&self) -> &gtk4::Box {
        &self.container
    }

    pub fn current_crop(&self) -> CropRect {
        self.state.borrow().crop
    }

    pub fn aspect_locked(&self) -> bool {
        self.state.borrow().aspect_locked
    }

    pub fn set_crop_and_aspect(&self, crop: CropRect, aspect_locked: bool) {
        self.suppress_controls.set(true);
        if aspect_locked {
            self.ratio_locked_btn.set_active(true);
        } else {
            self.ratio_free_btn.set_active(true);
        }
        self.suppress_controls.set(false);
        {
            let mut st = self.state.borrow_mut();
            st.aspect_locked = aspect_locked;
            st.crop = crop;
        }
        self.refresh_labels();
        self.redraw();
    }

    pub fn clear(&self) {
        self.suppress_controls.set(true);
        self.ratio_locked_btn.set_active(true);
        self.suppress_controls.set(false);
        {
            let mut st = self.state.borrow_mut();
            st.raw = None;
            st.surfaces.clear();
            st.crop = CropRect::full();
            st.aspect_locked = true;
            st.frame_cursor = 0;
            st.max_frames = None;
            st.delay_override = None;
            st.drag = None;
        }
        self.refresh_labels();
        self.redraw();
    }

    pub fn connect_crop_changed<F: Fn() + 'static>(&self, f: F) {
        *self.on_crop_changed.borrow_mut() = Some(Box::new(f));
    }

    fn notify_crop_changed(&self) {
        if let Some(cb) = self.on_crop_changed.borrow().as_ref() {
            cb();
        }
    }

    pub fn effective_delay_ms(&self) -> u16 {
        self.state.borrow().effective_delay_ms()
    }

    pub fn source_delay_ms(&self) -> u16 {
        self.state
            .borrow()
            .raw
            .as_ref()
            .map(|r| r.delay_ms)
            .unwrap_or(100)
    }

    pub fn source_frame_count(&self) -> usize {
        self.state
            .borrow()
            .raw
            .as_ref()
            .map(|r| r.frames.len())
            .unwrap_or(0)
    }

    pub fn selected_frame_count(&self) -> usize {
        self.state.borrow().active_indices().len()
    }

    pub fn connect_choose_clicked<F: Fn() + 'static>(&self, f: F) {
        self.placeholder_choose_btn.connect_clicked(move |_| f());
    }

    pub fn load_file(&self, path: &Path) -> Result<()> {
        let raw = load_raw_frames(path)?;
        let mut surfaces = Vec::with_capacity(raw.frames.len());
        for f in &raw.frames {
            surfaces.push(rgba_to_cairo_surface(f)?);
        }

        {
            let mut st = self.state.borrow_mut();
            let (w, h) = (raw.width, raw.height);
            let is_anim = raw.frames.len() > 1;
            st.crop = if st.aspect_locked {
                CropRect::centered_aspect(w, h, DISPLAY_WIDTH, DISPLAY_HEIGHT)
            } else {
                CropRect::full()
            };
            st.raw = Some(raw);
            st.surfaces = surfaces;
            st.frame_cursor = 0;
            st.playing = is_anim;
            st.last_tick = Instant::now();
        }

        self.container.set_visible(true);
        self.refresh_labels();
        self.redraw();
        Ok(())
    }

    pub fn set_delay_override(&self, delay: Option<u16>) {
        self.state.borrow_mut().delay_override = delay;
        self.refresh_labels();
    }

    pub fn set_max_frames(&self, max_frames: Option<usize>) {
        {
            let mut st = self.state.borrow_mut();
            st.max_frames = max_frames;
            st.frame_cursor = 0;
        }
        self.refresh_labels();
        self.redraw();
    }

    fn refresh_labels(&self) {
        let st = self.state.borrow();
        let has_media = st.raw.is_some();
        self.placeholder_choose_btn.set_visible(!has_media);
        self.ratio_locked_btn.set_sensitive(has_media);
        self.ratio_free_btn.set_sensitive(has_media);
        self.reset_btn.set_sensitive(has_media);

        let indices = st.active_indices();
        if indices.len() > 1 {
            self.play_btn.set_sensitive(true);
            self.play_btn.set_icon_name(if st.playing {
                "media-playback-pause-symbolic"
            } else {
                "media-playback-start-symbolic"
            });
            let total = indices.len();
            let cur = (st.frame_cursor % total) + 1;
            let width = total.to_string().len();
            self.frame_label
                .set_width_chars((width * 2 + 3) as i32);
            self.frame_label
                .set_text(&format!("{cur:>width$} / {total}"));
        } else {
            self.play_btn.set_sensitive(false);
            self.play_btn.set_icon_name("media-playback-start-symbolic");
            self.frame_label.set_width_chars(5);
            self.frame_label.set_text(if has_media { "1 / 1" } else { "— / —" });
        }
    }

    fn redraw(&self) {
        self.source_area.queue_draw();
        self.lcd_area.queue_draw();
    }

    fn wire_drawing(&self) {
        // Left: source + crop overlay
        {
            let st_ref = self.state.clone();
            self.source_area.set_draw_func(move |_, cr, width, height| {
                let aw = width as f64;
                let ah = height as f64;

                cr.set_source_rgb(0.09, 0.09, 0.11);
                let _ = cr.paint();

                let st = st_ref.borrow();
                let (Some(raw), Some(idx)) = (&st.raw, st.current_frame_index()) else {
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.14);
                    cr.set_dash(&[6.0, 4.0], 0.0);
                    cr.set_line_width(1.5);
                    cr.rectangle(16.0, 16.0, aw - 32.0, ah - 32.0);
                    let _ = cr.stroke();
                    cr.set_dash(&[], 0.0);
                    return;
                };
                let Some(surface) = st.surfaces.get(idx) else {
                    return;
                };

                let (dx, dy, dw, dh) = fitted_image_box(aw, ah, raw.width, raw.height);
                if dw <= 1.0 || dh <= 1.0 {
                    return;
                }

                let _ = cr.save();
                cr.translate(dx, dy);
                cr.scale(dw / raw.width as f64, dh / raw.height as f64);
                let _ = cr.set_source_surface(surface, 0.0, 0.0);
                let _ = cr.paint();
                let _ = cr.restore();

                let cx = dx + st.crop.x * dw;
                let cy = dy + st.crop.y * dh;
                let cw = st.crop.w * dw;
                let ch = st.crop.h * dh;

                // Dim outside crop
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.58);
                cr.rectangle(dx, dy, dw, cy - dy);
                cr.rectangle(dx, cy + ch, dw, (dy + dh) - (cy + ch));
                cr.rectangle(dx, cy, cx - dx, ch);
                cr.rectangle(cx + cw, cy, (dx + dw) - (cx + cw), ch);
                let _ = cr.fill();

                // Rule of thirds
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.25);
                cr.set_line_width(1.0);
                for k in [1.0 / 3.0, 2.0 / 3.0] {
                    cr.move_to(cx + cw * k, cy);
                    cr.line_to(cx + cw * k, cy + ch);
                    cr.move_to(cx, cy + ch * k);
                    cr.line_to(cx + cw, cy + ch * k);
                }
                let _ = cr.stroke();

                // Crop border
                cr.set_source_rgba(0.38, 0.68, 1.0, 0.95);
                cr.set_line_width(2.0);
                cr.rectangle(cx, cy, cw, ch);
                let _ = cr.stroke();

                // Corner handles
                for (hx, hy) in [
                    (cx, cy),
                    (cx + cw, cy),
                    (cx, cy + ch),
                    (cx + cw, cy + ch),
                ] {
                    cr.arc(hx, hy, HANDLE_RADIUS, 0.0, std::f64::consts::TAU);
                    cr.set_source_rgb(1.0, 1.0, 1.0);
                    let _ = cr.fill_preserve();
                    cr.set_source_rgb(0.21, 0.52, 0.89);
                    cr.set_line_width(2.0);
                    let _ = cr.stroke();
                }
            });
        }

        // Right: live 240x135 RGB565 quantized preview
        {
            let st_ref = self.state.clone();
            self.lcd_area.set_draw_func(move |_, cr, width, height| {
                cr.set_source_rgb(0.0, 0.0, 0.0);
                let _ = cr.paint();

                let st = st_ref.borrow();
                let (Some(raw), Some(idx)) = (&st.raw, st.current_frame_index()) else {
                    let msg = "240 × 135";
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.35);
                    cr.set_font_size(14.0);
                    if let Ok(ext) = cr.text_extents(msg) {
                        cr.move_to(
                            (width as f64 - ext.width()) * 0.5,
                            (height as f64 + ext.height()) * 0.5,
                        );
                        let _ = cr.show_text(msg);
                    }
                    return;
                };
                let rgb = crop_and_resize(
                    &raw.frames[idx],
                    DISPLAY_WIDTH,
                    DISPLAY_HEIGHT,
                    Some(st.crop),
                    FitMode::Stretch,
                );
                if let Ok(surf) = rgb_to_quantized_cairo_surface(&rgb) {
                    let _ = cr.save();
                    cr.scale(
                        width as f64 / DISPLAY_WIDTH as f64,
                        height as f64 / DISPLAY_HEIGHT as f64,
                    );
                    let _ = cr.set_source_surface(&surf, 0.0, 0.0);
                    let _ = cr.paint();
                    let _ = cr.restore();
                }
            });
        }
    }

    fn wire_gestures(&self) {
        let drag = gtk4::GestureDrag::new();

        {
            let st_ref = self.state.clone();
            let area_ref = self.source_area.clone();
            drag.connect_drag_begin(move |_, sx, sy| {
                let mut st = st_ref.borrow_mut();
                let Some(raw) = &st.raw else { return };
                let aw = area_ref.width() as f64;
                let ah = area_ref.height() as f64;
                let (dx, dy, dw, dh) = fitted_image_box(aw, ah, raw.width, raw.height);
                if dw <= 1.0 || dh <= 1.0 {
                    return;
                }

                let cx = dx + st.crop.x * dw;
                let cy = dy + st.crop.y * dh;
                let cw = st.crop.w * dw;
                let ch = st.crop.h * dh;

                let dist = |x: f64, y: f64| ((sx - x).powi(2) + (sy - y).powi(2)).sqrt();
                let mode = if dist(cx, cy) <= HIT_RADIUS {
                    DragMode::ResizeTL
                } else if dist(cx + cw, cy) <= HIT_RADIUS {
                    DragMode::ResizeTR
                } else if dist(cx, cy + ch) <= HIT_RADIUS {
                    DragMode::ResizeBL
                } else if dist(cx + cw, cy + ch) <= HIT_RADIUS {
                    DragMode::ResizeBR
                } else if sx >= cx && sx <= cx + cw && sy >= cy && sy <= cy + ch {
                    DragMode::Move
                } else {
                    DragMode::NewRect
                };

                st.drag = Some(DragState {
                    mode,
                    start_x: sx - dx,
                    start_y: sy - dy,
                    initial_crop: st.crop,
                });
            });
        }

        {
            let st_ref = self.state.clone();
            let src_ref = self.source_area.clone();
            let lcd_ref = self.lcd_area.clone();
            drag.connect_drag_update(move |_, ox, oy| {
                let mut st = st_ref.borrow_mut();
                let (Some(raw), Some(drag_st)) = (&st.raw, &st.drag) else {
                    return;
                };
                let aw = src_ref.width() as f64;
                let ah = src_ref.height() as f64;
                let (_dx, _dy, dw, dh) = fitted_image_box(aw, ah, raw.width, raw.height);
                let new_crop =
                    apply_drag(drag_st, ox, oy, dw, dh, raw.width, raw.height, st.aspect_locked);
                st.crop = new_crop;
                drop(st);
                src_ref.queue_draw();
                lcd_ref.queue_draw();
            });
        }

        {
            let this = self.clone();
            drag.connect_drag_end(move |_, _, _| {
                this.state.borrow_mut().drag = None;
                this.notify_crop_changed();
            });
        }

        self.source_area.add_controller(drag);
    }

    fn wire_controls(&self, reset_btn: gtk4::Button) {
        {
            let this = self.clone();
            self.ratio_locked_btn.connect_toggled(move |btn| {
                if !btn.is_active() || this.suppress_controls.get() {
                    return;
                }
                {
                    let mut st = this.state.borrow_mut();
                    st.aspect_locked = true;
                    if let Some(raw) = &st.raw {
                        st.crop =
                            CropRect::centered_aspect(raw.width, raw.height, DISPLAY_WIDTH, DISPLAY_HEIGHT);
                    }
                }
                this.refresh_labels();
                this.redraw();
                this.notify_crop_changed();
            });
        }

        {
            let this = self.clone();
            self.ratio_free_btn.connect_toggled(move |btn| {
                if !btn.is_active() || this.suppress_controls.get() {
                    return;
                }
                this.state.borrow_mut().aspect_locked = false;
                this.refresh_labels();
                this.redraw();
                this.notify_crop_changed();
            });
        }

        {
            let this = self.clone();
            reset_btn.connect_clicked(move |_| {
                {
                    let mut st = this.state.borrow_mut();
                    if let Some(raw) = &st.raw {
                        st.crop = if st.aspect_locked {
                            CropRect::centered_aspect(
                                raw.width,
                                raw.height,
                                DISPLAY_WIDTH,
                                DISPLAY_HEIGHT,
                            )
                        } else {
                            CropRect::full()
                        };
                    }
                }
                this.redraw();
                this.notify_crop_changed();
            });
        }

        {
            let this = self.clone();
            self.play_btn.connect_clicked(move |_| {
                {
                    let mut st = this.state.borrow_mut();
                    st.playing = !st.playing;
                    st.last_tick = Instant::now();
                }
                this.refresh_labels();
            });
        }
    }

    fn start_animation_timer(&self) {
        let this = self.clone();
        glib::timeout_add_local(Duration::from_millis(10), move || {
            let mut advance = false;
            {
                let mut st = this.state.borrow_mut();
                let count = st.active_indices().len();
                if st.playing && count > 1 {
                    let delay = Duration::from_millis(st.effective_delay_ms() as u64);
                    if st.last_tick.elapsed() >= delay {
                        st.frame_cursor = (st.frame_cursor + 1) % count;
                        st.last_tick += delay;
                        if st.last_tick.elapsed() >= delay {
                            st.last_tick = Instant::now();
                        }
                        advance = true;
                    }
                }
            }
            if advance {
                this.refresh_labels();
                this.redraw();
            }
            glib::ControlFlow::Continue
        });
    }
}
