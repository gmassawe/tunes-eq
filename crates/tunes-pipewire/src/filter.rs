//! Isolated `pw_filter` FFI wrapper executing `tunes-dsp` inside PipeWire's real-time callback.
//!
//! All `unsafe` blocks are restricted to this module and carry explicit `// SAFETY:` invariants.

use std::ffi::{c_void, CString};
use std::pin::Pin;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use pipewire::core::Core;
use pipewire::properties::properties;
use pipewire::spa::sys as spa_sys;
use pipewire::sys as pw_sys;
use tunes_common::constants::{
    APP_ID, DEFAULT_SAMPLE_RATE, FILTER_NODE_DESCRIPTION, FILTER_NODE_NAME, NODE_GROUP_NAME,
};
use tunes_common::error::{TunesError, TunesResult};
use tunes_dsp::{DspEngine, DspParams, RtTelemetry, SpectrumTap};

use crate::mailbox::ParamsReader;

/// Preallocated scratch chunk capacity (frames) for zero-allocation null-port fallback.
const MAX_CHUNK_FRAMES: usize = 8192;

/// State accessed exclusively from the PipeWire RT `on_process` callback and atomic fields.
struct FilterRtState {
    in_left: *mut c_void,
    in_right: *mut c_void,
    out_left: *mut c_void,
    out_right: *mut c_void,
    params_rx: ParamsReader<DspParams>,
    dsp: DspEngine,
    telemetry: Arc<RtTelemetry>,
    spectrum_tap: Arc<SpectrumTap>,
    dummy_in_l: Box<[f32; MAX_CHUNK_FRAMES]>,
    dummy_in_r: Box<[f32; MAX_CHUNK_FRAMES]>,
    dummy_out_l: Box<[f32; MAX_CHUNK_FRAMES]>,
    dummy_out_r: Box<[f32; MAX_CHUNK_FRAMES]>,
    filter_ptr: *mut pw_sys::pw_filter,
    node_id: AtomicU32,
    connected: AtomicBool,
    streaming: AtomicBool,
}

/// Owned PipeWire `pw_filter` node hosting the real-time Rust DSP engine.
pub struct PwDspFilter {
    filter: NonNull<pw_sys::pw_filter>,
    // Keep listener hook, events vtable, and pinned RT state alive until after pw_filter_destroy.
    _listener: Pin<Box<spa_sys::spa_hook>>,
    _events: Pin<Box<pw_sys::pw_filter_events>>,
    rt_state: Pin<Box<FilterRtState>>,
}

