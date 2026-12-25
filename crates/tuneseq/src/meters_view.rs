//! Smooth 60 FPS Cairo Stereo Input/Output Peak Meters with Studio PPM Ballistics.
//!
//! Replacing `GtkLevelBar` + `GtkLabel` polling with a dedicated `DrawingArea` eliminates
//! 60 Hz `queue_allocate()` layout reflows and CSS invalidations across the window while
//! delivering smooth dB-domain PPM falloff and peak-hold ticks.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::cairo::LinearGradient;
use gtk4::prelude::*;
use gtk4::DrawingArea;
use tunes_dsp::sanitize::linear_to_db;

const FLOOR_DB: f64 = -60.0;
const SILENCE_DB: f64 = -90.0;
const RELEASE_DB_PER_FRAME: f64 = 0.55; // ~33 dB/s at 60 Hz (classic studio PPM)
const PEAK_HOLD_FRAMES: u8 = 24; // ~400 ms hang time
const PEAK_FALL_DB_PER_FRAME: f64 = 0.30;

#[derive(Clone, Copy, Debug)]
struct ChannelMeter {
    pending_db: f64,
    display_db: f64,
    peak_db: f64,
    peak_hold_ticks: u8,
    clipping: bool,
}

impl Default for ChannelMeter {
    fn default() -> Self {
        Self {
            pending_db: SILENCE_DB,
            display_db: SILENCE_DB,
            peak_db: SILENCE_DB,
            peak_hold_ticks: 0,
            clipping: false,
        }
    }
}

impl ChannelMeter {
    fn ingest_linear(&mut self, peak_linear: f32) {
        if peak_linear >= 1.0 {
            self.clipping = true;
        }
        let db = if peak_linear <= 1.0e-5 {
            SILENCE_DB
        } else {
            linear_to_db(f64::from(peak_linear)).clamp(SILENCE_DB, 6.0)
        };
        if db > self.pending_db {
            self.pending_db = db;
        }
    }

    fn tick(&mut self) -> bool {
        let prev_disp = self.display_db;
        let prev_peak = self.peak_db;

        let target = self.pending_db;
        self.pending_db = SILENCE_DB;

        if target >= self.display_db {
            // Responsive yet smooth attack in dB space.
            let delta = target - self.display_db;
            if delta > 18.0 {
                self.display_db = target;
            } else {
                self.display_db += delta * 0.72;
            }
        } else {
            self.display_db = (self.display_db - RELEASE_DB_PER_FRAME).max(SILENCE_DB);
        }

        if target >= self.peak_db {
            self.peak_db = target;
            self.peak_hold_ticks = PEAK_HOLD_FRAMES;
        } else if self.peak_hold_ticks > 0 {
            self.peak_hold_ticks -= 1;
        } else {
            self.peak_db = (self.peak_db - PEAK_FALL_DB_PER_FRAME).max(self.display_db);
        }

        if self.peak_db < -0.1 {
            self.clipping = false;
        }

        (self.display_db - prev_disp).abs() >= 0.04 || (self.peak_db - prev_peak).abs() >= 0.04
    }
}

#[derive(Default, Clone, Copy, Debug)]
pub struct StereoMetersState {
    in_l: ChannelMeter,
    in_r: ChannelMeter,
    out_l: ChannelMeter,
    out_r: ChannelMeter,
}

impl StereoMetersState {
    pub fn ingest(&mut self, in_l: f32, in_r: f32, out_l: f32, out_r: f32) {
        self.in_l.ingest_linear(in_l);
        self.in_r.ingest_linear(in_r);
        self.out_l.ingest_linear(out_l);
        self.out_r.ingest_linear(out_r);
    }

    pub fn tick(&mut self) -> bool {
        let mut changed = false;
        changed |= self.in_l.tick();
        changed |= self.in_r.tick();
        changed |= self.out_l.tick();
        changed |= self.out_r.tick();
        changed
    }

    pub fn input_readout_db(&self) -> f64 {
        self.in_l.display_db.max(self.in_r.display_db)
    }

