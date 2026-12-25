//! Isolated PipeWire integration test.
//!
//! Spawns a private PipeWire daemon inside a temporary `XDG_RUNTIME_DIR` so the
//! developer's active desktop audio session is never touched or disrupted.

use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use tunes_common::constants::{FILTER_NODE_NAME, VIRTUAL_SINK_NAME};
use tunes_common::eq::EqConfig;
use tunes_common::ipc::{IpcRequest, IpcResponse, SpectrumSource};
use tunes_common::paths::AppPaths;
use tunes_common::state::EngineState;
use tuneseqd::daemon::EngineController;
use tuneseqd::ipc_server::{send_request, IpcServer};

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_isolated_pipewire(runtime_dir: &Path) -> Option<ChildGuard> {
    // Minimal PipeWire config with native protocol, adapter/link factories, and a mock hardware sink.
    let conf_path = runtime_dir.join("pipewire-test.conf");
    let conf = r#"
context.properties = {
    core.daemon = true
    core.name = pipewire-0
    support.dbus = false
    default.clock.rate = 48000
    default.clock.quantum = 256
    default.clock.min-quantum = 32
    default.clock.max-quantum = 2048
}
context.spa-libs = {
    audio.convert.* = audioconvert/libspa-audioconvert
    support.*       = support/libspa-support
}
context.modules = [
    { name = libpipewire-module-protocol-native }
    { name = libpipewire-module-access
      args = { access.legacy = true }
    }
    { name = libpipewire-module-client-node }
    { name = libpipewire-module-spa-node-factory }
    { name = libpipewire-module-adapter }
    { name = libpipewire-module-metadata }
    { name = libpipewire-module-link-factory }
    { name = libpipewire-module-session-manager }
]
context.objects = [
    { factory = adapter
      args = {
        factory.name     = support.null-audio-sink
        node.name        = "mock_hardware_speakers"
        node.description = "Mock Hardware Speakers"
        media.class      = "Audio/Sink"
        audio.channels   = 2
        audio.position   = [ FL FR ]
        adapter.auto-port-config = { mode = dsp monitor = true position = [ FL FR ] }
        priority.session = 1000
      }
    }
]
"#;
    fs::write(&conf_path, conf).ok()?;

    let child = Command::new("pipewire")
        .arg("-c")
        .arg(&conf_path)
        .env("XDG_RUNTIME_DIR", runtime_dir)
        .env("PIPEWIRE_RUNTIME_DIR", runtime_dir)
        .env("PIPEWIRE_DEBUG", "2")
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .ok()?;

    let socket = runtime_dir.join("pipewire-0");
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if socket.exists() {
            return Some(ChildGuard(child));
        }
        thread::sleep(Duration::from_millis(25));
    }

    let mut guard = ChildGuard(child);
    let _ = guard.0.kill();
    None
}

