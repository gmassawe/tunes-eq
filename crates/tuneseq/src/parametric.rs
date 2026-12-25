//! Phase 5 opt-in Advanced Parametric Equalizer panel.
//!
//! Hidden in the default 12-band graphic interface; provides configurable frequency,
//! gain, Q factor, octave bandwidth, all 7 filter types, add/remove/reorder/bypass
//! per band (up to 32 bands), and linked or independent Left/Right channel editing.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Adjustment, Align, Box as GtkBox, Button, DropDown, Label, ListBox, Orientation,
    ScrolledWindow, SpinButton, Switch, ToggleButton, Viewport,
};
use tunes_common::constants::MAX_EQ_BANDS;
use tunes_common::eq::{
    bandwidth_octaves_to_q, q_to_bandwidth_octaves, EqBand, EqConfig, FilterType,
    MAX_NYQUIST_RATIO, MIN_FREQ_HZ,
};

type OnEqChanged = Rc<dyn Fn(EqConfig)>;

#[derive(Clone)]
pub struct ParametricPanel {
    pub root: GtkBox,
    list_box: ListBox,
    link_switch: Switch,
    left_btn: ToggleButton,
    right_btn: ToggleButton,
    add_btn: Button,
    editing_right: Rc<Cell<bool>>,
    eq_ref: Rc<RefCell<EqConfig>>,
    sample_rate: Rc<Cell<u32>>,
    suppress: Rc<Cell<bool>>,
    dirty: Rc<Cell<bool>>,
    on_change: OnEqChanged,
}

impl ParametricPanel {
    pub fn new(eq_ref: Rc<RefCell<EqConfig>>, sample_rate_hz: u32, on_change: OnEqChanged) -> Self {
        let root = GtkBox::new(Orientation::Vertical, 8);
        root.set_hexpand(true);
        root.set_vexpand(true);
        root.set_margin_top(6);
        root.set_margin_bottom(6);
        root.set_margin_start(8);
        root.set_margin_end(8);

        // Top toolbar: Channel Link switch, L/R selector (when unlinked), Add Band button.
        let toolbar = GtkBox::new(Orientation::Horizontal, 10);
        let link_lbl = Label::builder()
            .label("Link L/R Channels")
            .css_classes(["caption", "heading"])
            .build();
        let link_switch = Switch::builder()
            .active(true)
            .valign(Align::Center)
            .tooltip_text("Apply identical parametric bands to both Left and Right channels")
            .build();
        link_switch.update_property(&[gtk4::accessible::Property::Label(
            "Link left and right equalizer channels",
        )]);

        let left_btn = ToggleButton::builder()
            .label("Left")
            .active(true)
            .sensitive(false)
            .build();
        let right_btn = ToggleButton::builder()
            .label("Right")
            .group(&left_btn)
            .sensitive(false)
            .build();

        let spacer = GtkBox::new(Orientation::Horizontal, 0);
        spacer.set_hexpand(true);

        let add_btn = Button::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text("Add parametric equalizer band")
            .css_classes(["suggested-action"])
            .build();
        add_btn.update_property(&[gtk4::accessible::Property::Label(
            "Add parametric equalizer band",
        )]);

        toolbar.append(&link_lbl);
        toolbar.append(&link_switch);
        toolbar.append(&left_btn);
        toolbar.append(&right_btn);
        toolbar.append(&spacer);
        toolbar.append(&add_btn);

        // Column headers
        let headers = GtkBox::new(Orientation::Horizontal, 8);
        headers.set_margin_start(8);
        headers.set_margin_end(8);
        for (text, width) in [
            ("On", 40),
            ("Filter Type", 118),
            ("Freq (Hz)", 110),
            ("Gain (dB)", 98),
            ("Q", 86),
            ("BW (oct)", 86),
            ("Order / Remove", 110),
        ] {
            let l = Label::builder()
                .label(text)
                .width_request(width)
                .halign(Align::Start)
                .css_classes(["caption", "dim-label"])
                .build();
            headers.append(&l);
        }

        let list_box = ListBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();

        let viewport = Viewport::builder()
            .scroll_to_focus(false)
            .child(&list_box)
            .build();
        let scroll = ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&viewport)
            .build();