impl PwDspFilter {
    /// Creates, registers stereo float DSP ports, and connects the `pw_filter` on `core`.
    pub fn create_and_connect(
        core: &Core,
        initial_params: DspParams,
        params_rx: ParamsReader<DspParams>,
        telemetry: Arc<RtTelemetry>,
        spectrum_tap: Arc<SpectrumTap>,
    ) -> TunesResult<Self> {
        let name = CString::new(FILTER_NODE_NAME)
            .map_err(|e| TunesError::PipeWire(format!("invalid filter name: {e}")))?;

        let filter_props = properties! {
            *pipewire::keys::APP_ID => APP_ID,
            *pipewire::keys::NODE_NAME => FILTER_NODE_NAME,
            *pipewire::keys::NODE_DESCRIPTION => FILTER_NODE_DESCRIPTION,
            *pipewire::keys::MEDIA_TYPE => "Audio",
            *pipewire::keys::MEDIA_CATEGORY => "Filter",
            *pipewire::keys::MEDIA_ROLE => "DSP",
            *pipewire::keys::NODE_PASSIVE => "true",
            *pipewire::keys::NODE_GROUP => NODE_GROUP_NAME,
            "node.link-group" => NODE_GROUP_NAME,
            "audio.channels" => "2",
            "audio.position" => "FL,FR",
        };

        // SAFETY: `core.as_raw_ptr()` is a valid PipeWire core pointer on the mainloop thread,
        // `name` is NUL-terminated, and `into_raw()` transfers `pw_properties` ownership to
        // `pw_filter_new` as required by the PipeWire C API.
        let raw_filter = unsafe {
            pw_sys::pw_filter_new(core.as_raw_ptr(), name.as_ptr(), filter_props.into_raw())
        };
        let filter = NonNull::new(raw_filter)
            .ok_or_else(|| TunesError::PipeWire("pw_filter_new returned null".to_string()))?;

        let mut dsp = DspEngine::new(DEFAULT_SAMPLE_RATE);
        dsp.apply_params(initial_params);

        let mut rt_state = Box::pin(FilterRtState {
            in_left: ptr::null_mut(),
            in_right: ptr::null_mut(),
            out_left: ptr::null_mut(),
            out_right: ptr::null_mut(),
            params_rx,
            dsp,
            telemetry,
            spectrum_tap,
            dummy_in_l: Box::new([0.0_f32; MAX_CHUNK_FRAMES]),
            dummy_in_r: Box::new([0.0_f32; MAX_CHUNK_FRAMES]),
            dummy_out_l: Box::new([0.0_f32; MAX_CHUNK_FRAMES]),
            dummy_out_r: Box::new([0.0_f32; MAX_CHUNK_FRAMES]),
            filter_ptr: filter.as_ptr(),
            node_id: AtomicU32::new(u32::MAX),
            connected: AtomicBool::new(false),
            streaming: AtomicBool::new(false),
        });

        let in_l = add_dsp_port(filter, spa_sys::SPA_DIRECTION_INPUT, "input_FL", "FL")?;
        let in_r = add_dsp_port(filter, spa_sys::SPA_DIRECTION_INPUT, "input_FR", "FR")?;
        let out_l = add_dsp_port(filter, spa_sys::SPA_DIRECTION_OUTPUT, "output_FL", "FL")?;
        let out_r = add_dsp_port(filter, spa_sys::SPA_DIRECTION_OUTPUT, "output_FR", "FR")?;

        {
            // SAFETY: Filter is not yet connected and no callbacks are registered yet,
            // so we have exclusive mutable access to `rt_state`.
            let state_mut = unsafe { Pin::get_unchecked_mut(rt_state.as_mut()) };
            state_mut.in_left = in_l;
            state_mut.in_right = in_r;
            state_mut.out_left = out_l;
            state_mut.out_right = out_r;
        }

        let events = Box::pin(pw_sys::pw_filter_events {
            version: pw_sys::PW_VERSION_FILTER_EVENTS,
            destroy: None,
            state_changed: Some(on_filter_state_changed),
            io_changed: None,
            param_changed: None,
            add_buffer: None,
            remove_buffer: None,
            process: Some(on_filter_process),
            drained: None,
            command: None,
        });

        // SAFETY: `spa_hook` is zero-initialized as required by SPA's hook list macros.
        let mut listener = Box::pin(unsafe { std::mem::zeroed::<spa_sys::spa_hook>() });

        let state_ptr: *mut FilterRtState =
            // SAFETY: `rt_state` is pinned in memory and lives strictly longer than the filter.
            unsafe { Pin::get_unchecked_mut(rt_state.as_mut()) as *mut FilterRtState };

        // SAFETY: `filter`, `listener`, `events`, and `state_ptr` are valid pinned pointers
        // whose lifetimes exceed the PipeWire filter (destroyed in `Drop` before fields drop).
        unsafe {
            pw_sys::pw_filter_add_listener(
                filter.as_ptr(),
                Pin::get_unchecked_mut(listener.as_mut()) as *mut spa_sys::spa_hook,
                &*events as *const pw_sys::pw_filter_events,
                state_ptr.cast::<c_void>(),
            );
        }

        // SAFETY: `filter` is valid with 4 initialized ports and listener registered.
        let res = unsafe {
            pw_sys::pw_filter_connect(
                filter.as_ptr(),
                pw_sys::pw_filter_flags_PW_FILTER_FLAG_RT_PROCESS,
                ptr::null_mut(),
                0,
            )
        };

        if res < 0 {
            // SAFETY: Cleaning up the unconnected filter before returning error.
            unsafe {
                spa_sys::spa_hook_remove(
                    Pin::get_unchecked_mut(listener.as_mut()) as *mut spa_sys::spa_hook
                );
                pw_sys::pw_filter_destroy(filter.as_ptr());
            }
            return Err(TunesError::PipeWire(format!(
                "pw_filter_connect failed with code {res}"
            )));
        }

        Ok(Self {
            filter,
            _listener: listener,
            _events: events,
            rt_state,
        })
    }