    pub fn output_readout_db(&self) -> f64 {
        self.out_l.display_db.max(self.out_r.display_db)
    }
}

pub fn build_meters_canvas(state: Rc<RefCell<StereoMetersState>>) -> DrawingArea {
    let area = DrawingArea::builder()
        .content_width(196)
        .content_height(78)
        .hexpand(true)
        .vexpand(false)
        .accessible_role(gtk4::AccessibleRole::Img)
        .build();
    area.update_property(&[gtk4::accessible::Property::Label(
        "Real-time stereo input and output peak level meters",
    )]);

    area.set_draw_func(move |widget, cr, width, height| {
        let w = f64::from(width);
        let h = f64::from(height);
        if w < 80.0 || h < 50.0 {
            return;
        }

        let st = *state.borrow();
        let fg = widget.color();
        let is_dark = (fg.red() + fg.green() + fg.blue()) / 3.0 > 0.5;

        draw_meter_section(
            cr,
            0.0,
            2.0,
            w,
            "Input",
            st.in_l,
            st.in_r,
            st.input_readout_db(),
            fg,
            is_dark,
        );
        draw_meter_section(
            cr,
            0.0,
            (h * 0.52).round(),
            w,
            "Output",
            st.out_l,
            st.out_r,
            st.output_readout_db(),
            fg,
            is_dark,
        );
    });

    area
}