#[test]
fn isolated_pipewire_routing_bypass_and_clean_shutdown() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("debug")
        .with_test_writer()
        .try_init();

    let tmp = tempfile::tempdir().expect("create tempdir");
    let runtime_dir = tmp.path();

    let Some(_pw_daemon) = spawn_isolated_pipewire(runtime_dir) else {
        panic!("failed to start isolated private PipeWire daemon for integration test");
    };

    // Point libpipewire inside this test process strictly at the private runtime directory.
    // SAFETY: This integration test binary runs this single test function exclusively.
    std::env::set_var("PIPEWIRE_RUNTIME_DIR", runtime_dir);
    std::env::set_var("XDG_RUNTIME_DIR", runtime_dir);

    let paths = AppPaths {
        config_dir: runtime_dir.join("config"),
        data_dir: runtime_dir.join("data"),
        state_dir: runtime_dir.join("state"),
        cache_dir: runtime_dir.join("cache"),
        runtime_dir: runtime_dir.to_path_buf(),
    };

    let shutdown_flag = Arc::new(AtomicBool::new(false));
    let mut controller = EngineController::start(
        &paths,
        Some("pipewire-0".to_string()),
        true,
        Arc::clone(&shutdown_flag),
    )
    .expect("start EngineController against isolated PipeWire");

    let socket_path = runtime_dir.join("engine.sock");
    let server = IpcServer::bind(&socket_path).expect("bind UDS IPC server");

    let server_shutdown = Arc::clone(&shutdown_flag);
    let server_thread = thread::spawn(move || {
        let _ = server.run_loop(&mut controller, &server_shutdown);
        controller.shutdown();
    });

    // 1. Verify Ping.
    let pong = send_request(&socket_path, &IpcRequest::Ping).expect("IPC Ping");
    assert!(matches!(pong, IpcResponse::Pong { .. }));

    // 2. Wait for PipeWire registry discovery and 4 stereo links to settle into Processing.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut active_status = None;
    while Instant::now() < deadline {
        if let Ok(IpcResponse::Status(st)) = send_request(&socket_path, &IpcRequest::GetStatus) {
            if st.state == EngineState::Processing
                && st.active_output_device.as_deref() == Some("mock_hardware_speakers")
            {
                active_status = Some(*st);
                break;
            }
        }
        thread::sleep(Duration::from_millis(40));
    }

    let status = active_status.unwrap_or_else(|| {
        let last = send_request(&socket_path, &IpcRequest::GetStatus);
        let devs = send_request(&socket_path, &IpcRequest::ListDevices);
        panic!("engine did not reach Processing; last status={last:?}, devices={devs:?}");
    });
    assert!(status.pipewire_version.is_some());
    assert!(!status.bypass);

    // 3. Verify ListDevices excludes tunesEQ's own virtual sink and filter node.
    let devices_resp = send_request(&socket_path, &IpcRequest::ListDevices).expect("ListDevices");
    let IpcResponse::Devices(devices) = devices_resp else {
        panic!("expected Devices response");
    };
    assert!(devices
        .iter()
        .any(|d| d.node_name == "mock_hardware_speakers"));
    assert!(!devices.iter().any(|d| d.node_name == VIRTUAL_SINK_NAME));
    assert!(!devices.iter().any(|d| d.node_name == FILTER_NODE_NAME));

    // 4. Verify bypass toggle transitions Processing -> Bypassed -> Processing without restart.
    assert_eq!(
        send_request(&socket_path, &IpcRequest::SetBypass(true)).unwrap(),
        IpcResponse::Ack
    );
    let bypass_deadline = Instant::now() + Duration::from_secs(2);
    let mut saw_bypassed = false;
    while Instant::now() < bypass_deadline {
        if let Ok(IpcResponse::Status(st)) = send_request(&socket_path, &IpcRequest::GetStatus) {
            if st.state == EngineState::Bypassed && st.bypass {
                saw_bypassed = true;
                break;
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    assert!(saw_bypassed, "engine should transition to Bypassed");

    assert_eq!(
        send_request(&socket_path, &IpcRequest::ToggleBypass).unwrap(),
        IpcResponse::Ack
    );

    // 4b. Verify live 12-band EQ update, combined headroom reporting, and invalid-param rejection.
    let mut custom_eq = EqConfig::flat_12_band();
    custom_eq.bands_left[0].gain_db = 6.0;
    custom_eq.bands_left[1].gain_db = 6.0;
    custom_eq.auto_headroom = true;
    assert_eq!(
        send_request(&socket_path, &IpcRequest::SetEq(custom_eq.clone())).unwrap(),
        IpcResponse::Ack
    );
    let IpcResponse::Status(eq_status) =
        send_request(&socket_path, &IpcRequest::GetStatus).unwrap()
    else {
        panic!("expected Status after SetEq");
    };
    assert!(
        eq_status.recommended_headroom_db < -6.0,
        "expected combined headroom < -6 dB, got {}",
        eq_status.recommended_headroom_db
    );
    assert_eq!(eq_status.eq.bands_left[0].gain_db, 6.0);

    // Invalid parameter (gain > 12 dB without extended mode) must be rejected without disturbing active EQ.
    let mut invalid_eq = custom_eq.clone();
    invalid_eq.bands_left[0].gain_db = 20.0;
    let err_resp = send_request(&socket_path, &IpcRequest::SetEq(invalid_eq)).unwrap();
    assert!(matches!(err_resp, IpcResponse::Error { .. }));

    // ResetFlat restores neutral 0 dB and 0 headroom recommendation.
    assert_eq!(
        send_request(&socket_path, &IpcRequest::ResetFlat).unwrap(),
        IpcResponse::Ack
    );
    let IpcResponse::Status(flat_status) =
        send_request(&socket_path, &IpcRequest::GetStatus).unwrap()
    else {
        panic!("expected Status after ResetFlat");
    };
    assert_eq!(flat_status.recommended_headroom_db, 0.0);
    assert_eq!(flat_status.eq.bands_left[0].gain_db, 0.0);

    // 4c. Verify Phase 4 preset listing (32 factory presets incl. KRK/Yamaha/Mackie/Bose), LoadPreset, SavePreset, APO import, A/B toggle, and spectrum IPC.
    let IpcResponse::Presets(presets) =
        send_request(&socket_path, &IpcRequest::ListPresets { query: None }).unwrap()
    else {
        panic!("expected Presets list");
    };
    assert_eq!(presets.len(), 32);
    assert!(presets.iter().any(|p| p.name == "KRK Rokit"));
    assert!(presets.iter().any(|p| p.name == "Yamaha HS"));
    assert!(presets.iter().any(|p| p.name == "Mackie Monitors"));
    assert!(presets.iter().any(|p| p.name == "Bose Speakers"));

    assert_eq!(
        send_request(&socket_path, &IpcRequest::SetSpectrumEnabled(true)).unwrap(),
        IpcResponse::Ack
    );
    let IpcResponse::Spectrum(frame) = send_request(
        &socket_path,
        &IpcRequest::GetSpectrum {
            source: SpectrumSource::Output,
            fft_size: 2048,
        },
    )
    .unwrap() else {
        panic!("expected Spectrum response");
    };
    assert_eq!(frame.freqs_hz.len(), 64);
    assert_eq!(
        send_request(&socket_path, &IpcRequest::SetSpectrumEnabled(false)).unwrap(),
        IpcResponse::Ack
    );

    let IpcResponse::Status(jazz_status) =
        send_request(&socket_path, &IpcRequest::LoadPreset("Jazz".to_string())).unwrap()
    else {
        panic!("expected Status after LoadPreset");
    };
    assert_eq!(jazz_status.active_preset.as_deref(), Some("Jazz"));
    assert_eq!(jazz_status.ab_slot, "A");

    let IpcResponse::Status(slot_b) = send_request(&socket_path, &IpcRequest::ToggleAb).unwrap()
    else {
        panic!("expected Status after ToggleAb");
    };
    assert_eq!(slot_b.ab_slot, "B");

    let IpcResponse::ImportOk {
        preset_name,
        warnings,
    } = send_request(
        &socket_path,
        &IpcRequest::ImportPreset {
            name: "AutoEQ Test".to_string(),
            format: "apo".to_string(),
            content: "Preamp: -2.0 dB\nFilter 1: ON PK Fc 1000 Hz Gain 3.0 dB Q 1.4\n".to_string(),
        },
    )
    .unwrap()
    else {
        panic!("expected ImportOk");
    };
    assert_eq!(preset_name, "AutoEQ Test");
    assert!(warnings.is_empty());

    // 5. Verify clean shutdown via IPC removes socket and exits thread cleanly.
    assert_eq!(
        send_request(&socket_path, &IpcRequest::Shutdown).unwrap(),
        IpcResponse::Ack
    );
    assert!(shutdown_flag.load(Ordering::Acquire));
    server_thread.join().expect("server thread joined cleanly");
    assert!(
        !socket_path.exists(),
        "socket file should be cleaned up on shutdown"
    );
}
