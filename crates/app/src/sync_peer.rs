//! Background sync server for host and sync client loop.

use opentern_core::Store;
use opentern_core::sync::{Channel, SyncMessage, PORT, is_tailscale_ip};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

pub fn start_host_sync(dir: std::path::PathBuf, cancel: Arc<AtomicBool>) {
    thread::spawn(move || {
        let listener = match TcpListener::bind(("0.0.0.0", PORT)) {
            Ok(l) => l,
            Err(_) => return,
        };
        let _ = listener.set_nonblocking(true);
        while !cancel.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, peer_addr)) => {
                    if !is_tailscale_ip(peer_addr.ip()) {
                        continue;
                    }
                    let dir = dir.clone();
                    thread::spawn(move || {
                        let Ok(mut store) = Store::open(&dir) else { return };
                        let Some(pairing) = store.pairing().ok().flatten() else { return };
                        if pairing.role != "host" {
                            return;
                        }
                        if let Ok(mut channel) = Channel::new(stream, &pairing.secret_key, false) {
                            host_session(&mut store, &mut channel);
                        }
                    });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(100));
                }
                Err(_) => {
                    thread::sleep(Duration::from_millis(500));
                }
            }
        }
    });
}

fn host_session(store: &mut Store, channel: &mut Channel) {
    while let Ok(msg) = channel.recv() {
        match msg {
            SyncMessage::Hello { .. } => {
                let _ = channel.send(&SyncMessage::Ack { status: "welcome".into() });
            }
            SyncMessage::PushAlerts { alerts } => {
                for json in alerts {
                    if let Ok(mut a) = serde_json::from_str::<opentern_engine::alerts::Alert>(&json) {
                        a.revision += 1;
                        let updated_json = serde_json::to_string(&a).unwrap_or_default();
                        let _ = store.save_alert(a.id, &updated_json);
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
                    if let Ok(a) = serde_json::from_str::<opentern_engine::alerts::Alert>(&json) && a.uuid == uuid {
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
                let _ = channel.send(&SyncMessage::Ack { status: "credentials_synced".into() });
            }
            _ => {}
        }
    }
}
