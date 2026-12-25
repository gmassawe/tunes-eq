//! Dedicated Segmented LED Real-Time Spectrum Analyzer canvas for the Master Output panel.
//!
//! Renders one segmented LED column per active EQ band (matching the 12 standard Graphic EQ
//! channels `31 Hz .. 16 kHz` by default, and dynamically adapting when bands are added,
//! removed, or retuned in Parametric Mode) with 0 / -20 / -40 / -60 dB reference gridlines,
//! band-averaged energy per column, client-side 60 FPS smoothing, and peak-hold caps.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::DrawingArea;
use tunes_common::constants::STANDARD_12_BAND_FREQS_HZ;
use tunes_common::eq::EqConfig;
use tunes_common::ipc::{SpectrumFrame, SpectrumSource};

const SEGMENTS_PER_COL: usize = 16;
const FLOOR_DB: f32 = -90.0;

#[derive(Clone, Debug)]
struct SpectrumColumn {
    center_hz: f32,
    label: String,
    target_mag_db: f32,
    target_peak_db: f32,
    display_mag_db: f32,
    display_peak_db: f32,
}

impl SpectrumColumn {
    fn new(center_hz: f32) -> Self {
        Self {
            center_hz,
            label: format_band_label(center_hz),
            target_mag_db: FLOOR_DB,
            target_peak_db: FLOOR_DB,
            display_mag_db: FLOOR_DB,
            display_peak_db: FLOOR_DB,
        }
    }
}

#[derive(Clone)]
pub struct SpectrumViewState {
    pub enabled: bool,
    pub show_peak_hold: bool,
    pub source: SpectrumSource,
    columns: Vec<SpectrumColumn>,
}

impl Default for SpectrumViewState {
    fn default() -> Self {
        let mut st = Self {
            enabled: true,
            show_peak_hold: true,
            source: SpectrumSource::Output,
            columns: Vec::new(),
        };
        st.set_band_frequencies(&STANDARD_12_BAND_FREQS_HZ);
        st
    }
}

impl SpectrumViewState {
    /// Synchronizes spectrum columns to match the active EQ configuration's bands 1-to-1.
    /// Returns `true` if the band count or center frequencies changed (requiring a redraw).
    pub fn sync_from_eq(&mut self, eq: &EqConfig) -> bool {
        if eq.bands_left.is_empty() {
            return self.set_band_frequencies(&STANDARD_12_BAND_FREQS_HZ);
        }
        let freqs: Vec<f64> = eq.bands_left.iter().map(|b| b.frequency_hz).collect();
        self.set_band_frequencies(&freqs)
    }

    /// Updates column center frequencies (sorted ascending). Preserves live animation levels
    /// without glitching when the band set is unchanged.
    pub fn set_band_frequencies(&mut self, freqs_hz: &[f64]) -> bool {
        let mut sorted: Vec<f32> = freqs_hz
            .iter()
            .copied()
            .filter(|f| f.is_finite() && *f >= 10.0 && *f <= 24_000.0)
            .map(|f| f as f32)
            .collect();
        if sorted.is_empty() {
            sorted = STANDARD_12_BAND_FREQS_HZ
                .iter()
                .map(|&f| f as f32)
                .collect();
        }
        sorted.sort_by(|a, b| a.total_cmp(b));

        let unchanged = self.columns.len() == sorted.len()
            && self
                .columns
                .iter()
                .zip(sorted.iter())
                .all(|(col, &f)| (col.center_hz - f).abs() < 0.5);
        if unchanged {
            return false;
        }

        self.columns = sorted.into_iter().map(SpectrumColumn::new).collect();
        true
    }

    #[cfg(test)]
    pub fn column_count(&self) -> usize {
        self.columns.len()
    }

