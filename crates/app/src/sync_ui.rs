//! Alert sync settings view: pairing, host role designation, status, and consent.

use crate::app::App;
use crate::i18n::tr;
use crate::theme::Theme;
use egui::Ui;
use opentern_core::Store;
use opentern_core::sync::{Channel, PairingConfig, perform_handshake, resolve_peer_addr};
use std::sync::mpsc::channel;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub enum PairingStatus {
    Idle,
    Connecting,
    Success,
    Failed(String),
}

pub struct SyncSettings {
    host_addr: String,
    pairing_code: String,
    copy_credentials: bool,
    status: PairingStatus,
    rx: Option<std::sync::mpsc::Receiver<PairingStatus>>,
}

impl Default for SyncSettings {
    fn default() -> Self {
        SyncSettings {
            host_addr: String::new(),
            pairing_code: String::new(),
            copy_credentials: true,
            status: PairingStatus::Idle,
            rx: None,
        }
    }
}

impl App {
    pub(crate) fn restart_sync_worker(&mut self) {
        if let Ok(Some(pairing)) = self.store.pairing() {
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            if pairing.role == "host" {
                crate::sync_peer::start_host_sync(self.store.dir().to_path_buf(), cancel);
            } else if pairing.role == "client" {
                crate::sync_peer::start_client_sync(self.store.dir().to_path_buf(), cancel);
            }
        }
    }

