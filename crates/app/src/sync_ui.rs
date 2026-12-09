//! Alert sync settings view: Tailscale peer discovery and connection status over Tailscale.

use crate::app::App;
use crate::i18n::tr;
use crate::theme::Theme;
use egui::Ui;
use opentern_core::Store;
use opentern_core::sync::{Channel, PairingConfig, SyncMessage, discover_tailscale_peers, perform_handshake, resolve_peer_addr};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum PairingStatus {
    Idle,
    Connecting,
    Success,
    Failed(String),
}

pub struct SyncSettings {
    host_addr: String,
    copy_credentials: bool,
    status: PairingStatus,
    rx: Option<std::sync::mpsc::Receiver<PairingStatus>>,
    last_ping: Option<u128>,
    last_ping_check: Option<Instant>,
    ping_rx: Option<std::sync::mpsc::Receiver<u128>>,
}

impl Default for SyncSettings {
    fn default() -> Self {
        SyncSettings {
            host_addr: String::new(),
            copy_credentials: true,
            status: PairingStatus::Idle,
            rx: None,
            last_ping: None,
            last_ping_check: None,
            ping_rx: None,
        }
    }
}

impl App {
    pub(crate) fn restart_sync_worker(&mut self) {
        if let Some(cancel) = self.sync_cancel.take() {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Ok(Some(pairing)) = self.store.pairing() {
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.sync_cancel = Some(cancel.clone());
            if pairing.role == "host" {
                crate::sync_peer::start_host_sync(self.store.dir().to_path_buf(), cancel);
            } else if pairing.role == "client" {
                crate::sync_peer::start_client_sync(self.store.dir().to_path_buf(), cancel);
            }
        }
    }

    pub(crate) fn alert_sync_settings(&mut self, ui: &mut Ui, _t: &Theme) {
        let mut do_restart = false;
        let state = self.sync_settings_state.get_or_insert_with(SyncSettings::default);

        {
            if let Some(rx) = &state.rx {
                if let Ok(status) = rx.try_recv() {
                    state.status = status;
                    state.rx = None;
                    if matches!(state.status, PairingStatus::Success) {
                        do_restart = true;
                    }
                }
            }
            if let Some(ping_rx) = &state.ping_rx {
                if let Ok(ms) = ping_rx.try_recv() {
                    state.last_ping = Some(ms);
                    state.ping_rx = None;
                }
            }
        }

        let pairing = self.store.pairing().ok().flatten();
        if let Some(cfg) = &pairing {
            let should_ping = state.ping_rx.is_none() && state.last_ping_check.map_or(true, |i| i.elapsed() > Duration::from_secs(5));
            if should_ping {
                state.last_ping_check = Some(Instant::now());
                let addr = cfg.tailscale_addr.clone();
                let (ptx, prx) = channel();
                state.ping_rx = Some(prx);
                std::thread::spawn(move || {
                    let start = Instant::now();
                    if let Ok(res) = resolve_peer_addr(&addr)
                        && std::net::TcpStream::connect_timeout(&res, Duration::from_secs(1)).is_ok()
                    {
                        let _ = ptx.send(start.elapsed().as_millis());
                    }
                });
            }
        }

        ui.vertical(|ui| {
            ui.label(tr("Bidirectional alert synchronization over Tailscale. Connect using the host's Tailscale IP or MagicDNS name."));
            ui.add_space(16.0);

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
                    ui.label(tr("Status:"));
                    ui.colored_label(egui::Color32::GREEN, tr("Connected"));
                });
                ui.horizontal(|ui| {
                    ui.label(tr("Ping:"));
                    if let Some(ms) = state.last_ping {
                        ui.label(format!("{ms} ms"));
                    } else {
                        ui.label(tr("Measuring..."));
                    }
                });
                ui.add_space(8.0);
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

                ui.heading(tr("Pair with Host or Become Host"));
                ui.add_space(8.0);

                let discovered = discover_tailscale_peers();
                if !discovered.is_empty() {
                    ui.label(tr("Discovered Tailscale Peers:"));
                    ui.add_space(4.0);
                    for peer in discovered {
                        ui.horizontal(|ui| {
                            let label = format!("{} ({}) — {}", peer.hostname, peer.ip, if peer.online { "Online" } else { "Offline" });
                            if ui.button(label).clicked() {
                                state.host_addr = peer.ip.clone();
                            }
                        });
                    }
                    ui.add_space(12.0);
                }

                ui.vertical(|ui| {
                    ui.label(tr("Host Tailscale IP / MagicDNS:"));
                    ui.add_space(2.0);
                    ui.text_edit_singleline(&mut state.host_addr);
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

                if clicked_designate {
                    let cfg = PairingConfig {
                        role: "host".into(),
                        peer_name: opentern_core::handoff::device_name(),
                        tailscale_addr: "0.0.0.0".into(),
                        paired_at: jiff::Timestamp::now().as_millisecond(),
                        settings_transferred: state.copy_credentials,
                        approved: true,
                    };
                    if let Err(e) = self.store.save_pairing(&cfg) {
                        state.status = PairingStatus::Failed(e.to_string());
                    } else {
                        state.status = PairingStatus::Success;
                        do_restart = true;
                    }
                }

                if clicked_pair {
                    let host_addr = state.host_addr.trim().to_string();
                    if host_addr.is_empty() {
                        state.status = PairingStatus::Failed(tr("Enter host address.").into());
                    } else {
                        state.status = PairingStatus::Connecting;
                        let copy_creds = state.copy_credentials;
                        let dir = self.store.dir().to_path_buf();
                        let (tx, rx) = channel();
                        state.rx = Some(rx);

                        std::thread::spawn(move || {
                            match resolve_peer_addr(&host_addr) {
                                Ok(resolved) => {
                                    match std::net::TcpStream::connect_timeout(&resolved, Duration::from_secs(3)) {
                                        Ok(stream) => {
                                            match Channel::new(stream, true) {
                                                Ok(mut chan) => {
                                                    match perform_handshake(&mut chan, "client", &opentern_core::handoff::device_name(), true) {
                                                        Ok(()) => {
                                                            if let Ok(mut store) = Store::open(&dir) {
                                                                let host_addr_clone = host_addr.clone();
                                                                let cfg = PairingConfig {
                                                                    role: "client".into(),
                                                                    peer_name: host_addr_clone.clone(),
                                                                    tailscale_addr: host_addr,
                                                                    paired_at: jiff::Timestamp::now().as_millisecond(),
                                                                    settings_transferred: copy_creds,
                                                                    approved: true,
                                                                };
                                                                let _ = store.save_pairing(&cfg);

                                                                if copy_creds {
                                                                    let mut creds = std::collections::HashMap::new();
                                                                    if let Some(token) = opentern_core::secrets::get(crate::alerts::TELEGRAM_TOKEN) {
                                                                        creds.insert(crate::alerts::TELEGRAM_TOKEN.to_string(), token);
                                                                    }
                                                                    if let Some(pw) = opentern_core::secrets::get(crate::alerts::EMAIL_PASSWORD) {
                                                                        creds.insert(crate::alerts::EMAIL_PASSWORD.to_string(), pw);
                                                                    }
                                                                    let mut settings = std::collections::HashMap::new();
                                                                    if let Some(chat) = store.value(crate::alerts::TELEGRAM_CHAT) {
                                                                        settings.insert(crate::alerts::TELEGRAM_CHAT.to_string(), chat);
                                                                    }
                                                                    if let Some(to) = store.value(crate::alerts::EMAIL_TO) {
                                                                        settings.insert(crate::alerts::EMAIL_TO.to_string(), to);
                                                                    }
                                                                    if let Ok(res_addr) = resolve_peer_addr(&host_addr_clone)
                                                                        && let Ok(strm) = std::net::TcpStream::connect_timeout(&res_addr, Duration::from_secs(2))
                                                                        && let Ok(mut c) = Channel::new(strm, true)
                                                                    {
                                                                        if perform_handshake(&mut c, "client", &host_addr_clone, true).is_ok() {
                                                                            let _ = c.send(&SyncMessage::SyncCredentials { credentials: creds, settings });
                                                                            let _ = c.recv();
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                            let _ = tx.send(PairingStatus::Success);
                                                        }
                                                        Err(e) => {
                                                            let _ = tx.send(PairingStatus::Failed(e.to_string()));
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
                        ui.label(tr("Connecting securely over Tailscale..."));
                    }
                    PairingStatus::Success => {
                        ui.add_space(8.0);
                        ui.colored_label(egui::Color32::GREEN, tr("Successfully connected!"));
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
