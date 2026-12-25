//! PipeWire control-plane backend running on a dedicated supervisor thread.
//!
//! Responsibilities:
//! - Connect to PipeWire (respecting `PIPEWIRE_REMOTE` and using `client-rt.conf` on PW < 1.4.0)
//! - Discover output sinks, ports, playback streams, and `default.audio.sink` metadata
//! - Create the client-owned virtual sink (`tunes_eq_sink`) and single RT `pw_filter` (`tunes_eq_dsp`)
//! - Maintain reversible, loop-free audio links and stream routing
//! - Automatically reconnect with bounded exponential backoff if PipeWire or WirePlumber restarts
//! - Handle system suspend/resume recovery without wedging playback routes
//! - Tear down all routing overrides and owned proxies cleanly on shutdown

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use pipewire::context::Context;
use pipewire::core::Core;
use pipewire::link::Link;
use pipewire::main_loop::MainLoop;
use pipewire::metadata::{Metadata, MetadataListener};
use pipewire::node::Node;
use pipewire::properties::properties;
use pipewire::types::ObjectType;
use tracing::{debug, info, warn};
use tunes_common::constants::{
    APP_ID, NODE_GROUP_NAME, VIRTUAL_SINK_DESCRIPTION, VIRTUAL_SINK_NAME,
};
use tunes_common::device::AudioDeviceInfo;
use tunes_common::error::{TunesError, TunesResult};
use tunes_common::state::{EngineState, EngineStateMachine};
use tunes_dsp::{DspParams, RtTelemetry, SpectrumTap};

use crate::filter::PwDspFilter;
use crate::mailbox::{params_mailbox, ParamsWriter};
use crate::router::{DesiredPortLink, GraphRouter, NodeRecord, PortDirection, PortRecord};

const INITIAL_BACKOFF_MS: u64 = 250;
const MAX_BACKOFF_MS: u64 = 5_000;
const FAILED_THRESHOLD_ATTEMPTS: u32 = 12;

#[derive(Debug, Clone)]
pub struct BackendSnapshot {
    pub state: EngineState,
    pub pipewire_version: Option<String>,
    pub devices: Vec<AudioDeviceInfo>,
    pub active_output_device: Option<String>,
    pub follow_default_output: bool,
    pub virtual_sink_id: Option<u32>,
    pub filter_node_id: Option<u32>,
    pub active_link_count: usize,
    pub routed_stream_count: usize,
    pub reconnect_count: u64,
    pub sleep_resume_count: u64,
    pub last_error: Option<String>,
}

impl Default for BackendSnapshot {
    fn default() -> Self {
        Self {
            state: EngineState::Initializing,
            pipewire_version: None,
            devices: Vec::new(),
            active_output_device: None,
            follow_default_output: true,
            virtual_sink_id: None,
            filter_node_id: None,
            active_link_count: 0,
            routed_stream_count: 0,
            reconnect_count: 0,
            sleep_resume_count: 0,
            last_error: None,
        }
    }
}

enum PwCommand {
    SelectOutputDevice(Option<String>),
    SetBypassedState(bool),
    SuspendPrepare,
    ResumeRecover,
    TriggerRecovery,
    Shutdown,
}

/// Control-plane-only shared state (NEVER accessed from the real-time audio callback).
struct SharedControl {
    latest_params: DspParams,
    manual_output_device: Option<String>,
    bypass_requested: bool,
    param_tx: Option<ParamsWriter<DspParams>>,
    cmd_tx: Option<pipewire::channel::Sender<PwCommand>>,
}

/// Thread-safe handle to the running PipeWire audio backend.
pub struct PipeWireBackend {
    control: Arc<Mutex<SharedControl>>,
    shutdown_requested: Arc<AtomicBool>,
    snapshot: Arc<RwLock<BackendSnapshot>>,
    telemetry: Arc<RtTelemetry>,
    spectrum_tap: Arc<SpectrumTap>,
    thread: Option<JoinHandle<()>>,
    shutting_down: bool,
}

