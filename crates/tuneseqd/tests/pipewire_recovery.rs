//! Phase 7 reliability integration test: verifies automatic PipeWire restart reconnection,
//! preset/EQ preservation across reconnects, diagnostics sanitization, preferences/autostart,
//! manual recovery trigger, and safe defaults restoration against a private PipeWire daemon.

use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use tunes_common::ipc::{IpcRequest, IpcResponse};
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
    let conf_path = runtime_dir.join("pipewire-recovery.conf");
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
        node.name        = "mock_bose_speakers"
        node.description = "Mock Bose Speakers"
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

    let socket = runtime_dir.join("pipewire-0");
    let _ = fs::remove_file(&socket);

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
fn pipewire_restart_auto_recovers_and_preserves_eq_state() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("info")
        .with_test_writer()
        .try_init();

    let tmp = tempfile::tempdir().expect("create tempdir");
    let runtime_dir = tmp.path();

    let mut pw_daemon =
        spawn_isolated_pipewire(runtime_dir).expect("spawn first isolated PipeWire daemon");

    // SAFETY: Dedicated integration test binary running this single test exclusively.
    std::env::set_var("PIPEWIRE_RUNTIME_DIR", runtime_dir);
    std::env::set_var("XDG_RUNTIME_DIR", runtime_dir);

    let paths = AppPaths {
        config_dir: runtime_dir.join("xdg_config/tunes-eq"),
        data_dir: runtime_dir.join("xdg_data/tunes-eq"),
        state_dir: runtime_dir.join("xdg_state/tunes-eq"),
        cache_dir: runtime_dir.join("xdg_cache/tunes-eq"),
        runtime_dir: runtime_dir.to_path_buf(),
    };

    let shutdown_flag = Arc::new(AtomicBool::new(false));
    let mut controller = EngineController::start(
        &paths,
        Some("pipewire-0".to_string()),
        false,
        Arc::clone(&shutdown_flag),
    )
    .expect("start EngineController");

    let socket_path = runtime_dir.join("engine.sock");
    let server = IpcServer::bind(&socket_path).expect("bind IPC server");
    let flag_for_server = Arc::clone(&shutdown_flag);
    let server_thread = thread::spawn(move || {
        server
            .run_loop(&mut controller, &flag_for_server)
            .expect("IPC loop");
        controller.shutdown();
    });

    // 1. Wait for Processing state and load Bose Speakers.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(IpcResponse::Status(st)) = send_request(&socket_path, &IpcRequest::GetStatus) {
            if st.state == EngineState::Processing {
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for initial Processing state"
        );
        thread::sleep(Duration::from_millis(50));
    }

    let IpcResponse::Status(bose_status) = send_request(
        &socket_path,
        &IpcRequest::LoadPreset("Bose Speakers".to_string()),
    )
    .unwrap() else {
        panic!("expected Status after loading Bose preset");
    };
    assert_eq!(bose_status.active_preset.as_deref(), Some("Bose Speakers"));

    // 2. Verify diagnostics and preferences IPC.
    let IpcResponse::Diagnostics(diag) =
        send_request(&socket_path, &IpcRequest::GetDiagnostics).unwrap()
    else {
        panic!("expected Diagnostics response");
    };
    assert!(diag.daemon_reachable);
    assert!(!diag.audio_content_included);
    assert!(!diag.telemetry_enabled);
    assert_eq!(diag.reconnect_count, 0);
    assert_eq!(diag.active_link_count, 4);
    assert_eq!(diag.active_preset.as_deref(), Some("Bose Speakers"));

    assert_eq!(
        send_request(&socket_path, &IpcRequest::SetAutostart(true)).unwrap(),
        IpcResponse::Ack
    );
    assert_eq!(
        send_request(&socket_path, &IpcRequest::SetBackgroundMode(false)).unwrap(),
        IpcResponse::Ack
    );
    let IpcResponse::Preferences {
        background_mode,
        autostart_enabled,
    } = send_request(&socket_path, &IpcRequest::GetPreferences).unwrap()
    else {
        panic!("expected Preferences response");
    };
    assert!(!background_mode);
    assert!(autostart_enabled);
    assert!(paths.autostart_desktop_file().exists());

    // 3. Kill PipeWire daemon mid-session to simulate PipeWire crash/restart.
    drop(pw_daemon);

    let disconnect_deadline = Instant::now() + Duration::from_secs(4);
    loop {
        if let Ok(IpcResponse::Status(st)) = send_request(&socket_path, &IpcRequest::GetStatus) {
            if matches!(
                st.state,
                EngineState::Reconnecting | EngineState::Recovering
            ) {
                break;
            }
        }
        assert!(
            Instant::now() < disconnect_deadline,
            "engine did not enter Reconnecting/Recovering after PipeWire stopped"
        );
        thread::sleep(Duration::from_millis(50));
    }

    // 4. Restart isolated PipeWire daemon on the same socket and verify automatic recovery.
    pw_daemon = spawn_isolated_pipewire(runtime_dir).expect("respawn isolated PipeWire daemon");

    let recover_deadline = Instant::now() + Duration::from_secs(8);
    let recovered = loop {
        if let Ok(IpcResponse::Status(st)) = send_request(&socket_path, &IpcRequest::GetStatus) {
            if st.state == EngineState::Processing && st.reconnect_count >= 1 {
                break *st;
            }
        }
        assert!(
            Instant::now() < recover_deadline,
            "engine did not automatically reconnect and resume Processing after PipeWire restart"
        );
        thread::sleep(Duration::from_millis(80));
    };

    assert_eq!(recovered.active_preset.as_deref(), Some("Bose Speakers"));
    assert_eq!(
        recovered.active_output_device.as_deref(),
        Some("mock_bose_speakers")
    );
    assert!(recovered.reconnect_count >= 1);

    // 5. Verify manual TriggerRecovery reconnects cleanly too.
    let prev_reconnects = recovered.reconnect_count;
    assert_eq!(
        send_request(&socket_path, &IpcRequest::TriggerRecovery).unwrap(),
        IpcResponse::Ack
    );
    let manual_deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if let Ok(IpcResponse::Status(st)) = send_request(&socket_path, &IpcRequest::GetStatus) {
            if st.state == EngineState::Processing && st.reconnect_count > prev_reconnects {
                break;
            }
        }
        assert!(
            Instant::now() < manual_deadline,
            "manual TriggerRecovery did not complete reconnection"
        );
        thread::sleep(Duration::from_millis(60));
    }

    // 6. Verify RestoreDefaults resets preset to Flat and restores default background_mode.
    let IpcResponse::Status(defaults) =
        send_request(&socket_path, &IpcRequest::RestoreDefaults).unwrap()
    else {
        panic!("expected Status after RestoreDefaults");
    };
    assert_eq!(defaults.active_preset.as_deref(), Some("Flat"));
    assert!(defaults.background_mode);

    // 7. Clean shutdown.
    assert_eq!(
        send_request(&socket_path, &IpcRequest::Shutdown).unwrap(),
        IpcResponse::Ack
    );
    server_thread.join().expect("server thread joined cleanly");
    assert!(!socket_path.exists());
    drop(pw_daemon);
}
