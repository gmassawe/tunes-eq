//! Verifies zero heap allocations occur in the real-time DSP execution path,
//! including active 10-band/32-band EQ processing, smoothing, limiting, and rate changes.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use tunes_common::eq::EqConfig;
use tunes_dsp::{DspEngine, DspParams, RtTelemetry, SpectrumTap};

struct CountingAlloc;

static TRACKING: AtomicBool = AtomicBool::new(false);
static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if TRACKING.load(Ordering::Relaxed) {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if TRACKING.load(Ordering::Relaxed) {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[test]
fn rt_dsp_path_performs_zero_heap_allocations() {
    let mut engine = DspEngine::new(48_000);
    let telemetry = RtTelemetry::new(48_000);
    let spectrum_tap = SpectrumTap::new();
    spectrum_tap.set_enabled(true);

    let mut cfg_a = EqConfig::flat_12_band();
    cfg_a.bands_left[1].gain_db = 6.0;
    cfg_a.bands_left[5].gain_db = -4.5;
    cfg_a.bands_left[8].gain_db = 3.2;
    cfg_a.limiter_enabled = true;
    let params_a = DspParams::from_eq_config(&cfg_a, 48_000);

    let mut cfg_b = cfg_a.clone();
    cfg_b.bypass = true;
    let params_b = DspParams::from_eq_config(&cfg_b, 48_000);

    let in_l = vec![0.25_f32; 256];
    let in_r = vec![-0.25_f32; 256];
    let mut out_l = vec![0.0_f32; 256];
    let mut out_r = vec![0.0_f32; 256];

    ALLOC_COUNT.store(0, Ordering::SeqCst);
    TRACKING.store(true, Ordering::SeqCst);

    for step in 0..1_000 {
        engine.apply_params(if step % 2 == 0 { params_a } else { params_b });
        if step == 500 {
            engine.set_sample_rate(96_000);
        }
        engine.process_stereo_with_tap(
            &in_l,
            &in_r,
            &mut out_l,
            &mut out_r,
            Some(&telemetry),
            Some(&spectrum_tap),
        );
    }

    TRACKING.store(false, Ordering::SeqCst);
    assert_eq!(
        ALLOC_COUNT.load(Ordering::SeqCst),
        0,
        "real-time DSP path must perform zero heap allocations or deallocations"
    );
}
