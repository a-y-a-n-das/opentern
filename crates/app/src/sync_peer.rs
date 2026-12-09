//! Background sync server for host and sync client loop.

use opentern_core::Store;
use opentern_core::sync::{Channel, PairingConfig, SyncMessage, PORT, is_tailscale_ip, perform_handshake};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

pub fn start_host_sync(dir: std::path::PathBuf, cancel: Arc<AtomicBool>) {
    thread::spawn(move || {
        let listener = match TcpListener::bind(("0.0.0.0", PORT)) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("Opentern Host Error: could not bind to sync port {PORT}: {e}. Ensure no other Opentern host is running.");
                return;
            }
        };
        let _ = listener.set_nonblocking(false);
        while !cancel.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, peer_addr)) => {
                    if !is_tailscale_ip(peer_addr.ip()) {
                        continue;
                    }
                    println!("Opentern Host: incoming connection accepted from {peer_addr}");
                    let dir = dir.clone();
                    let _ = thread::Builder::new().name("sync-host-session".into()).spawn(move || {
                        let Ok(mut store) = Store::open(&dir) else { return };
                        let _pairing = store.pairing().ok().flatten().unwrap_or_else(|| {
                            let cfg = PairingConfig {
                                role: "host".into(),
                                peer_name: opentern_core::handoff::device_name(),
                                tailscale_addr: "0.0.0.0".into(),
                                paired_at: jiff::Timestamp::now().as_millisecond(),
                                settings_transferred: true,
                                approved: true,
                            };
                            let _ = store.save_pairing(&cfg);
                            cfg
                        });
                        if let Ok(mut channel) = Channel::new(stream, false) {
                            host_session(&mut store, &mut channel);
                        }
                    });
                }
                Err(_) => {
                    thread::sleep(Duration::from_millis(200));
                }
            }
        }
    });
}

pub fn start_client_sync(dir: std::path::PathBuf, cancel: Arc<AtomicBool>) {
    thread::spawn(move || {
        while !cancel.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_secs(15));
            let Ok(mut store) = Store::open(&dir) else { continue };
            let Some(pairing) = store.pairing().ok().flatten() else { continue };
            if pairing.role != "client" || pairing.tailscale_addr.is_empty() {
                continue;
            }
            let resolved_addr = match opentern_core::sync::resolve_peer_addr(&pairing.tailscale_addr) {
                Ok(a) => a,
                Err(_) => continue,
            };
            let Ok(stream) = std::net::TcpStream::connect_timeout(&resolved_addr, Duration::from_secs(3)) else {
                continue;
            };
            if let Ok(mut channel) = Channel::new(stream, true) {
                if perform_handshake(&mut channel, "client", &pairing.peer_name, true).is_ok() {
                    let alerts = store.alerts();
                    let alert_jsons: Vec<String> = alerts.into_iter().map(|(_, j)| j).collect();
                    if !alert_jsons.is_empty() {
                        if channel.send(&SyncMessage::PushAlerts { alerts: alert_jsons }).is_ok() {
                            if let Ok(SyncMessage::Ack { status }) = channel.recv() {
                                if status == "ok" {
                                    println!("Opentern Client: successfully pushed alerts to host.");
                                }
                            }
                        }
                    }
                    if channel.send(&SyncMessage::PullRequest { last_revision: 0 }).is_ok() {
                        if let Ok(SyncMessage::SyncResponse { alerts, .. }) = channel.recv() {
                            for json in alerts {
                                if let Ok(a) = serde_json::from_str::<opentern_engine::alerts::Alert>(&json) {
                                    let existing = store.alerts();
                                    let mut found = false;
                                    for (id, ex_json) in existing {
                                        if let Ok(ex_a) = serde_json::from_str::<opentern_engine::alerts::Alert>(&ex_json)
                                            && ex_a.uuid == a.uuid
                                        {
                                            found = true;
                                            if a.revision >= ex_a.revision {
                                                let _ = store.save_alert(id, &json);
                                            }
                                        }
                                    }
                                    if !found {
                                        let _ = store.save_alert(0, &json);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    });
}

fn host_session(store: &mut Store, channel: &mut Channel) {
    if perform_handshake(channel, "host", &opentern_core::handoff::device_name(), false).is_err() {
        println!("Opentern Host: handshake failed with client.");
        return;
    }
    println!("Opentern Host: client successfully authenticated and paired.");
    while let Ok(msg) = channel.recv() {
        match msg {
            SyncMessage::PushAlerts { alerts } => {
                for json in alerts {
                    if let Ok(mut a) = serde_json::from_str::<opentern_engine::alerts::Alert>(&json) {
                        a.revision += 1;
                        let updated_json = serde_json::to_string(&a).unwrap_or_default();
                        let _ = store.save_alert(a.id, &updated_json);
                        println!("Opentern Host: successfully received and synced alert '{}' ({})", a.name, a.uuid);
                    }
                }
                let _ = channel.send(&SyncMessage::Ack { status: "ok".into() });
            }
            SyncMessage::PullRequest { .. } => {
                let all_alerts = store.alerts();
                let alert_jsons: Vec<String> = all_alerts.into_iter().map(|(_, j)| j).collect();
                let logs = store.alert_log(50).into_iter().map(|(_, _, j)| j).collect();
                let _ = channel.send(&SyncMessage::SyncResponse { alerts: alert_jsons, logs });
            }
            SyncMessage::DeleteAlert { uuid, .. } => {
                let alerts = store.alerts();
                for (id, json) in alerts {
                    if let Ok(a) = serde_json::from_str::<opentern_engine::alerts::Alert>(&json)
                        && a.uuid == uuid
                    {
                        let _ = store.delete_alert(id);
                    }
                }
                let _ = channel.send(&SyncMessage::Ack { status: "deleted".into() });
            }
            SyncMessage::SyncCredentials { credentials, settings } => {
                for (k, v) in credentials {
                    let _ = opentern_core::secrets::set(&k, &v);
                }
                for (k, v) in settings {
                    let _ = store.set_value(&k, &v);
                }
                println!("Opentern Host: successfully received and synced alert-runtime credentials into keychain and settings.");
                let _ = channel.send(&SyncMessage::Ack { status: "credentials_synced".into() });
            }
            _ => {}
        }
    }
}
