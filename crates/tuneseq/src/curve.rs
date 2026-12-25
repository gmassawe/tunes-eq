//! Theme-aware Cairo EQ Frequency-Response Curve canvas.
//!
//! Renders the calculated combined equalizer transfer curve with 3-zone color coding
//! (cyan bass -> amber mids -> coral highs) matching the 12-band studio faders below,
//! plus independent Right-channel curve plotting when L/R split mode is active.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::cairo::LinearGradient;
use gtk4::prelude::*;
use gtk4::DrawingArea;
use tunes_common::constants::DEFAULT_SAMPLE_RATE;
use tunes_common::eq::EqConfig;
use tunes_dsp::evaluate_curve;

const MIN_FREQ_HZ: f64 = 20.0;
const MAX_FREQ_HZ: f64 = 20_000.0;
const GRID_FREQS: &[(f64, &str)] = &[
    (31.0, "31"),
    (63.0, "63"),
    (125.0, "125"),
    (250.0, "250"),
    (500.0, "500"),
    (1_000.0, "1k"),
    (2_000.0, "2k"),
    (4_000.0, "4k"),
    (8_000.0, "8k"),
    (16_000.0, "16k"),
];

#[derive(Clone)]
pub struct CurveState {
    pub eq: EqConfig,
    pub sample_rate_hz: u32,
    pub show_grid: bool,
}

impl Default for CurveState {
    fn default() -> Self {
        Self {
            eq: EqConfig::flat_12_band(),
            sample_rate_hz: DEFAULT_SAMPLE_RATE,
            show_grid: true,
        }
    }
}