    /// Updates target column levels by aggregating all FFT bins within each EQ band's log range.
    /// Zero per-frame heap allocations.
    pub fn ingest_frame(&mut self, frame: &SpectrumFrame) {
        if frame.freqs_hz.is_empty()
            || frame.freqs_hz.len() != frame.magnitudes_db.len()
            || self.columns.is_empty()
        {
            return;
        }
        let num_cols = self.columns.len();

        for col_idx in 0..num_cols {
            let center_hz = self.columns[col_idx].center_hz;
            let f_lo = if col_idx == 0 {
                20.0
            } else {
                (self.columns[col_idx - 1].center_hz * center_hz).sqrt()
            };
            let f_hi = if col_idx + 1 >= num_cols {
                20_000.0
            } else {
                (center_hz * self.columns[col_idx + 1].center_hz).sqrt()
            };

            let mut best_mag = FLOOR_DB;
            let mut best_peak = FLOOR_DB;
            let mut matched = false;

            for (i, &freq) in frame.freqs_hz.iter().enumerate() {
                if freq >= f_lo && freq <= f_hi {
                    matched = true;
                    let m = frame.magnitudes_db[i];
                    let p = frame.peaks_db.get(i).copied().unwrap_or(m);
                    if m > best_mag {
                        best_mag = m;
                    }
                    if p > best_peak {
                        best_peak = p;
                    }
                }
            }

            if !matched {
                let mut best_idx = 0usize;
                let mut best_dist = f32::MAX;
                for (i, &freq) in frame.freqs_hz.iter().enumerate() {
                    let dist = (freq.max(1.0).ln() - center_hz.max(1.0).ln()).abs();
                    if dist < best_dist {
                        best_dist = dist;
                        best_idx = i;
                    }
                }
                best_mag = frame.magnitudes_db[best_idx];
                best_peak = frame.peaks_db.get(best_idx).copied().unwrap_or(best_mag);
            }

            self.columns[col_idx].target_mag_db = best_mag.clamp(FLOOR_DB, 6.0);
            self.columns[col_idx].target_peak_db = best_peak.clamp(FLOOR_DB, 6.0);
        }
    }

    pub fn clear(&mut self) {
        for col in &mut self.columns {
            col.target_mag_db = FLOOR_DB;
            col.target_peak_db = FLOOR_DB;
            col.display_mag_db = FLOOR_DB;
            col.display_peak_db = FLOOR_DB;
        }
    }

    /// Advances smooth 60 FPS interpolation toward `target_*_db`. Returns `true` if the visual
    /// display changed enough to warrant a redraw.
    pub fn tick_animation(&mut self) -> bool {
        if !self.enabled {
            return false;
        }
        let mut changed = false;
        for col in &mut self.columns {
            let tm = col.target_mag_db;
            let dm = col.display_mag_db;
            let next_m = if tm >= dm {
                dm + (tm - dm) * 0.45
            } else {
                dm + (tm - dm) * 0.24
            };
            let snapped_m = if (tm - next_m).abs() < 0.08 {
                tm
            } else {
                next_m
            };
            if (snapped_m - dm).abs() >= 0.05 {
                col.display_mag_db = snapped_m;
                changed = true;
            }

            let tp = col.target_peak_db;
            let dp = col.display_peak_db;
            let next_p = if tp >= dp { tp } else { dp + (tp - dp) * 0.25 };
            let snapped_p = if (tp - next_p).abs() < 0.08 {
                tp
            } else {
                next_p
            };
            if (snapped_p - dp).abs() >= 0.05 {
                col.display_peak_db = snapped_p;
                changed = true;
            }
        }
        changed
    }
}