        root.append(&toolbar);
        root.append(&headers);
        root.append(&scroll);

        let panel = Self {
            root,
            list_box,
            link_switch,
            left_btn,
            right_btn,
            add_btn,
            editing_right: Rc::new(Cell::new(false)),
            eq_ref,
            sample_rate: Rc::new(Cell::new(sample_rate_hz)),
            suppress: Rc::new(Cell::new(false)),
            dirty: Rc::new(Cell::new(true)),
            on_change,
        };

        panel.wire_toolbar();
        panel
    }

    fn wire_toolbar(&self) {
        {
            let p = self.clone();
            self.link_switch.connect_state_set(move |_, linked| {
                if p.suppress.get() {
                    return glib::Propagation::Proceed;
                }
                let mut eq = p.eq_ref.borrow().clone();
                eq.channel_linked = linked;
                if linked {
                    eq.bands_right = eq.bands_left.clone();
                    p.editing_right.set(false);
                    p.suppress.set(true);
                    p.left_btn.set_active(true);
                    p.suppress.set(false);
                }
                p.left_btn.set_sensitive(!linked);
                p.right_btn.set_sensitive(!linked);
                (p.on_change)(eq);
                p.rebuild_rows();
                glib::Propagation::Proceed
            });
        }
        {
            let p = self.clone();
            self.left_btn.connect_toggled(move |btn| {
                if p.suppress.get() {
                    return;
                }
                if btn.is_active() {
                    p.editing_right.set(false);
                    p.rebuild_rows();
                }
            });
        }
        {
            let p = self.clone();
            self.right_btn.connect_toggled(move |btn| {
                if p.suppress.get() {
                    return;
                }
                if btn.is_active() {
                    p.editing_right.set(true);
                    p.rebuild_rows();
                }
            });
        }
        {
            let p = self.clone();
            self.add_btn.connect_clicked(move |_| {
                let mut eq = p.eq_ref.borrow().clone();
                let target = if !eq.channel_linked && p.editing_right.get() {
                    &mut eq.bands_right
                } else {
                    &mut eq.bands_left
                };
                if target.len() >= MAX_EQ_BANDS {
                    return;
                }
                target.push(EqBand::peaking(1_000.0, 0.0, 1.414));
                if eq.channel_linked {
                    eq.bands_right = eq.bands_left.clone();
                }
                (p.on_change)(eq);
                p.rebuild_rows();
            });
        }
    }

    /// Marks parametric rows stale when hidden so Graphic 12-Band mode pays zero widget cost.
    pub fn mark_dirty(&self, sample_rate_hz: u32) {
        self.sample_rate.set(sample_rate_hz);
        self.dirty.set(true);
    }

    pub fn sync_from_eq(&self, sample_rate_hz: u32) {
        self.sample_rate.set(sample_rate_hz);
        let linked = self.eq_ref.borrow().channel_linked;
        self.suppress.set(true);
        self.link_switch.set_active(linked);
        self.left_btn.set_sensitive(!linked);
        self.right_btn.set_sensitive(!linked);
        if linked {
            self.editing_right.set(false);
            self.left_btn.set_active(true);
        }
        self.suppress.set(false);
        self.rebuild_rows();
        self.dirty.set(false);
    }

    pub fn sync_if_dirty(&self, sample_rate_hz: u32) {
        if self.dirty.get() || self.list_box.first_child().is_none() {
            self.sync_from_eq(sample_rate_hz);
        }
    }

    pub fn rebuild_rows(&self) {
        self.suppress.set(true);
        while let Some(child) = self.list_box.first_child() {
            self.list_box.remove(&child);
        }

        let eq = self.eq_ref.borrow().clone();
        let edit_right = !eq.channel_linked && self.editing_right.get();
        let bands = if edit_right {
            &eq.bands_right
        } else {
            &eq.bands_left
        };
        let count = bands.len();
        self.add_btn.set_sensitive(count < MAX_EQ_BANDS);

        let max_freq = (f64::from(self.sample_rate.get()) * MAX_NYQUIST_RATIO).min(20_000.0);
        let gain_limit = eq.max_gain_limit_db();
        let filter_names: Vec<&str> = FilterType::ALL.iter().map(|f| f.display_name()).collect();

        for (idx, band) in bands.iter().enumerate() {
            let row = GtkBox::new(Orientation::Horizontal, 6);
            row.set_margin_top(4);
            row.set_margin_bottom(4);
            row.set_margin_start(6);
            row.set_margin_end(6);

            let enable_btn = ToggleButton::builder()
                .label(format!("{}", idx + 1))
                .active(band.enabled)
                .width_request(40)
                .tooltip_text(format!("Enable or bypass band {}", idx + 1))
                .build();

            let type_dd = DropDown::from_strings(&filter_names);
            type_dd.set_selected(band.filter_type.to_index() as u32);
            type_dd.set_width_request(118);

            let freq_spin = SpinButton::builder()
                .adjustment(&Adjustment::new(
                    band.frequency_hz.clamp(MIN_FREQ_HZ, max_freq),
                    MIN_FREQ_HZ,
                    max_freq,
                    1.0,
                    25.0,
                    0.0,
                ))
                .digits(1)
                .width_request(96)
                .css_classes(["numeric-readout", "compact-spin"])
                .build();

            let gain_spin = SpinButton::builder()
                .adjustment(&Adjustment::new(
                    band.gain_db.clamp(-gain_limit, gain_limit),
                    -gain_limit,
                    gain_limit,
                    0.1,
                    1.0,
                    0.0,
                ))
                .digits(1)
                .width_request(84)
                .css_classes(["numeric-readout", "compact-spin"])
                .build();

            let clamped_q = band.q.clamp(0.1, 30.0);
            let q_spin = SpinButton::builder()
                .adjustment(&Adjustment::new(clamped_q, 0.1, 30.0, 0.05, 0.25, 0.0))
                .digits(2)
                .width_request(74)
                .css_classes(["numeric-readout", "compact-spin"])
                .build();

            let bw_spin = SpinButton::builder()
                .adjustment(&Adjustment::new(
                    q_to_bandwidth_octaves(clamped_q).clamp(0.05, 6.0),
                    0.05,
                    6.0,
                    0.05,
                    0.25,
                    0.0,
                ))
                .digits(2)
                .width_request(74)
                .css_classes(["numeric-readout", "compact-spin"])
                .build();

            let up_btn = Button::builder()
                .icon_name("go-up-symbolic")
                .sensitive(idx > 0)
                .tooltip_text("Move band up")
                .css_classes(["flat"])
                .build();
            up_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
                "Move band {} up",
                idx + 1
            ))]);

            let down_btn = Button::builder()
                .icon_name("go-down-symbolic")
                .sensitive(idx + 1 < count)
                .tooltip_text("Move band down")
                .css_classes(["flat"])
                .build();
            down_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
                "Move band {} down",
                idx + 1
            ))]);

            let del_btn = Button::builder()
                .icon_name("list-remove-symbolic")
                .sensitive(count > 1)
                .tooltip_text("Remove band")
                .css_classes(["flat", "flat-danger-btn"])
                .build();
            del_btn.update_property(&[gtk4::accessible::Property::Label(&format!(
                "Remove band {}",
                idx + 1
            ))]);

            // Wire band controls cleanly with re-entrancy guards.
            let row_sync = Rc::new(Cell::new(false));
            {
                let p = self.clone();
                enable_btn.connect_toggled(move |btn| {
                    if p.suppress.get() {
                        return;
                    }
                    p.mutate_band(idx, edit_right, |b| b.enabled = btn.is_active());
                });
            }
            {
                let p = self.clone();
                type_dd.connect_selected_notify(move |dd| {
                    if p.suppress.get() {
                        return;
                    }
                    let ft = FilterType::from_index(dd.selected() as usize);
                    p.mutate_band(idx, edit_right, |b| b.filter_type = ft);
                });
            }
            {
                let p = self.clone();
                freq_spin.connect_value_changed(move |sp| {
                    if p.suppress.get() {
                        return;
                    }
                    let v = sp.value();
                    p.mutate_band(idx, edit_right, |b| b.frequency_hz = v);
                });
            }
            {
                let p = self.clone();
                gain_spin.connect_value_changed(move |sp| {
                    if p.suppress.get() {
                        return;
                    }
                    let v = (sp.value() * 10.0).round() / 10.0;
                    p.mutate_band(idx, edit_right, |b| b.gain_db = v);
                });
            }
            {
                let p = self.clone();
                let bw_c = bw_spin.clone();
                let rs = Rc::clone(&row_sync);
                q_spin.connect_value_changed(move |sp| {
                    if p.suppress.get() || rs.get() {
                        return;
                    }
                    let qv = sp.value().clamp(0.1, 30.0);
                    rs.set(true);
                    bw_c.set_value(q_to_bandwidth_octaves(qv).clamp(0.05, 6.0));
                    rs.set(false);
                    p.mutate_band(idx, edit_right, |b| b.q = qv);
                });
            }
            {
                let p = self.clone();
                let q_c = q_spin.clone();
                let rs = Rc::clone(&row_sync);
                bw_spin.connect_value_changed(move |sp| {
                    if p.suppress.get() || rs.get() {
                        return;
                    }
                    let qv = bandwidth_octaves_to_q(sp.value()).clamp(0.1, 30.0);
                    rs.set(true);
                    q_c.set_value(qv);
                    rs.set(false);
                    p.mutate_band(idx, edit_right, |b| b.q = qv);
                });
            }
            {
                let p = self.clone();
                up_btn
                    .connect_clicked(move |_| p.swap_bands(idx, idx.saturating_sub(1), edit_right));
            }
            {
                let p = self.clone();
                down_btn.connect_clicked(move |_| p.swap_bands(idx, idx + 1, edit_right));
            }
            {
                let p = self.clone();
                del_btn.connect_clicked(move |_| p.remove_band(idx, edit_right));
            }

            row.append(&enable_btn);
            row.append(&type_dd);
            row.append(&freq_spin);
            row.append(&gain_spin);
            row.append(&q_spin);
            row.append(&bw_spin);
            row.append(&up_btn);
            row.append(&down_btn);
            row.append(&del_btn);

            self.list_box.append(&row);
        }
        self.suppress.set(false);
    }

    fn mutate_band(&self, idx: usize, edit_right: bool, f: impl FnOnce(&mut EqBand)) {
        let mut eq = self.eq_ref.borrow().clone();
        if edit_right {
            if let Some(b) = eq.bands_right.get_mut(idx) {
                f(b);
            }
        } else {
            if let Some(b) = eq.bands_left.get_mut(idx) {
                f(b);
            }
            if eq.channel_linked {
                eq.bands_right = eq.bands_left.clone();
            }
        }
        (self.on_change)(eq);
    }

    fn swap_bands(&self, a: usize, b: usize, edit_right: bool) {
        let mut eq = self.eq_ref.borrow().clone();
        let target = if edit_right {
            &mut eq.bands_right
        } else {
            &mut eq.bands_left
        };
        if a < target.len() && b < target.len() && a != b {
            target.swap(a, b);
            if !edit_right && eq.channel_linked {
                eq.bands_right = eq.bands_left.clone();
            }
            (self.on_change)(eq);
            self.rebuild_rows();
        }
    }

    fn remove_band(&self, idx: usize, edit_right: bool) {
        let mut eq = self.eq_ref.borrow().clone();
        let target = if edit_right {
            &mut eq.bands_right
        } else {
            &mut eq.bands_left
        };
        if target.len() > 1 && idx < target.len() {
            target.remove(idx);
            if !edit_right && eq.channel_linked {
                eq.bands_right = eq.bands_left.clone();
            }
            (self.on_change)(eq);
            self.rebuild_rows();
        }
    }
}