    /// Returns the PipeWire node ID once the filter is bound/paused/streaming.
    pub fn node_id(&self) -> Option<u32> {
        let cached = self.rt_state.node_id.load(Ordering::Acquire);
        if cached != u32::MAX && cached != 0 {
            return Some(cached);
        }
        // SAFETY: `self.filter` is valid while `self` is alive on the mainloop thread.
        let id = unsafe { pw_sys::pw_filter_get_node_id(self.filter.as_ptr()) };
        if id != u32::MAX && id != 0 {
            self.rt_state.node_id.store(id, Ordering::Release);
            Some(id)
        } else {
            None
        }
    }

    pub fn is_streaming(&self) -> bool {
        self.rt_state.streaming.load(Ordering::Relaxed)
    }

    pub fn is_connected(&self) -> bool {
        self.rt_state.connected.load(Ordering::Relaxed)
    }
}

impl Drop for PwDspFilter {
    fn drop(&mut self) {
        // SAFETY: Disconnect and destroy the PipeWire filter first so PipeWire stops invoking
        // both mainloop and RT callbacks before `_listener`, `_events`, and `rt_state` drop.
        unsafe {
            let _ = pw_sys::pw_filter_disconnect(self.filter.as_ptr());
            spa_sys::spa_hook_remove(
                Pin::get_unchecked_mut(self._listener.as_mut()) as *mut spa_sys::spa_hook
            );
            pw_sys::pw_filter_destroy(self.filter.as_ptr());
        }
    }
}

fn add_dsp_port(
    filter: NonNull<pw_sys::pw_filter>,
    direction: spa_sys::spa_direction,
    port_name: &str,
    channel: &str,
) -> TunesResult<*mut c_void> {
    let props = properties! {
        *pipewire::keys::FORMAT_DSP => "32 bit float mono audio",
        *pipewire::keys::PORT_NAME => port_name,
        *pipewire::keys::AUDIO_CHANNEL => channel,
    };

    // SAFETY: `filter` is valid and `props.into_raw()` transfers properties ownership to
    // `pw_filter_add_port`. We request `port_data_size = 0` because PipeWire returns the
    // opaque port pointer directly for `pw_filter_get_dsp_buffer`.
    let port_ptr = unsafe {
        pw_sys::pw_filter_add_port(
            filter.as_ptr(),
            direction,
            pw_sys::pw_filter_port_flags_PW_FILTER_PORT_FLAG_MAP_BUFFERS,
            0,
            props.into_raw(),
            ptr::null_mut(),
            0,
        )
    };

    if port_ptr.is_null() {
        return Err(TunesError::PipeWire(format!(
            "pw_filter_add_port failed for {port_name}"
        )));
    }
    Ok(port_ptr)
}

/// PipeWire mainloop callback invoked on filter state changes.
unsafe extern "C" fn on_filter_state_changed(
    userdata: *mut c_void,
    _old: pw_sys::pw_filter_state,
    state: pw_sys::pw_filter_state,
    _error: *const libc::c_char,
) {
    if userdata.is_null() {
        return;
    }
    // SAFETY: `userdata` is the pinned `FilterRtState` pointer registered in `create_and_connect`.
    let st = unsafe { &*userdata.cast::<FilterRtState>() };
    match state {
        pw_sys::pw_filter_state_PW_FILTER_STATE_PAUSED => {
            st.connected.store(true, Ordering::Release);
            st.streaming.store(false, Ordering::Release);
            let id = unsafe { pw_sys::pw_filter_get_node_id(st.filter_ptr) };
            if id != u32::MAX && id != 0 {
                st.node_id.store(id, Ordering::Release);
            }
        }
        pw_sys::pw_filter_state_PW_FILTER_STATE_STREAMING => {
            st.connected.store(true, Ordering::Release);
            st.streaming.store(true, Ordering::Release);
            let id = unsafe { pw_sys::pw_filter_get_node_id(st.filter_ptr) };
            if id != u32::MAX && id != 0 {
                st.node_id.store(id, Ordering::Release);
            }
        }
        _ => {
            st.connected.store(false, Ordering::Release);
            st.streaming.store(false, Ordering::Release);
        }
    }
}