pub fn build_spectrum_canvas(state: Rc<RefCell<SpectrumViewState>>) -> DrawingArea {
    let area = DrawingArea::builder()
        .content_width(580)
        .content_height(148)
        .hexpand(true)
        .vexpand(false)
        .accessible_role(gtk4::AccessibleRole::Img)
        .build();
    area.update_property(&[gtk4::accessible::Property::Label(
        "Real-time segmented LED audio spectrum analyzer matched to active equalizer bands",
    )]);

    area.set_draw_func(move |widget, cr, width, height| {
        let w = f64::from(width);
        let h = f64::from(height);
        if w < 80.0 || h < 60.0 {
            return;
        }

        let st = state.borrow();
        let num_cols = st.columns.len();
        if num_cols == 0 {
            return;
        }
        let fg = widget.color();
        let is_dark = (fg.red() + fg.green() + fg.blue()) / 3.0 > 0.5;

        let pad_left = 44.0;
        let pad_right = 24.0;
        let pad_top = 10.0;
        let pad_bottom = 26.0;
        let plot_w = (w - pad_left - pad_right).max(40.0);
        let plot_h = (h - pad_top - pad_bottom).max(30.0);

        // 1. Horizontal dB reference lines and labels (0, -20, -40, -60 dB)
        cr.select_font_face(
            "Sans",
            gtk4::cairo::FontSlant::Normal,
            gtk4::cairo::FontWeight::Normal,
        );
        cr.set_font_size(10.0);
        cr.set_line_width(1.0);

        for &(db, label) in &[
            (0.0_f64, "0 dB"),
            (-20.0, "-20 dB"),
            (-40.0, "-40 dB"),
            (-60.0, "-60 dB"),
        ] {
            let norm = (db + 60.0) / 60.0;
            let y = pad_top + (1.0 - norm) * plot_h;
            cr.set_source_rgba(
                f64::from(fg.red()),
                f64::from(fg.green()),
                f64::from(fg.blue()),
                if is_dark { 0.10 } else { 0.12 },
            );
            cr.move_to(pad_left, y);
            cr.line_to(pad_left + plot_w, y);
            let _ = cr.stroke();

            cr.set_source_rgba(
                f64::from(fg.red()),
                f64::from(fg.green()),
                f64::from(fg.blue()),
                0.62,
            );
            cr.move_to(4.0, y + 3.5);
            let _ = cr.show_text(label);
        }

        // 2. Discrete segmented LED columns matched 1-to-1 with active EQ bands
        let col_pitch = plot_w / (num_cols as f64);
        let bar_w = (col_pitch * 0.56).clamp(4.0, 26.0);
        let seg_gap = 2.2;
        let seg_h = ((plot_h - (SEGMENTS_PER_COL as f64 - 1.0) * seg_gap)
            / (SEGMENTS_PER_COL as f64))
            .max(2.0);

        let unlit_rgba = if is_dark {
            (0.145, 0.195, 0.295, 0.42)
        } else {
            (0.80, 0.84, 0.90, 0.58)
        };

        for (col_idx, col) in st.columns.iter().enumerate() {
            let cx = pad_left + (col_idx as f64 + 0.5) * col_pitch;
            let bx = cx - bar_w * 0.5;

            let (mag_db, peak_db) = if st.enabled {
                (col.display_mag_db, col.display_peak_db)
            } else {
                (FLOOR_DB, FLOOR_DB)
            };

            let seg_level = if mag_db <= -60.0 {
                0.0
            } else {
                (((f64::from(mag_db) + 60.0) / 60.0).clamp(0.0, 1.0)) * (SEGMENTS_PER_COL as f64)
            };

            let peak_idx = if st.show_peak_hold && peak_db > -59.0 {
                let frac = ((f64::from(peak_db) + 60.0) / 60.0).clamp(0.0, 1.0);
                Some(
                    ((frac * (SEGMENTS_PER_COL as f64)).round() as usize)
                        .saturating_sub(1)
                        .min(SEGMENTS_PER_COL - 1),
                )
            } else {
                None
            };

            for seg in 0..SEGMENTS_PER_COL {
                let y = pad_top + plot_h - (seg as f64 + 1.0) * seg_h - (seg as f64) * seg_gap;
                let seg_f = seg as f64;
                let is_peak = peak_idx == Some(seg);

                cr.set_source_rgba(unlit_rgba.0, unlit_rgba.1, unlit_rgba.2, unlit_rgba.3);
                draw_rounded_bar(cr, bx, y, bar_w, seg_h, 1.8);
                let _ = cr.fill();

                let fill_alpha = if is_peak {
                    0.95
                } else if seg_level > seg_f {
                    ((seg_level - seg_f).clamp(0.0, 1.0)) * 0.96
                } else {
                    0.0
                };

                if fill_alpha > 0.04 {
                    let frac_h = seg_f / ((SEGMENTS_PER_COL - 1) as f64);
                    let (r, g, b) = led_segment_color(frac_h, is_dark);
                    cr.set_source_rgba(r, g, b, fill_alpha);
                    draw_rounded_bar(cr, bx, y, bar_w, seg_h, 1.8);
                    let _ = cr.fill();
                }
            }

            let show_label = col_pitch >= 24.0 || col_idx % 2 == 0;
            if show_label {
                cr.set_font_size(9.5);
                cr.set_source_rgba(
                    f64::from(fg.red()),
                    f64::from(fg.green()),
                    f64::from(fg.blue()),
                    0.68,
                );
                let ext = cr.text_extents(&col.label).ok();
                let tw = ext.map(|e| e.width()).unwrap_or(14.0);
                cr.move_to(cx - tw * 0.5, h - 8.0);
                let _ = cr.show_text(&col.label);
            }
        }

        // Bottom-right "Hz" unit label
        cr.set_font_size(9.5);
        cr.set_source_rgba(
            f64::from(fg.red()),
            f64::from(fg.green()),
            f64::from(fg.blue()),
            0.68,
        );
        cr.move_to(w - 20.0, h - 8.0);
        let _ = cr.show_text("Hz");
    });

    area
}