impl PipeWireBackend {
    /// Starts the PipeWire supervisor thread, binds virtual sink and DSP filter, and begins routing.
    pub fn start(
        initial_params: DspParams,
        telemetry: Arc<RtTelemetry>,
        spectrum_tap: Arc<SpectrumTap>,
        remote_name: Option<String>,
    ) -> TunesResult<Self> {
        let control = Arc::new(Mutex::new(SharedControl {
            bypass_requested: initial_params.bypass,
            latest_params: initial_params,
            manual_output_device: None,
            param_tx: None,
            cmd_tx: None,
        }));
        let shutdown_requested = Arc::new(AtomicBool::new(false));
        let snapshot = Arc::new(RwLock::new(BackendSnapshot::default()));
        let (ready_tx, ready_rx) = mpsc::channel::<TunesResult<()>>();

        let ctrl_clone = Arc::clone(&control);
        let shut_clone = Arc::clone(&shutdown_requested);
        let snap_clone = Arc::clone(&snapshot);
        let tel_clone = Arc::clone(&telemetry);
        let tap_clone = Arc::clone(&spectrum_tap);

        let handle = thread::Builder::new()
            .name("tunes-pw-main".to_string())
            .spawn(move || {
                run_pipewire_supervisor(
                    ctrl_clone,
                    shut_clone,
                    snap_clone,
                    tel_clone,
                    tap_clone,
                    remote_name,
                    ready_tx,
                );
            })
            .map_err(|e| TunesError::PipeWire(format!("failed to spawn PipeWire thread: {e}")))?;

        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self {
                control,
                shutdown_requested,
                snapshot,
                telemetry,
                spectrum_tap,
                thread: Some(handle),
                shutting_down: false,
            }),
            Ok(Err(err)) => {
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                shutdown_requested.store(true, Ordering::SeqCst);
                if let Ok(guard) = control.lock() {
                    if let Some(ref tx) = guard.cmd_tx {
                        let _ = tx.send(PwCommand::Shutdown);
                    }
                }
                let _ = handle.join();
                Err(TunesError::PipeWire(
                    "timed out waiting for PipeWire backend initialization".to_string(),
                ))
            }
        }
    }

    /// Sends a new DSP parameter snapshot wait-free into the RT audio callback.
    /// Also saves the snapshot on the control plane so reconnects restore the exact EQ state.
    pub fn push_dsp_params(&mut self, params: DspParams) -> TunesResult<()> {
        let mut guard = self
            .control
            .lock()
            .map_err(|_| TunesError::PipeWire("PipeWire control lock poisoned".to_string()))?;
        let bypass = params.bypass;
        guard.bypass_requested = bypass;
        guard.latest_params = params;

        if let Some(ref tx) = guard.cmd_tx {
            let _ = tx.send(PwCommand::SetBypassedState(bypass));
        }
        if let Some(ref mut param_tx) = guard.param_tx {
            param_tx.publish(params);
        }
        Ok(())
    }

    /// Selects a manual output sink by `node.name`, or `None` to follow the system default sink.
    pub fn select_output_device(&self, node_name: Option<String>) -> TunesResult<()> {
        let mut guard = self
            .control
            .lock()
            .map_err(|_| TunesError::PipeWire("PipeWire control lock poisoned".to_string()))?;
        guard.manual_output_device = node_name.clone();
        if let Some(ref tx) = guard.cmd_tx {
            let _ = tx.send(PwCommand::SelectOutputDevice(node_name));
        }
        Ok(())
    }

    /// Notifies the backend that the system is preparing to suspend.
    pub fn notify_suspend_prepare(&self) {
        if let Ok(guard) = self.control.lock() {
            if let Some(ref tx) = guard.cmd_tx {
                let _ = tx.send(PwCommand::SuspendPrepare);
            }
        }
    }

    /// Notifies the backend that the system resumed from suspend and should verify/recover links.
    pub fn notify_resume_recover(&self) {
        if let Ok(guard) = self.control.lock() {
            if let Some(ref tx) = guard.cmd_tx {
                let _ = tx.send(PwCommand::ResumeRecover);
            }
        }
    }

    /// Requests a clean tear-down and reconnection to PipeWire.
    pub fn trigger_recovery(&self) {
        if let Ok(guard) = self.control.lock() {
            if let Some(ref tx) = guard.cmd_tx {
                let _ = tx.send(PwCommand::TriggerRecovery);
            }
        }
    }

    pub fn snapshot(&self) -> BackendSnapshot {
        self.snapshot.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn telemetry(&self) -> &Arc<RtTelemetry> {
        &self.telemetry
    }

    pub fn spectrum_tap(&self) -> &Arc<SpectrumTap> {
        &self.spectrum_tap
    }

    /// Performs reversible shutdown: clears stream target metadata, unlinks pipeline,
    /// destroys filter and virtual sink, and stops the PipeWire thread.
    pub fn shutdown(&mut self) {
        if self.shutting_down {
            return;
        }
        self.shutting_down = true;
        self.shutdown_requested.store(true, Ordering::SeqCst);
        if let Ok(guard) = self.control.lock() {
            if let Some(ref tx) = guard.cmd_tx {
                let _ = tx.send(PwCommand::Shutdown);
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for PipeWireBackend {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct PwRuntimeState {
    sm: EngineStateMachine,
    router: GraphRouter,
    bypass_requested: bool,
    pipewire_version: Option<String>,
    last_error: Option<String>,
    reconnect_count: Arc<AtomicU64>,
    sleep_resume_count: Arc<AtomicU64>,
    metadata: Option<(Metadata, MetadataListener)>,
    active_links: HashMap<DesiredPortLink, Link>,
    virtual_sink_proxy: Option<Node>,
    dsp_filter: Option<PwDspFilter>,
}

impl PwRuntimeState {
    fn new(
        bypass_requested: bool,
        manual_output: Option<String>,
        reconnect_count: Arc<AtomicU64>,
        sleep_resume_count: Arc<AtomicU64>,
    ) -> Self {
        let mut router = GraphRouter::default();
        router.set_manual_output_device(manual_output);
        Self {
            sm: EngineStateMachine::new(),
            router,
            bypass_requested,
            pipewire_version: None,
            last_error: None,
            reconnect_count,
            sleep_resume_count,
            metadata: None,
            active_links: HashMap::new(),
            virtual_sink_proxy: None,
            dsp_filter: None,
        }
    }

    fn virtual_sink_id(&self) -> Option<u32> {
        self.router
            .find_node_by_name(VIRTUAL_SINK_NAME)
            .map(|n| n.id)
    }

    fn virtual_sink_serial(&self) -> Option<u64> {
        self.router
            .find_node_by_name(VIRTUAL_SINK_NAME)
            .map(|n| n.serial)
    }

    fn filter_node_id(&self) -> Option<u32> {
        self.dsp_filter
            .as_ref()
            .and_then(PwDspFilter::node_id)
            .or_else(|| {
                self.router
                    .find_node_by_name(tunes_common::constants::FILTER_NODE_NAME)
                    .map(|n| n.id)
            })
    }

    fn clear_routed_streams(&mut self) {
        if let Some((metadata, _)) = self.metadata.as_ref() {
            for stream_id in self.router.routed_stream_ids.drain() {
                metadata.set_property(stream_id, "target.node", None, None);
                metadata.set_property(stream_id, "target.object", None, None);
            }
        } else {
            self.router.routed_stream_ids.clear();
        }
    }

    fn reconcile(&mut self, core: &Core, shared_snapshot: &Arc<RwLock<BackendSnapshot>>) {
        let vs_id = self.virtual_sink_id();
        let vs_serial = self.virtual_sink_serial();
        let flt_id = self.filter_node_id();
        let target = self.router.resolve_target_output();

        // 1. Reconcile audio links: virtual_sink -> filter -> target_output.
        let desired_links = match (vs_id, flt_id, target.as_ref()) {
            (Some(v), Some(f), Some(t)) => self.router.plan_pipeline_links(v, f, t.node_id),
            _ => Vec::new(),
        };

        // Remove obsolete links first.
        let desired_set: std::collections::HashSet<DesiredPortLink> =
            desired_links.iter().copied().collect();
        self.active_links.retain(|k, _| desired_set.contains(k));

        // Create missing links in planned order (downstream before upstream).
        for spec in desired_links {
            if self.active_links.contains_key(&spec) {
                continue;
            }
            let props = properties! {
                *pipewire::keys::LINK_OUTPUT_NODE => spec.output_node_id.to_string(),
                *pipewire::keys::LINK_OUTPUT_PORT => spec.output_port_id.to_string(),
                *pipewire::keys::LINK_INPUT_NODE => spec.input_node_id.to_string(),
                *pipewire::keys::LINK_INPUT_PORT => spec.input_port_id.to_string(),
                *pipewire::keys::OBJECT_LINGER => "false",
            };
            match core.create_object::<Link>("link-factory", &props) {
                Ok(link) => {
                    debug!(
                        "linked {}:{} -> {}:{}",
                        spec.output_node_id,
                        spec.output_port_id,
                        spec.input_node_id,
                        spec.input_port_id
                    );
                    self.active_links.insert(spec, link);
                }
                Err(err) => {
                    warn!("failed to create PipeWire link {:?}: {err}", spec);
                }
            }
        }

        // 2. Route active desktop playback streams to tunes_eq_sink (only once pipeline is linked).
        if self.active_links.len() >= 4 {
            if let (Some(v_id), Some(v_serial), Some((metadata, _))) =
                (vs_id, vs_serial, self.metadata.as_ref())
            {
                let streams = self.router.unrouted_playback_streams();
                for stream_id in streams {
                    let id_str = v_id.to_string();
                    let serial_str = v_serial.to_string();
                    metadata.set_property(stream_id, "target.node", Some("Spa:Id"), Some(&id_str));
                    metadata.set_property(
                        stream_id,
                        "target.object",
                        Some("Spa:Id"),
                        Some(&serial_str),
                    );
                    self.router.routed_stream_ids.insert(stream_id);
                    debug!("routed playback stream {stream_id} to {VIRTUAL_SINK_NAME}");
                }
            }
        }

        // 3. Update engine state machine based on current graph health.
        let target_state = if target.is_none() {
            EngineState::DeviceUnavailable
        } else if self.active_links.len() >= 4 {
            if self.bypass_requested {
                EngineState::Bypassed
            } else {
                EngineState::Processing
            }
        } else {
            EngineState::Ready
        };

        if self.sm.state() != EngineState::ShuttingDown
            && self.sm.transition(target_state).is_err()
            && matches!(
                self.sm.state(),
                EngineState::DeviceUnavailable | EngineState::Recovering
            )
        {
            let _ = self.sm.transition(EngineState::Ready);
            let _ = self.sm.transition(target_state);
        }

        self.publish_snapshot(shared_snapshot, target.map(|t| t.node_name));
    }

    fn publish_snapshot(
        &self,
        shared_snapshot: &Arc<RwLock<BackendSnapshot>>,
        active_output_device: Option<String>,
    ) {
        if let Ok(mut guard) = shared_snapshot.write() {
            guard.state = self.sm.state();
            guard.pipewire_version = self.pipewire_version.clone();
            guard.devices = self.router.eligible_output_devices();
            guard.active_output_device = active_output_device;
            guard.follow_default_output = self.router.manual_output_device.is_none();
            guard.virtual_sink_id = self.virtual_sink_id();
            guard.filter_node_id = self.filter_node_id();
            guard.active_link_count = self.active_links.len();
            guard.routed_stream_count = self.router.routed_stream_ids.len();
            guard.reconnect_count = self.reconnect_count.load(Ordering::Relaxed);
            guard.sleep_resume_count = self.sleep_resume_count.load(Ordering::Relaxed);
            guard.last_error = self.last_error.clone();
        }
    }

    fn cleanup_routing_and_proxies(
        &mut self,
        shared_snapshot: &Arc<RwLock<BackendSnapshot>>,
        final_state: EngineState,
    ) {
        let _ = self.sm.transition(final_state);
        self.clear_routed_streams();

        // Destroy owned links, filter, and virtual sink in reverse order.
        self.active_links.clear();
        self.dsp_filter.take();
        self.virtual_sink_proxy.take();
        self.metadata.take();

        self.publish_snapshot(shared_snapshot, None);
    }
}

/// Computes bounded exponential backoff in milliseconds for reconnect attempt `attempt` (0-based).
pub fn reconnect_backoff_ms(attempt: u32) -> u64 {
    let shift = attempt.min(6);
    INITIAL_BACKOFF_MS
        .saturating_mul(1u64 << shift)
        .min(MAX_BACKOFF_MS)
}

fn sleep_interruptible(duration: Duration, shutdown_requested: &AtomicBool) -> bool {
    let step = Duration::from_millis(50);
    let mut elapsed = Duration::ZERO;
    while elapsed < duration {
        if shutdown_requested.load(Ordering::Acquire) {
            return true;
        }
        let chunk = step.min(duration.saturating_sub(elapsed));
        thread::sleep(chunk);
        elapsed += chunk;
    }
    shutdown_requested.load(Ordering::Acquire)
}

fn update_supervisor_snapshot(
    shared_snapshot: &Arc<RwLock<BackendSnapshot>>,
    state: EngineState,
    last_error: Option<String>,
    reconnect_count: u64,
    sleep_resume_count: u64,
) {
    if let Ok(mut guard) = shared_snapshot.write() {
        guard.state = state;
        guard.active_output_device = None;
        guard.virtual_sink_id = None;
        guard.filter_node_id = None;
        guard.active_link_count = 0;
        guard.routed_stream_count = 0;
        guard.reconnect_count = reconnect_count;
        guard.sleep_resume_count = sleep_resume_count;
        guard.last_error = last_error;
    }
}

fn run_pipewire_supervisor(
    control: Arc<Mutex<SharedControl>>,
    shutdown_requested: Arc<AtomicBool>,
    shared_snapshot: Arc<RwLock<BackendSnapshot>>,
    telemetry: Arc<RtTelemetry>,
    spectrum_tap: Arc<SpectrumTap>,
    remote_name: Option<String>,
    ready_tx: mpsc::Sender<TunesResult<()>>,
) {
    pipewire::init();

    let reconnect_count = Arc::new(AtomicU64::new(0));
    let sleep_resume_count = Arc::new(AtomicU64::new(0));
    let mut initial_ready_tx = Some(ready_tx);
    let mut attempt: u32 = 0;
    let mut has_connected_once = false;

    while !shutdown_requested.load(Ordering::Acquire) {
        if has_connected_once {
            let state = if attempt >= FAILED_THRESHOLD_ATTEMPTS {
                EngineState::Failed
            } else {
                EngineState::Recovering
            };
            update_supervisor_snapshot(
                &shared_snapshot,
                state,
                Some(format!(
                    "Reconnecting to PipeWire (attempt {})",
                    attempt + 1
                )),
                reconnect_count.load(Ordering::Relaxed),
                sleep_resume_count.load(Ordering::Relaxed),
            );
        }

        let session_res = run_pipewire_session(
            &control,
            &shutdown_requested,
            &shared_snapshot,
            &telemetry,
            &spectrum_tap,
            remote_name.as_deref(),
            &reconnect_count,
            &sleep_resume_count,
            has_connected_once,
            &mut initial_ready_tx,
        );

        // Clear session channels between attempts.
        if let Ok(mut ctrl) = control.lock() {
            ctrl.cmd_tx = None;
            ctrl.param_tx = None;
        }

        if shutdown_requested.load(Ordering::Acquire) {
            break;
        }

        match session_res {
            Ok(()) => {
                // Connected cleanly and later disconnected (PipeWire restart / recovery trigger).
                has_connected_once = true;
                attempt = 0;
                warn!("PipeWire session ended unexpectedly; scheduling automatic reconnection");
            }
            Err(err) => {
                if !has_connected_once {
                    // Initial startup failure: report error immediately and exit.
                    if let Some(tx) = initial_ready_tx.take() {
                        let _ = tx.send(Err(err));
                    }
                    return;
                }
                warn!("PipeWire reconnect attempt {} failed: {err}", attempt + 1);
                attempt = attempt.saturating_add(1);
                let state = if attempt >= FAILED_THRESHOLD_ATTEMPTS {
                    EngineState::Failed
                } else {
                    EngineState::Reconnecting
                };
                update_supervisor_snapshot(
                    &shared_snapshot,
                    state,
                    Some(err.to_string()),
                    reconnect_count.load(Ordering::Relaxed),
                    sleep_resume_count.load(Ordering::Relaxed),
                );
            }
        }

        let delay = Duration::from_millis(reconnect_backoff_ms(attempt));
        info!(
            "waiting {} ms before PipeWire reconnect attempt",
            delay.as_millis()
        );
        if sleep_interruptible(delay, &shutdown_requested) {
            break;
        }
    }

    update_supervisor_snapshot(
        &shared_snapshot,
        EngineState::ShuttingDown,
        None,
        reconnect_count.load(Ordering::Relaxed),
        sleep_resume_count.load(Ordering::Relaxed),
    );
}

#[allow(clippy::too_many_arguments)]
fn run_pipewire_session(
    control: &Arc<Mutex<SharedControl>>,
    shutdown_requested: &Arc<AtomicBool>,
    shared_snapshot: &Arc<RwLock<BackendSnapshot>>,
    telemetry: &Arc<RtTelemetry>,
    spectrum_tap: &Arc<SpectrumTap>,
    remote_name: Option<&str>,
    reconnect_count: &Arc<AtomicU64>,
    sleep_resume_count: &Arc<AtomicU64>,
    is_reconnect: bool,
    initial_ready_tx: &mut Option<mpsc::Sender<TunesResult<()>>>,
) -> TunesResult<()> {
    let mainloop = MainLoop::new(None)
        .map_err(|err| TunesError::PipeWire(format!("MainLoop::new failed: {err}")))?;

    let ctx_props = build_context_properties();
    let context = Context::with_properties(&mainloop, ctx_props)
        .map_err(|err| TunesError::PipeWire(format!("Context::with_properties failed: {err}")))?;

    let connect_props = remote_name.map(|name| {
        properties! {
            *pipewire::keys::REMOTE_NAME => name,
        }
    });

    let core = context
        .connect(connect_props)
        .map_err(|err| TunesError::PipeWire(format!("PipeWire core connection failed: {err}")))?;

    let registry = Rc::new(
        core.get_registry()
            .map_err(|err| TunesError::PipeWire(format!("core.get_registry failed: {err}")))?,
    );

    let (initial_params, bypass_requested, manual_output) = {
        let guard = control
            .lock()
            .map_err(|_| TunesError::PipeWire("PipeWire control lock poisoned".to_string()))?;
        (
            guard.latest_params,
            guard.bypass_requested,
            guard.manual_output_device.clone(),
        )
    };

    let (param_tx, param_rx) = params_mailbox(initial_params);
    let (cmd_tx, cmd_rx) = pipewire::channel::channel::<PwCommand>();

    let state = Rc::new(RefCell::new(PwRuntimeState::new(
        bypass_requested,
        manual_output,
        Arc::clone(reconnect_count),
        Arc::clone(sleep_resume_count),
    )));
    {
        let mut st = state.borrow_mut();
        let _ = st.sm.transition(EngineState::Connecting);
        st.publish_snapshot(shared_snapshot, None);
    }

    // Create client-owned virtual sink (`adapter` / `support.null-audio-sink`).
    let virtual_sink_props = properties! {
        *pipewire::keys::APP_ID => APP_ID,
        *pipewire::keys::MEDIA_CLASS => "Audio/Sink",
        *pipewire::keys::NODE_NAME => VIRTUAL_SINK_NAME,
        *pipewire::keys::NODE_DESCRIPTION => VIRTUAL_SINK_DESCRIPTION,
        *pipewire::keys::NODE_VIRTUAL => "true",
        *pipewire::keys::NODE_GROUP => NODE_GROUP_NAME,
        "node.link-group" => NODE_GROUP_NAME,
        *pipewire::keys::FACTORY_NAME => "support.null-audio-sink",
        "audio.channels" => "2",
        "audio.position" => "FL,FR",
        "adapter.auto-port-config" => "{ mode = dsp monitor = true position = [ FL FR ] }",
        "monitor.passthrough" => "true",
        "priority.session" => "0",
        *pipewire::keys::OBJECT_LINGER => "false",
    };

    let virtual_sink_proxy = core
        .create_object::<Node>("adapter", &virtual_sink_props)
        .map_err(|err| {
            TunesError::PipeWire(format!("failed to create virtual sink adapter: {err}"))
        })?;

    // Create and connect the single RT `pw_filter` node.
    let dsp_filter = match PwDspFilter::create_and_connect(
        &core,
        initial_params,
        param_rx,
        Arc::clone(telemetry),
        Arc::clone(spectrum_tap),
    ) {
        Ok(f) => f,
        Err(err) => {
            drop(virtual_sink_proxy);
            return Err(err);
        }
    };

    if is_reconnect {
        reconnect_count.fetch_add(1, Ordering::Relaxed);
        info!(
            "reconnected to PipeWire cleanly (total reconnects: {})",
            reconnect_count.load(Ordering::Relaxed)
        );
    }

    {
        let mut ctrl = control
            .lock()
            .map_err(|_| TunesError::PipeWire("PipeWire control lock poisoned".to_string()))?;
        ctrl.param_tx = Some(param_tx);
        ctrl.cmd_tx = Some(cmd_tx);
    }

    {
        let mut st = state.borrow_mut();
        st.virtual_sink_proxy = Some(virtual_sink_proxy);
        st.dsp_filter = Some(dsp_filter);
        let _ = st.sm.transition(EngineState::Ready);
        st.publish_snapshot(shared_snapshot, None);
    }

    let core_rc = Rc::new(core);

    // Core listener: version info and disconnect/error handling.
    let st_core_info = Rc::clone(&state);
    let snap_core_info = Arc::clone(shared_snapshot);
    let st_core_err = Rc::clone(&state);
    let snap_core_err = Arc::clone(shared_snapshot);
    let ml_err = mainloop.downgrade();

    let _core_listener = core_rc
        .add_listener_local()
        .info(move |info| {
            let mut st = st_core_info.borrow_mut();
            st.pipewire_version = Some(info.version().to_string());
            let active = st.router.resolve_target_output().map(|d| d.node_name);
            st.publish_snapshot(&snap_core_info, active);
            info!("connected to PipeWire core version {}", info.version());
        })
        .error(move |id, _seq, res, message| {
            warn!("PipeWire core error on object {id} (res={res}): {message}");
            let is_disconnect = id == pipewire::core::PW_ID_CORE
                && (res == -libc::EPIPE
                    || res == -libc::ECONNRESET
                    || res == -libc::ESHUTDOWN
                    || message.contains("connection"));
            if is_disconnect {
                let mut st = st_core_err.borrow_mut();
                st.last_error = Some(format!("PipeWire core error ({res}): {message}"));
                let _ = st.sm.transition(EngineState::Reconnecting);
                st.publish_snapshot(&snap_core_err, None);
                if let Some(ml) = ml_err.upgrade() {
                    ml.quit();
                }
            }
        })
        .register();

    // Registry listener: tracks nodes, ports, and default metadata.
    let st_reg = Rc::clone(&state);
    let core_reg = Rc::clone(&core_rc);
    let reg_bind = Rc::clone(&registry);
    let snap_reg = Arc::clone(shared_snapshot);

    let st_rem = Rc::clone(&state);
    let core_rem = Rc::clone(&core_rc);
    let snap_rem = Arc::clone(shared_snapshot);

    let _registry_listener = registry
        .add_listener_local()
        .global(move |global| {
            let Some(props) = global.props else {
                return;
            };

            match global.type_ {
                ObjectType::Node => {
                    let name = props
                        .get(*pipewire::keys::NODE_NAME)
                        .unwrap_or_default()
                        .to_string();
                    let description = props
                        .get(*pipewire::keys::NODE_DESCRIPTION)
                        .unwrap_or(&name)
                        .to_string();
                    let nick = props.get(*pipewire::keys::NODE_NICK).map(str::to_string);
                    let media_class = props
                        .get(*pipewire::keys::MEDIA_CLASS)
                        .unwrap_or_default()
                        .to_string();
                    let app_id = props.get(*pipewire::keys::APP_ID).map(str::to_string);
                    let serial = props
                        .get("object.serial")
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(u64::from(global.id));
                    let priority = props
                        .get(*pipewire::keys::PRIORITY_SESSION)
                        .and_then(|s| s.parse::<i32>().ok())
                        .unwrap_or(0);

                    let mut st = st_reg.borrow_mut();
                    st.router.upsert_node(NodeRecord {
                        id: global.id,
                        serial,
                        name,
                        description,
                        nick,
                        media_class,
                        app_id,
                        priority,
                        route_name: None,
                        route_description: None,
                    });
                    st.reconcile(&core_reg, &snap_reg);
                }
                ObjectType::Port => {
                    let Some(node_id) = props
                        .get(*pipewire::keys::NODE_ID)
                        .and_then(|s| s.parse::<u32>().ok())
                    else {
                        return;
                    };
                    let direction = match props.get(*pipewire::keys::PORT_DIRECTION) {
                        Some("in") => PortDirection::Input,
                        Some("out") => PortDirection::Output,
                        _ => return,
                    };
                    let channel = props
                        .get(*pipewire::keys::AUDIO_CHANNEL)
                        .unwrap_or_default()
                        .to_string();
                    let port_name = props
                        .get(*pipewire::keys::PORT_NAME)
                        .unwrap_or_default()
                        .to_string();
                    let is_monitor = props
                        .get(*pipewire::keys::PORT_MONITOR)
                        .map(|v| v == "true" || v == "1")
                        .unwrap_or(false)
                        || port_name.starts_with("monitor_");

                    let mut st = st_reg.borrow_mut();
                    st.router.upsert_port(PortRecord {
                        id: global.id,
                        node_id,
                        direction,
                        channel,
                        port_name,
                        is_monitor,
                    });
                    st.reconcile(&core_reg, &snap_reg);
                }
                ObjectType::Metadata if props.get("metadata.name") == Some("default") => {
                    match reg_bind.bind::<Metadata, _>(global) {
                        Ok(metadata) => {
                            let st_meta = Rc::clone(&st_reg);
                            let core_meta = Rc::clone(&core_reg);
                            let snap_meta = Arc::clone(&snap_reg);
                            let listener = metadata
                                .add_listener_local()
                                .property(move |subject, key, _type, value| {
                                    if subject == pipewire::core::PW_ID_CORE
                                        && key == Some("default.audio.sink")
                                    {
                                        let parsed = value.and_then(parse_default_sink_name);
                                        let mut st = st_meta.borrow_mut();
                                        st.router.set_default_sink(parsed);
                                        st.reconcile(&core_meta, &snap_meta);
                                    }
                                    0
                                })
                                .register();
                            let mut st = st_reg.borrow_mut();
                            st.metadata = Some((metadata, listener));
                            st.reconcile(&core_reg, &snap_reg);
                        }
                        Err(err) => {
                            warn!("failed to bind PipeWire default metadata: {err}");
                        }
                    }
                }
                _ => {}
            }
        })
        .global_remove(move |id| {
            let mut st = st_rem.borrow_mut();
            st.router.remove_global(id);
            st.reconcile(&core_rem, &snap_rem);
        })
        .register();

    // Command channel receiver attached to the PipeWire mainloop.
    let st_cmd = Rc::clone(&state);
    let core_cmd = Rc::clone(&core_rc);
    let snap_cmd = Arc::clone(shared_snapshot);
    let ctrl_cmd = Arc::clone(control);
    let sleep_cnt_cmd = Arc::clone(sleep_resume_count);
    let ml_cmd = mainloop.downgrade();

    let _cmd_receiver = cmd_rx.attach(mainloop.loop_(), move |cmd| match cmd {
        PwCommand::SelectOutputDevice(node_name) => {
            let mut st = st_cmd.borrow_mut();
            st.router.set_manual_output_device(node_name);
            st.reconcile(&core_cmd, &snap_cmd);
        }
        PwCommand::SetBypassedState(bypassed) => {
            let mut st = st_cmd.borrow_mut();
            st.bypass_requested = bypassed;
            st.reconcile(&core_cmd, &snap_cmd);
        }
        PwCommand::SuspendPrepare => {
            info!("system suspend detected; clearing temporary stream target overrides");
            let mut st = st_cmd.borrow_mut();
            st.clear_routed_streams();
            let _ = core_cmd.sync(0);
            let active = st.router.resolve_target_output().map(|d| d.node_name);
            st.publish_snapshot(&snap_cmd, active);
        }
        PwCommand::ResumeRecover => {
            sleep_cnt_cmd.fetch_add(1, Ordering::Relaxed);
            info!("system resume detected; re-syncing PipeWire routing and DSP state");
            let mut st = st_cmd.borrow_mut();
            st.active_links.clear();
            st.router.routed_stream_ids.clear();
            if let Ok(mut ctrl) = ctrl_cmd.lock() {
                let latest = ctrl.latest_params;
                if let Some(ref mut tx) = ctrl.param_tx {
                    tx.publish(latest);
                }
            }
            let _ = core_cmd.sync(0);
            st.reconcile(&core_cmd, &snap_cmd);
        }
        PwCommand::TriggerRecovery => {
            info!("manual PipeWire recovery requested; reconnecting session");
            let mut st = st_cmd.borrow_mut();
            let _ = st.sm.transition(EngineState::Reconnecting);
            st.publish_snapshot(&snap_cmd, None);
            if let Some(ml) = ml_cmd.upgrade() {
                ml.quit();
            }
        }
        PwCommand::Shutdown => {
            let mut st = st_cmd.borrow_mut();
            st.cleanup_routing_and_proxies(&snap_cmd, EngineState::ShuttingDown);
            let _ = core_cmd.sync(0);
            if let Some(ml) = ml_cmd.upgrade() {
                ml.quit();
            }
        }
    });

    let _ = core_rc.sync(0);
    if let Some(tx) = initial_ready_tx.take() {
        let _ = tx.send(Ok(()));
    }

    mainloop.run();

    let final_state = if shutdown_requested.load(Ordering::Acquire) {
        EngineState::ShuttingDown
    } else {
        EngineState::Reconnecting
    };
    state
        .borrow_mut()
        .cleanup_routing_and_proxies(shared_snapshot, final_state);
    Ok(())
}

fn build_context_properties() -> pipewire::properties::Properties {
    // PipeWire < 1.4.0 (including Ubuntu 24.04's 1.0.5) needs client-rt.conf for RT data loops.
    properties! {
        *pipewire::keys::CONFIG_NAME => "client-rt.conf",
        *pipewire::keys::MEDIA_TYPE => "Audio",
        *pipewire::keys::MEDIA_CATEGORY => "Manager",
        *pipewire::keys::MEDIA_ROLE => "Music",
        *pipewire::keys::APP_ID => APP_ID,
    }
}

fn parse_default_sink_name(raw_json: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(raw_json).ok()?;
    val.get("name")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_sink_metadata_json() {
        assert_eq!(
            parse_default_sink_name(r#"{"name":"alsa_output.pci-0000_00_1f.3.analog-stereo"}"#),
            Some("alsa_output.pci-0000_00_1f.3.analog-stereo".to_string())
        );
        assert_eq!(parse_default_sink_name(r#"{"name":""}"#), None);
        assert_eq!(parse_default_sink_name("not json"), None);
    }

    #[test]
    fn reconnect_backoff_grows_exponentially_and_caps() {
        assert_eq!(reconnect_backoff_ms(0), 250);
        assert_eq!(reconnect_backoff_ms(1), 500);
        assert_eq!(reconnect_backoff_ms(2), 1_000);
        assert_eq!(reconnect_backoff_ms(3), 2_000);
        assert_eq!(reconnect_backoff_ms(4), 4_000);
        assert_eq!(reconnect_backoff_ms(5), 5_000);
        assert_eq!(reconnect_backoff_ms(50), 5_000);
    }
}
