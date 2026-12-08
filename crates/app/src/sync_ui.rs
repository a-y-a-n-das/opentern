//! Alert sync settings view: pairing, host role designation, status, and consent.

use crate::app::App;
use crate::i18n::tr;
use crate::theme::Theme;
use egui::Ui;
use opentern_core::sync::PairingConfig;

pub struct SyncSettings {
    host_addr: String,
    pairing_code: String,
    copy_credentials: bool,
    error: String,
}

impl Default for SyncSettings {
    fn default() -> Self {
        SyncSettings {
            host_addr: String::new(),
            pairing_code: String::new(),
            copy_credentials: true,
            error: String::new(),
        }
    }
}

impl App {
    pub(crate) fn alert_sync_settings(&mut self, ui: &mut Ui, _t: &Theme) {
        let state = self.sync_settings_state.get_or_insert_with(SyncSettings::default);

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
            }
        } else {
            ui.heading(tr("Pair with Host or Become Host"));
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label(tr("Host Tailscale IP / MagicDNS:"));
                ui.text_edit_singleline(&mut state.host_addr);
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(tr("Pairing Code / Secret:"));
                ui.text_edit_singleline(&mut state.pairing_code);
            });
            ui.add_space(4.0);
            ui.checkbox(
                &mut state.copy_credentials,
                tr("Copy alert-runtime credentials (Telegram, API keys) to host with consent"),
            );
            ui.add_space(12.0);

            ui.horizontal(|ui| {
                if ui.button(tr("Designate as Host")).clicked() {
                    let secret = if state.pairing_code.is_empty() {
                        b"default-opentern-secret-key-32bytes!!".to_vec()
                    } else {
                        state.pairing_code.as_bytes().to_vec()
                    };
                    let cfg = PairingConfig {
                        role: "host".into(),
                        peer_name: opentern_core::handoff::device_name(),
                        tailscale_addr: "localhost".into(),
                        secret_key: secret,
                        paired_at: jiff::Timestamp::now().as_millisecond(),
                        settings_transferred: state.copy_credentials,
                    };
                    if let Err(e) = self.store.save_pairing(&cfg) {
                        state.error = e.to_string();
                    } else {
                        state.error.clear();
                    }
                }

                if ui.button(tr("Pair as Client")).clicked() {
                    if state.host_addr.is_empty() {
                        state.error = tr("Enter the host Tailscale address.").to_string();
                    } else {
                        let secret = if state.pairing_code.is_empty() {
                            b"default-opentern-secret-key-32bytes!!".to_vec()
                        } else {
                            state.pairing_code.as_bytes().to_vec()
                        };
                        let cfg = PairingConfig {
                            role: "client".into(),
                            peer_name: opentern_core::handoff::device_name(),
                            tailscale_addr: state.host_addr.clone(),
                            secret_key: secret,
                            paired_at: jiff::Timestamp::now().as_millisecond(),
                            settings_transferred: state.copy_credentials,
                        };
                        if let Err(e) = self.store.save_pairing(&cfg) {
                            state.error = e.to_string();
                        } else {
                            state.error.clear();
                        }
                    }
                }
            });

            if !state.error.is_empty() {
                ui.add_space(8.0);
                ui.colored_label(egui::Color32::RED, &state.error);
            }
        }
    }
}