/// PipeWire real-time audio processing callback (`PW_FILTER_FLAG_RT_PROCESS`).
///
/// Strict RT-safety contract:
/// - Zero heap allocation or deallocation
/// - Zero mutexes, blocking channels, logging, or I/O
/// - Zero panics
unsafe extern "C" fn on_filter_process(
    userdata: *mut c_void,
    position: *mut spa_sys::spa_io_position,
) {
    if userdata.is_null() || position.is_null() {
        return;
    }

    // SAFETY: `userdata` is exclusively accessed mutably by this single RT audio callback
    // while connected; atomic fields are accessed via atomic operations.
    let st = unsafe { &mut *userdata.cast::<FilterRtState>() };
    // SAFETY: PipeWire guarantees `position` is a valid `spa_io_position` for the duration of `process`.
    let pos = unsafe { &*position };

    let n_samples = pos.clock.duration as usize;
    let rate = pos.clock.rate.denom;
    if n_samples == 0 || rate == 0 {
        return;
    }

    // Read latest parameter snapshot in O(1) wait-free (never overflows when paused).
    if let Some(params) = st.params_rx.take_latest() {
        st.dsp.apply_params(params);
    }
    st.dsp.set_sample_rate(rate);

    let n_u32 = u32::try_from(n_samples).unwrap_or(u32::MAX);
    // SAFETY: All four port pointers were created via `pw_filter_add_port` on this filter.
    let in_l_ptr = unsafe { pw_sys::pw_filter_get_dsp_buffer(st.in_left, n_u32).cast::<f32>() };
    let in_r_ptr = unsafe { pw_sys::pw_filter_get_dsp_buffer(st.in_right, n_u32).cast::<f32>() };
    let out_l_ptr = unsafe { pw_sys::pw_filter_get_dsp_buffer(st.out_left, n_u32).cast::<f32>() };
    let out_r_ptr = unsafe { pw_sys::pw_filter_get_dsp_buffer(st.out_right, n_u32).cast::<f32>() };

    if in_l_ptr.is_null() || in_r_ptr.is_null() || out_l_ptr.is_null() || out_r_ptr.is_null() {
        st.telemetry.record_null_buffer();
    }

    // Process in chunks bounded by MAX_CHUNK_FRAMES so we never allocate even if PipeWire
    // sends an unexpectedly large quantum while one port is null.
    let mut offset = 0usize;
    while offset < n_samples {
        let chunk = (n_samples - offset).min(MAX_CHUNK_FRAMES);

        let in_l: &[f32] = if !in_l_ptr.is_null() {
            // SAFETY: PipeWire guarantees `n_samples` readable `f32` samples in non-null DSP buffer.
            unsafe { std::slice::from_raw_parts(in_l_ptr.add(offset), chunk) }
        } else {
            &st.dummy_in_l[..chunk]
        };

        let in_r: &[f32] = if !in_r_ptr.is_null() {
            // SAFETY: PipeWire guarantees `n_samples` readable `f32` samples in non-null DSP buffer.
            unsafe { std::slice::from_raw_parts(in_r_ptr.add(offset), chunk) }
        } else {
            &st.dummy_in_r[..chunk]
        };

        let out_l: &mut [f32] = if !out_l_ptr.is_null() {
            // SAFETY: PipeWire guarantees `n_samples` writable `f32` samples in non-null DSP buffer.
            unsafe { std::slice::from_raw_parts_mut(out_l_ptr.add(offset), chunk) }
        } else {
            &mut st.dummy_out_l[..chunk]
        };

        let out_r: &mut [f32] = if !out_r_ptr.is_null() {
            // SAFETY: PipeWire guarantees `n_samples` writable `f32` samples in non-null DSP buffer.
            unsafe { std::slice::from_raw_parts_mut(out_r_ptr.add(offset), chunk) }
        } else {
            &mut st.dummy_out_r[..chunk]
        };

        st.dsp.process_stereo_with_tap(
            in_l,
            in_r,
            out_l,
            out_r,
            Some(&st.telemetry),
            Some(&st.spectrum_tap),
        );

        offset += chunk;
    }
}
