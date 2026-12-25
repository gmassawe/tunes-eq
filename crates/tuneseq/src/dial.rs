//! Interactive circular Cairo Preamp arc dial styled after studio console hardware.
//!
//! Supports vertical pointer drag, scroll-wheel adjustment, and double-click reset to 0.0 dB.
//! Always paired with a keyboard-accessible SpinButton for exact numeric entry and screen readers.

use std::cell::Cell;
use std::f64::consts::PI;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{
    DrawingArea, EventControllerScroll, EventControllerScrollFlags, GestureClick, GestureDrag,
};
use tunes_common::eq::{MAX_PREAMP_DB, MIN_PREAMP_DB};

#[derive(Clone)]
pub struct PreampDial {
    pub widget: DrawingArea,
    value_db: Rc<Cell<f64>>,
    bypassed: Rc<Cell<bool>>,
}

impl PreampDial {
    pub fn new(on_change: Rc<dyn Fn(f64, bool)>) -> Self {
        let value_db = Rc::new(Cell::new(0.0_f64));
        let bypassed = Rc::new(Cell::new(false));

        let widget = DrawingArea::builder()
            .content_width(120)
            .content_height(114)
            .hexpand(false)
            .vexpand(false)
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::Center)
            .accessible_role(gtk4::AccessibleRole::Slider)
            .tooltip_text("Preamp gain (-24.0 to +24.0 dB). Drag vertically, scroll, or double-click to reset.")
            .build();
        widget.update_property(&[gtk4::accessible::Property::Label(
            "Master preamp gain dial in decibels",
        )]);

        // Cairo rendering
        {
            let val_c = Rc::clone(&value_db);
            let byp_c = Rc::clone(&bypassed);
            widget.set_draw_func(move |w, cr, width, height| {
                let wf = f64::from(width);
                let hf = f64::from(height);
                if wf < 40.0 || hf < 40.0 {
                    return;
                }

                let db = val_c.get().clamp(MIN_PREAMP_DB, MAX_PREAMP_DB);
                let is_byp = byp_c.get();
                let fg = w.color();
                let is_dark = (fg.red() + fg.green() + fg.blue()) / 3.0 > 0.5;

                let cx = wf * 0.5;
                let cy = hf * 0.52;
                let radius = (wf.min(hf) * 0.40).max(24.0);
                let line_w = 8.5;

                // 270-degree sweep: 135 deg (bottom-left) clockwise to 45 deg (bottom-right)
                let start_ang = 0.75 * PI;
                let total_sweep = 1.50 * PI;
                let end_ang = start_ang + total_sweep;
                let zero_ang = start_ang + total_sweep * 0.5; // 12 o'clock (-90 deg / 270 deg)
                let frac = ((db - MIN_PREAMP_DB) / (MAX_PREAMP_DB - MIN_PREAMP_DB)).clamp(0.0, 1.0);
                let val_ang = start_ang + total_sweep * frac;

                // Subtle recessed inner dial plate
                cr.arc(cx, cy, radius - 7.5, 0.0, 2.0 * PI);
                if is_dark {
                    cr.set_source_rgba(0.06, 0.08, 0.13, 0.92);
                } else {
                    cr.set_source_rgba(0.92, 0.94, 0.97, 0.95);
                }
                let _ = cr.fill();

                // Background arc track
                cr.set_line_cap(gtk4::cairo::LineCap::Round);
                cr.set_line_width(line_w);
                cr.arc(cx, cy, radius, start_ang, end_ang);
                if is_dark {
                    cr.set_source_rgba(0.20, 0.25, 0.36, 0.85);
                } else {
                    cr.set_source_rgba(0.78, 0.82, 0.88, 0.95);
                }
                let _ = cr.stroke();

                // 0 dB center notch tick at 12 o'clock
                let tick_inner = radius - 10.5;
                let tick_outer = radius + 6.5;
                cr.set_line_width(1.6);
                cr.set_source_rgba(
                    f64::from(fg.red()),
                    f64::from(fg.green()),
                    f64::from(fg.blue()),
                    0.35,
                );
                cr.move_to(
                    cx + zero_ang.cos() * tick_inner,
                    cy + zero_ang.sin() * tick_inner,
                );
                cr.line_to(
                    cx + zero_ang.cos() * tick_outer,
                    cy + zero_ang.sin() * tick_outer,
                );
                let _ = cr.stroke();

                // Active progress arc (color adapts cleanly to boost/cut state)
                let (r, g, b) = if is_byp {
                    (0.55, 0.60, 0.68)
                } else if db > 6.0 {
                    if is_dark {
                        (0.961, 0.690, 0.255) // amber
                    } else {
                        (0.706, 0.325, 0.035)
                    }
                } else if is_dark {
                    (0.220, 0.741, 0.973) // #38bdf8 sky cyan
                } else {
                    (0.110, 0.369, 0.839) // #1c5ed6 cobalt
                };

                if frac > 0.005 {
                    // Subtle outer glow in dark mode
                    if is_dark && !is_byp {
                        cr.set_line_width(line_w + 5.0);
                        cr.arc(cx, cy, radius, start_ang, val_ang);
                        cr.set_source_rgba(r, g, b, 0.20);
                        let _ = cr.stroke();
                    }

                    cr.set_line_width(line_w);
                    cr.arc(cx, cy, radius, start_ang, val_ang);
                    cr.set_source_rgba(r, g, b, if is_byp { 0.45 } else { 0.98 });
                    let _ = cr.stroke();
                }

                // Luminous endpoint dot on arc tip
                let tip_x = cx + val_ang.cos() * radius;
                let tip_y = cy + val_ang.sin() * radius;
                cr.arc(tip_x, tip_y, 4.2, 0.0, 2.0 * PI);
                if is_dark {
                    cr.set_source_rgba(0.95, 0.97, 1.0, if is_byp { 0.5 } else { 0.98 });
                } else {
                    cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
                }
                let _ = cr.fill();

                // Center numeric readout
                cr.select_font_face(
                    "Sans",
                    gtk4::cairo::FontSlant::Normal,
                    gtk4::cairo::FontWeight::Bold,
                );
                cr.set_font_size(15.5);
                let text = format!("{:+.1} dB", db);
                let ext = cr.text_extents(&text).ok();
                let tw = ext.map(|e| e.width()).unwrap_or(44.0);
                cr.set_source_rgba(
                    f64::from(fg.red()),
                    f64::from(fg.green()),
                    f64::from(fg.blue()),
                    0.96,
                );
                cr.move_to(cx - tw * 0.5, cy + 2.0);
                let _ = cr.show_text(&text);

                // Caption below numeric readout
                cr.select_font_face(
                    "Sans",
                    gtk4::cairo::FontSlant::Normal,
                    gtk4::cairo::FontWeight::Normal,
                );
                cr.set_font_size(9.5);
                let sub = "Preamp";
                let sub_ext = cr.text_extents(sub).ok();
                let sw = sub_ext.map(|e| e.width()).unwrap_or(32.0);
                cr.set_source_rgba(
                    f64::from(fg.red()),
                    f64::from(fg.green()),
                    f64::from(fg.blue()),
                    0.62,
                );
                cr.move_to(cx - sw * 0.5, cy + 17.0);
                let _ = cr.show_text(sub);
            });
        }

