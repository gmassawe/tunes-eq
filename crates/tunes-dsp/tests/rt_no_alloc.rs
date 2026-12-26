//! Verifies zero heap allocations occur in the real-time DSP execution path,
//! including active 12-band EQ processing, smoothing, limiting, spectrum tap, and rate changes.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};

use tunes_common::eq::EqConfig;
use tunes_dsp::{DspEngine, DspParams, RtTelemetry, SpectrumTap};

struct CountingAlloc;

// Track allocations strictly on the RT test thread so background `libtest` harness
// allocations on other threads cannot cause spurious flakes under CI scheduling.
thread_local! {
    static TRACK_THIS_THREAD: Cell<bool> = const { Cell::new(false) };
}
static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn is_tracking_current_thread() -> bool {
    TRACK_THIS_THREAD.try_with(Cell::get).unwrap_or(false)
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if is_tracking_current_thread() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: Delegates directly to the system global allocator with identical layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if is_tracking_current_thread() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: Delegates directly to the system global allocator with identical pointer/layout.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if is_tracking_current_thread() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: Delegates directly to the system global allocator with identical arguments.
        unsafe { System.realloc(ptr, layout, new_size) }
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

    // Touch TLS slot before enabling tracking so any platform TLS setup happens up front.
    TRACK_THIS_THREAD.with(|flag| flag.set(false));
    ALLOC_COUNT.store(0, Ordering::SeqCst);
    TRACK_THIS_THREAD.with(|flag| flag.set(true));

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

    let rt_allocs = ALLOC_COUNT.load(Ordering::SeqCst);

    // Self-check: prove the thread-local allocator counter catches real heap allocations.
    let sentinel = black_box(Box::new(0x5455_4E45_u64));
    drop(sentinel);
    let probe_allocs = ALLOC_COUNT.load(Ordering::SeqCst);

    TRACK_THIS_THREAD.with(|flag| flag.set(false));

    assert_eq!(
        rt_allocs, 0,
        "real-time DSP path must perform zero heap allocations or deallocations"
    );
    assert!(
        probe_allocs >= 2,
        "allocator counter self-check must observe alloc + dealloc (saw {probe_allocs})"
    );
}