fn format_band_label(freq_hz: f32) -> String {
    if freq_hz >= 1_000.0 {
        let khz = freq_hz / 1_000.0;
        if (khz - khz.round()).abs() < 0.05 {
            format!("{:.0}k", khz.round())
        } else {
            format!("{khz:.1}k")
        }
    } else {
        format!("{:.0}", freq_hz.round())
    }
}

fn led_segment_color(height_frac: f64, is_dark: bool) -> (f64, f64, f64) {
    if height_frac >= 0.88 {
        if is_dark {
            (0.984, 0.443, 0.522)
        } else {
            (0.745, 0.071, 0.235)
        }
    } else if height_frac >= 0.72 {
        if is_dark {
            (0.961, 0.690, 0.255)
        } else {
            (0.706, 0.325, 0.035)
        }
    } else if is_dark {
        let r = 0.22 + 0.10 * height_frac;
        let g = 0.52 + 0.28 * height_frac;
        let b = 0.96 + 0.03 * height_frac;
        (r, g, b)
    } else {
        let r = 0.10 - 0.05 * height_frac;
        let g = 0.36 + 0.14 * height_frac;
        let b = 0.84 - 0.10 * height_frac;
        (r, g, b)
    }
}

fn draw_rounded_bar(cr: &gtk4::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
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
    fn default_spectrum_matches_12_standard_eq_bands() {
        let st = SpectrumViewState::default();
        assert_eq!(st.column_count(), STANDARD_12_BAND_FREQS_HZ.len());
        let labels: Vec<&str> = st.columns.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels,
            vec!["31", "50", "80", "125", "250", "500", "1k", "2k", "4k", "8k", "12k", "16k"]
        );
    }

    #[test]
    fn spectrum_syncs_dynamically_with_parametric_band_count() {
        let mut st = SpectrumViewState::default();
        assert!(!st.set_band_frequencies(&STANDARD_12_BAND_FREQS_HZ));
        let custom = [40.0, 120.0, 400.0, 1_500.0, 6_000.0, 14_000.0];
        assert!(st.set_band_frequencies(&custom));
        assert_eq!(st.column_count(), 6);
        assert_eq!(st.columns[3].label, "1.5k");
    }

    #[test]
    fn spectrum_view_interpolates_smoothly_across_frames() {
        let mut st = SpectrumViewState::default();
        let frame = SpectrumFrame {
            sample_rate_hz: 48_000,
            source: SpectrumSource::Output,
            freqs_hz: vec![63.0, 250.0, 1_000.0, 4_000.0, 16_000.0],
            magnitudes_db: vec![-12.0, -18.0, -6.0, -24.0, -30.0],
            peaks_db: vec![-10.0, -15.0, -4.0, -20.0, -28.0],
        };
        st.ingest_frame(&frame);
        let before = st.columns[6].display_mag_db; // 1 kHz (index 6 in 12-band EQ)
        assert!(st.tick_animation());
        let step1 = st.columns[6].display_mag_db;
        assert!(step1 > before && step1 < -6.0);
        for _ in 0..25 {
            st.tick_animation();
        }
        assert!(
            (st.columns[6].display_mag_db - (-6.0)).abs() < 0.2,
            "expected convergence to -6 dB, got {}",
            st.columns[6].display_mag_db
        );
    }
}