#[allow(clippy::too_many_arguments)]
fn draw_meter_section(
    cr: &gtk4::cairo::Context,
    x: f64,
    y: f64,
    w: f64,
    title: &str,
    left: ChannelMeter,
    right: ChannelMeter,
    readout_db: f64,
    fg: gtk4::gdk::RGBA,
    is_dark: bool,
) {
    let fr = f64::from(fg.red());
    let fg_c = f64::from(fg.green());
    let fb = f64::from(fg.blue());

    // Header row: title left, dBFS readout right
    cr.select_font_face(
        "Sans",
        gtk4::cairo::FontSlant::Normal,
        gtk4::cairo::FontWeight::Normal,
    );
    cr.set_font_size(10.0);
    cr.set_source_rgba(fr, fg_c, fb, 0.72);
    cr.move_to(x, y + 9.5);
    let _ = cr.show_text(title);

    let db_text = if readout_db <= FLOOR_DB + 0.1 {
        "-inf dB".to_string()
    } else {
        format!("{readout_db:+.1} dB")
    };
    let ext = cr.text_extents(&db_text).ok();
    let tw = ext.map(|e| e.width()).unwrap_or(36.0);
    cr.move_to((x + w - tw).max(x + 42.0), y + 9.5);
    let _ = cr.show_text(&db_text);

    // Stereo L / R bars
    let bar_x = x + 13.0;
    let bar_w = (w - 13.0).max(20.0);
    let bar_h = 6.0;

    draw_channel_bar(cr, x, bar_x, y + 14.5, bar_w, bar_h, "L", left, fg, is_dark);
    draw_channel_bar(
        cr,
        x,
        bar_x,
        y + 24.0,
        bar_w,
        bar_h,
        "R",
        right,
        fg,
        is_dark,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_channel_bar(
    cr: &gtk4::cairo::Context,
    lbl_x: f64,
    bar_x: f64,
    bar_y: f64,
    bar_w: f64,
    bar_h: f64,
    ch_label: &str,
    ch: ChannelMeter,
    fg: gtk4::gdk::RGBA,
    is_dark: bool,
) {
    cr.set_font_size(9.0);
    cr.set_source_rgba(
        f64::from(fg.red()),
        f64::from(fg.green()),
        f64::from(fg.blue()),
        0.58,
    );
    cr.move_to(lbl_x, bar_y + bar_h - 0.5);
    let _ = cr.show_text(ch_label);

    // Recessed trough
    if is_dark {
        cr.set_source_rgba(0.16, 0.21, 0.31, 0.78);
    } else {
        cr.set_source_rgba(0.79, 0.83, 0.89, 0.82);
    }
    rounded_rect(cr, bar_x, bar_y, bar_w, bar_h, 3.0);
    let _ = cr.fill();

    let level_frac = ((ch.display_db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0);
    if level_frac > 0.004 {
        let fill_w = (bar_w * level_frac).max(3.0);
        let grad = LinearGradient::new(bar_x, 0.0, bar_x + bar_w, 0.0);
        if is_dark {
            // Cyan -> Sky -> Amber (-12..-6 dB) -> Coral/Red (-3..0 dB)
            grad.add_color_stop_rgba(0.00, 0.220, 0.741, 0.973, 0.96);
            grad.add_color_stop_rgba(0.76, 0.220, 0.741, 0.973, 0.96);
            grad.add_color_stop_rgba(0.88, 0.961, 0.690, 0.255, 0.98);
            grad.add_color_stop_rgba(0.98, 0.984, 0.443, 0.522, 0.98);
        } else {
            grad.add_color_stop_rgba(0.00, 0.012, 0.412, 0.631, 0.96);
            grad.add_color_stop_rgba(0.76, 0.012, 0.412, 0.631, 0.96);
            grad.add_color_stop_rgba(0.88, 0.706, 0.325, 0.035, 0.98);
            grad.add_color_stop_rgba(0.98, 0.745, 0.071, 0.235, 0.98);
        }
        let _ = cr.set_source(&grad);
        rounded_rect(cr, bar_x, bar_y, fill_w, bar_h, 3.0);
        let _ = cr.fill();
    }

    // Floating peak-hold marker
    let peak_frac = ((ch.peak_db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0);
    if peak_frac > 0.015 {
        let px = (bar_x + bar_w * peak_frac - 1.5).clamp(bar_x, bar_x + bar_w - 2.0);
        if ch.clipping || ch.peak_db >= -1.0 {
            if is_dark {
                cr.set_source_rgba(0.984, 0.443, 0.522, 0.98);
            } else {
                cr.set_source_rgba(0.745, 0.071, 0.235, 0.98);
            }
        } else if ch.peak_db >= -6.0 {
            if is_dark {
                cr.set_source_rgba(0.961, 0.690, 0.255, 0.95);
            } else {
                cr.set_source_rgba(0.706, 0.325, 0.035, 0.95);
            }
        } else if is_dark {
            cr.set_source_rgba(0.82, 0.94, 1.0, 0.88);
        } else {
            cr.set_source_rgba(0.08, 0.24, 0.48, 0.85);
        }
        rounded_rect(cr, px, bar_y, 2.0, bar_h, 1.0);
        let _ = cr.fill();
    }
}

fn rounded_rect(cr: &gtk4::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let rad = r.min(w * 0.5).min(h * 0.5);
    cr.new_sub_path();
    cr.arc(x + w - rad, y + rad, rad, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(
        x + w - rad,
        y + h - rad,
        rad,
        0.0,
        std::f64::consts::FRAC_PI_2,
    );
    cr.arc(
        x + rad,
        y + h - rad,
        rad,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    );
    cr.arc(
        x + rad,
        y + rad,
        rad,
        std::f64::consts::PI,
        1.5 * std::f64::consts::PI,
    );
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meters_decay_smoothly_without_snapping_to_silence_between_quantums() {
        let mut meters = StereoMetersState::default();
        // Simulate a -6 dBFS input/output peak (~0.5 linear).
        meters.ingest(0.5, 0.5, 0.5, 0.5);
        assert!(meters.tick());
        let after_attack = meters.input_readout_db();
        assert!(
            (after_attack - (-6.02)).abs() < 0.25,
            "expected attack near -6 dBFS, got {after_attack}"
        );

        // Next 3 frames receive 0.0 (e.g. inter-quantum gap): meter must coast down smoothly,
        // NOT snap to -inf dB.
        for _ in 0..3 {
            meters.ingest(0.0, 0.0, 0.0, 0.0);
            assert!(meters.tick());
        }
        let after_gap = meters.input_readout_db();
        assert!(
            after_gap > -9.0 && after_gap < after_attack,
            "expected smooth PPM falloff (~1.65 dB over 3 frames), got {after_gap}"
        );
    }
}