    pub(crate) fn alert_sync_settings(&mut self, ui: &mut Ui, _t: &Theme) {
        let mut do_restart = false;

        {
            let state = self.sync_settings_state.get_or_insert_with(SyncSettings::default);
            if let Some(rx) = &state.rx {
                if let Ok(status) = rx.try_recv() {
                    state.status = status;
                    state.rx = None;
                    if matches!(state.status, PairingStatus::Success) {
                        do_restart = true;
                    }
                }
            }
        }

        ui.vertical(|ui| {
            ui.label(tr("Bidirectional alert synchronization over Tailscale. The designated host evaluates shared alerts in the background and sends notifications once. Both installations stay in sync automatically."));
            ui.add_space(16.0);

            let pairing = self.store.pairing().ok().flatten();

            if let Some(cfg) = &pairing {
                ui.horizontal(|ui| {
                    ui.label(tr("Role:"));
                    ui.strong(if cfg.role == "host" {
                        tr("Always-On Host")
                    } else {
                        tr("Client")
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(tr("Peer:"));
                    ui.label(&cfg.peer_name);
                });
                ui.horizontal(|ui| {
                    ui.label(tr("Tailscale Address:"));
                    ui.label(&cfg.tailscale_addr);
                });
                ui.add_space(16.0);

                if ui.button(tr("Unpair / Revoke Peer")).clicked() {
                    let _ = self.store.clear_pairing();
                    do_restart = true;
                }
            } else {
                let mut clicked_designate = false;
                let mut clicked_pair = false;

                {
                    let state = self.sync_settings_state.as_mut().unwrap();
                    ui.heading(tr("Pair with Host or Become Host"));
                    ui.add_space(8.0);

                    ui.vertical(|ui| {
                        ui.label(tr("Host Tailscale IP / MagicDNS:"));
                        ui.add_space(2.0);
                        ui.text_edit_singleline(&mut state.host_addr);
                    });
                    ui.add_space(8.0);

                    ui.vertical(|ui| {
                        ui.label(tr("Pairing Code / Secret:"));
                        ui.add_space(2.0);
                        ui.text_edit_singleline(&mut state.pairing_code);
                    });
                    ui.add_space(8.0);

                    ui.checkbox(
                        &mut state.copy_credentials,
                        tr("Copy alert-runtime credentials (Telegram, API keys) to host with consent"),
                    );
                    ui.add_space(12.0);

                    ui.horizontal(|ui| {
                        if ui.button(tr("Designate as Host")).clicked() {
                            clicked_designate = true;
                        }
                        let connecting = matches!(state.status, PairingStatus::Connecting);
                        if ui.add_enabled(!connecting, egui::Button::new(tr("Pair as Client"))).clicked() {
                            clicked_pair = true;
                        }
                    });
                }

                let state = self.sync_settings_state.as_mut().unwrap();
                if clicked_designate {
                    if state.pairing_code.is_empty() {
                        state.status = PairingStatus::Failed(tr("Pairing code cannot be empty.").into());
                    } else {
                        let cfg = PairingConfig {
                            role: "host".into(),
                            peer_name: opentern_core::handoff::device_name(),
                            tailscale_addr: "0.0.0.0".into(),
                            secret_key: state.pairing_code.as_bytes().to_vec(),
                            paired_at: jiff::Timestamp::now().as_millisecond(),
                            settings_transferred: state.copy_credentials,
                        };
                        if let Err(e) = self.store.save_pairing(&cfg) {
                            state.status = PairingStatus::Failed(e.to_string());
                        } else {
                            state.status = PairingStatus::Success;
                            do_restart = true;
                        }
                    }
                }

                if clicked_pair {
                    if state.host_addr.is_empty() || state.pairing_code.is_empty() {
                        state.status = PairingStatus::Failed(tr("Enter host address and pairing code.").into());
                    } else {
                        state.status = PairingStatus::Connecting;
                        let host_addr = state.host_addr.clone();
                        let secret_key = state.pairing_code.as_bytes().to_vec();
                        let copy_creds = state.copy_credentials;
                        let dir = self.store.dir().to_path_buf();
                        let (tx, rx) = channel();
                        state.rx = Some(rx);

                        std::thread::spawn(move || {
                            match resolve_peer_addr(&host_addr) {
                                Ok(resolved) => {
                                    match std::net::TcpStream::connect_timeout(&resolved, Duration::from_secs(3)) {
                                        Ok(stream) => {
                                            match Channel::new(stream, &secret_key, true) {
                                                Ok(mut chan) => {
                                                    match perform_handshake(&mut chan, "client", &opentern_core::handoff::device_name(), &secret_key, true) {
                                                        Ok(true) => {
                                                            if let Ok(mut store) = Store::open(&dir) {
                                                                let cfg = PairingConfig {
                                                                    role: "client".into(),
                                                                    peer_name: host_addr.clone(),
                                                                    tailscale_addr: host_addr,
                                                                    secret_key,
                                                                    paired_at: jiff::Timestamp::now().as_millisecond(),
                                                                    settings_transferred: copy_creds,
                                                                };
                                                                let _ = store.save_pairing(&cfg);
                                                            }
                                                            let _ = tx.send(PairingStatus::Success);
                                                        }
                                                        _ => {
                                                            let _ = tx.send(PairingStatus::Failed(tr("Authentication failed or incompatible version.").into()));
                                                        }
                                                    }
                                                }
                                                Err(e) => {
                                                    let _ = tx.send(PairingStatus::Failed(e.to_string()));
                                                }
                                            }
                                        }
                                        Err(e) => {
                                            let _ = tx.send(PairingStatus::Failed(format!("Connection timeout: {e}")));
                                        }
                                    }
                                }
                                Err(e) => {
                                    let _ = tx.send(PairingStatus::Failed(format!("Invalid Tailscale address: {e}")));
                                }
                            }
                        });
                    }
                }

                match &state.status {
                    PairingStatus::Connecting => {
                        ui.add_space(8.0);
                        ui.label(tr("Connecting and authenticating securely..."));
                    }
                    PairingStatus::Success => {
                        ui.add_space(8.0);
                        ui.colored_label(egui::Color32::GREEN, tr("Successfully paired and authenticated!"));
                    }
                    PairingStatus::Failed(err) => {
                        ui.add_space(8.0);
                        ui.colored_label(egui::Color32::RED, err);
                    }
                    PairingStatus::Idle => {}
                }
            }
        });

        if do_restart {
            self.restart_sync_worker();
        }
    }
}