        // Vertical drag interaction
        {
            let drag = GestureDrag::new();
            let start_val = Rc::new(Cell::new(0.0_f64));
            let val_begin = Rc::clone(&value_db);
            let sv_begin = Rc::clone(&start_val);
            drag.connect_drag_begin(move |_, _, _| {
                sv_begin.set(val_begin.get());
            });

            let val_upd = Rc::clone(&value_db);
            let sv_upd = Rc::clone(&start_val);
            let w_upd = widget.clone();
            let cb_upd = Rc::clone(&on_change);
            drag.connect_drag_update(move |_, _, dy| {
                // Drag up increases gain, drag down decreases gain (150px full 48 dB range)
                let delta = (-dy / 150.0) * 24.0;
                let next = ((sv_upd.get() + delta) * 10.0).round() / 10.0;
                let clamped = next.clamp(MIN_PREAMP_DB, MAX_PREAMP_DB);
                if (clamped - val_upd.get()).abs() >= 0.05 {
                    val_upd.set(clamped);
                    w_upd.queue_draw();
                    cb_upd(clamped, false);
                }
            });

            let val_end = Rc::clone(&value_db);
            let cb_end = Rc::clone(&on_change);
            drag.connect_drag_end(move |_, _, _| {
                cb_end(val_end.get(), true);
            });
            widget.add_controller(drag);
        }

        // Scroll wheel interaction
        {
            let scroll = EventControllerScroll::new(EventControllerScrollFlags::VERTICAL);
            let val_c = Rc::clone(&value_db);
            let w_c = widget.clone();
            let cb_c = Rc::clone(&on_change);
            scroll.connect_scroll(move |_, _, dy| {
                let step = if dy < 0.0 { 0.5 } else { -0.5 };
                let next = ((val_c.get() + step) * 10.0).round() / 10.0;
                let clamped = next.clamp(MIN_PREAMP_DB, MAX_PREAMP_DB);
                val_c.set(clamped);
                w_c.queue_draw();
                cb_c(clamped, true);
                gtk4::glib::Propagation::Stop
            });
            widget.add_controller(scroll);
        }

        // Double-click reset to 0.0 dB
        {
            let click = GestureClick::new();
            let val_c = Rc::clone(&value_db);
            let w_c = widget.clone();
            let cb_c = Rc::clone(&on_change);
            click.connect_pressed(move |_, n_press, _, _| {
                if n_press == 2 {
                    val_c.set(0.0);
                    w_c.queue_draw();
                    cb_c(0.0, true);
                }
            });
            widget.add_controller(click);
        }

        Self {
            widget,
            value_db,
            bypassed,
        }
    }

    pub fn set_value(&self, db: f64) {
        let clamped = db.clamp(MIN_PREAMP_DB, MAX_PREAMP_DB);
        if (self.value_db.get() - clamped).abs() > 1e-4 {
            self.value_db.set(clamped);
            self.widget.queue_draw();
        }
    }

    pub fn set_bypassed(&self, is_bypassed: bool) {
        if self.bypassed.replace(is_bypassed) != is_bypassed {
            self.widget.queue_draw();
        }
    }
}