pub fn build_curve_canvas(state: Rc<RefCell<CurveState>>) -> DrawingArea {
    let area = DrawingArea::builder()
        .content_width(540)
        .content_height(104)
        .hexpand(true)
        .vexpand(false)
        .accessible_role(gtk4::AccessibleRole::Img)
        .build();
    area.update_property(&[gtk4::accessible::Property::Label(
        "Calculated equalizer frequency response curve from 20 Hz to 20 kHz",
    )]);

    area.set_draw_func(move |widget, cr, width, height| {
        let w = f64::from(width);
        let h = f64::from(height);
        if w < 40.0 || h < 40.0 {
            return;
        }

        let st = state.borrow();
        let fg = widget.color();
        let is_dark = (fg.red() + fg.green() + fg.blue()) / 3.0 > 0.5;

        let pad_left = 34.0;
        let pad_right = 12.0;
        let pad_top = 12.0;
        let pad_bottom = 18.0;
        let plot_w = (w - pad_left - pad_right).max(10.0);
        let plot_h = (h - pad_top - pad_bottom).max(10.0);

        let db_range = if st.eq.extended_gain_range {
            24.0
        } else {
            14.0
        };
        let freq_to_x = |f: f64| -> f64 {
            let t = (f.clamp(MIN_FREQ_HZ, MAX_FREQ_HZ).ln() - MIN_FREQ_HZ.ln())
                / (MAX_FREQ_HZ.ln() - MIN_FREQ_HZ.ln());
            pad_left + t * plot_w
        };
        let db_to_y = |db: f64| -> f64 {
            let clamped = db.clamp(-db_range, db_range);
            pad_top + (0.5 - clamped / (2.0 * db_range)) * plot_h
        };

        cr.select_font_face(
            "Sans",
            gtk4::cairo::FontSlant::Normal,
            gtk4::cairo::FontWeight::Normal,
        );
        cr.set_font_size(9.5);
        cr.set_line_width(1.0);

        // 1. Subtle horizontal dB gridlines and axis labels
        let db_ticks: &[f64] = if st.eq.extended_gain_range {
            &[-24.0, -12.0, 0.0, 12.0, 24.0]
        } else {
            &[-12.0, -6.0, 0.0, 6.0, 12.0]
        };
        for &db in db_ticks {
            let y = db_to_y(db);
            if st.show_grid || db == 0.0 {
                let alpha = if db == 0.0 { 0.30 } else { 0.09 };
                cr.set_source_rgba(
                    f64::from(fg.red()),
                    f64::from(fg.green()),
                    f64::from(fg.blue()),
                    alpha,
                );
                cr.move_to(pad_left, y);
                cr.line_to(pad_left + plot_w, y);
                let _ = cr.stroke();
            }

            if db == 0.0 || db.abs() == 12.0 || db.abs() == 24.0 {
                cr.set_source_rgba(
                    f64::from(fg.red()),
                    f64::from(fg.green()),
                    f64::from(fg.blue()),
                    0.58,
                );
                let label = if db > 0.0 {
                    format!("+{db:.0}")
                } else {
                    format!("{db:.0}")
                };
                cr.move_to(4.0, y + 3.2);
                let _ = cr.show_text(&label);
            }
        }

        // 2. Vertical frequency guides
        for &(freq, label) in GRID_FREQS {
            let x = freq_to_x(freq);
            if st.show_grid {
                cr.set_source_rgba(
                    f64::from(fg.red()),
                    f64::from(fg.green()),
                    f64::from(fg.blue()),
                    0.07,
                );
                cr.move_to(x, pad_top);
                cr.line_to(x, pad_top + plot_h);
                let _ = cr.stroke();
            }
            cr.set_source_rgba(
                f64::from(fg.red()),
                f64::from(fg.green()),
                f64::from(fg.blue()),
                0.55,
            );
            let ext = cr.text_extents(label).ok();
            let tw = ext.map(|e| e.width()).unwrap_or(12.0);
            cr.move_to((x - tw * 0.5).clamp(pad_left, w - tw - 4.0), h - 4.0);
            let _ = cr.show_text(label);
        }

        // 3. Three-zone horizontal gradient (cyan bass -> amber mids -> coral highs)
        let stroke_grad = LinearGradient::new(pad_left, 0.0, pad_left + plot_w, 0.0);
        let fill_grad = LinearGradient::new(pad_left, 0.0, pad_left + plot_w, 0.0);
        let stroke_alpha = if st.eq.bypass { 0.42 } else { 0.98 };
        let fill_alpha = if st.eq.bypass { 0.06 } else { 0.16 };

        if st.eq.bypass {
            let (r, g, b) = (
                f64::from(fg.red()),
                f64::from(fg.green()),
                f64::from(fg.blue()),
            );
            stroke_grad.add_color_stop_rgba(0.0, r, g, b, stroke_alpha);
            stroke_grad.add_color_stop_rgba(1.0, r, g, b, stroke_alpha);
            fill_grad.add_color_stop_rgba(0.0, r, g, b, fill_alpha);
            fill_grad.add_color_stop_rgba(1.0, r, g, b, fill_alpha);
        } else if is_dark {
            // Cyan (#38bdf8) -> Amber (#f5b041) -> Coral (#fb7185)
            stroke_grad.add_color_stop_rgba(0.00, 0.220, 0.741, 0.973, stroke_alpha);
            stroke_grad.add_color_stop_rgba(0.38, 0.220, 0.741, 0.973, stroke_alpha);
            stroke_grad.add_color_stop_rgba(0.55, 0.961, 0.690, 0.255, stroke_alpha);
            stroke_grad.add_color_stop_rgba(0.75, 0.961, 0.690, 0.255, stroke_alpha);
            stroke_grad.add_color_stop_rgba(0.92, 0.984, 0.443, 0.522, stroke_alpha);
            stroke_grad.add_color_stop_rgba(1.00, 0.984, 0.443, 0.522, stroke_alpha);

            fill_grad.add_color_stop_rgba(0.00, 0.220, 0.741, 0.973, fill_alpha);
            fill_grad.add_color_stop_rgba(0.55, 0.961, 0.690, 0.255, fill_alpha);
            fill_grad.add_color_stop_rgba(1.00, 0.984, 0.443, 0.522, fill_alpha);
        } else {
            // Verified light zone colors: #0369a1 -> #b45309 -> #be123c
            stroke_grad.add_color_stop_rgba(0.00, 0.012, 0.412, 0.631, stroke_alpha);
            stroke_grad.add_color_stop_rgba(0.38, 0.012, 0.412, 0.631, stroke_alpha);
            stroke_grad.add_color_stop_rgba(0.55, 0.706, 0.325, 0.035, stroke_alpha);
            stroke_grad.add_color_stop_rgba(0.75, 0.706, 0.325, 0.035, stroke_alpha);
            stroke_grad.add_color_stop_rgba(0.92, 0.745, 0.071, 0.235, stroke_alpha);
            stroke_grad.add_color_stop_rgba(1.00, 0.745, 0.071, 0.235, stroke_alpha);

            fill_grad.add_color_stop_rgba(0.00, 0.012, 0.412, 0.631, fill_alpha);
            fill_grad.add_color_stop_rgba(0.55, 0.706, 0.325, 0.035, fill_alpha);
            fill_grad.add_color_stop_rgba(1.00, 0.745, 0.071, 0.235, fill_alpha);
        }

        // 4. Primary (Left / Linked) EQ curve
        let points_left =
            evaluate_curve(&st.eq.bands_left, st.eq.preamp_db, st.sample_rate_hz, 220);
        if points_left.len() >= 2 {
            let zero_y = db_to_y(0.0);
            cr.new_path();
            cr.move_to(freq_to_x(points_left[0].0), zero_y);
            for &(f, db) in &points_left {
                cr.line_to(freq_to_x(f), db_to_y(db));
            }
            if let Some(&(last_f, _)) = points_left.last() {
                cr.line_to(freq_to_x(last_f), zero_y);
            }
            cr.close_path();
            let _ = cr.set_source(&fill_grad);
            let _ = cr.fill();

            cr.new_path();
            for (idx, &(f, db)) in points_left.iter().enumerate() {
                let x = freq_to_x(f);
                let y = db_to_y(db);
                if idx == 0 {
                    cr.move_to(x, y);
                } else {
                    cr.line_to(x, y);
                }
            }
            let _ = cr.set_source(&stroke_grad);
            cr.set_line_width(2.4);
            let _ = cr.stroke();
        }

        // Optional Right-channel dashed curve when L/R split mode is active
        if !st.eq.channel_linked {
            let points_right =
                evaluate_curve(&st.eq.bands_right, st.eq.preamp_db, st.sample_rate_hz, 220);
            if points_right.len() >= 2 {
                cr.save().ok();
                cr.set_dash(&[4.0, 3.0], 0.0);
                cr.new_path();
                for (idx, &(f, db)) in points_right.iter().enumerate() {
                    let x = freq_to_x(f);
                    let y = db_to_y(db);
                    if idx == 0 {
                        cr.move_to(x, y);
                    } else {
                        cr.line_to(x, y);
                    }
                }
                if is_dark {
                    cr.set_source_rgba(0.961, 0.690, 0.255, 0.85);
                } else {
                    cr.set_source_rgba(0.706, 0.325, 0.035, 0.85);
                }
                cr.set_line_width(1.8);
                let _ = cr.stroke();
                cr.restore().ok();
            }
        }

        // 5. Zone-colored luminous ring nodes on the curve
        for band in &st.eq.bands_left {
            if !band.enabled {
                continue;
            }
            let x = freq_to_x(band.frequency_hz);
            let y = db_to_y(band.gain_db + st.eq.preamp_db);
            let (nr, ng, nb) = zone_rgb(band.frequency_hz, is_dark, st.eq.bypass);

            cr.arc(x, y, 3.8, 0.0, std::f64::consts::TAU);
            if is_dark {
                cr.set_source_rgba(0.075, 0.098, 0.149, 1.0);
            } else {
                cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
            }
            let _ = cr.fill();

            cr.arc(x, y, 3.8, 0.0, std::f64::consts::TAU);
            cr.set_source_rgba(nr, ng, nb, if st.eq.bypass { 0.45 } else { 1.0 });
            cr.set_line_width(2.0);
            let _ = cr.stroke();
        }
    });

    area
}

fn zone_rgb(freq_hz: f64, is_dark: bool, bypass: bool) -> (f64, f64, f64) {
    if bypass {
        return if is_dark {
            (0.60, 0.65, 0.72)
        } else {
            (0.40, 0.45, 0.52)
        };
    }
    if freq_hz <= 300.0 {
        if is_dark {
            (0.220, 0.741, 0.973)
        } else {
            (0.012, 0.412, 0.631)
        }
    } else if freq_hz <= 2_500.0 {
        if is_dark {
            (0.961, 0.690, 0.255)
        } else {
            (0.706, 0.325, 0.035)
        }
    } else if is_dark {
        (0.984, 0.443, 0.522)
    } else {
        (0.745, 0.071, 0.235)
    }
}
