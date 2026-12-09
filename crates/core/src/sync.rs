//! Bidirectional alert sync, pairing, and secure transport over Tailscale.

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

pub const PORT: u16 = 47812;
const MAX_FRAME: usize = 1024 * 1024; // 1 MB max message
const TRANSPORT_KEY: &[u8] = b"opentern-tailscale-transport-key!!";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PairingConfig {
    pub role: String, // "host" or "client"
    pub peer_name: String,
    pub tailscale_addr: String,
    pub paired_at: i64,
    pub settings_transferred: bool,
    pub approved: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TailscalePeer {
    pub hostname: String,
    pub ip: String,
    pub online: bool,
}

pub fn discover_tailscale_peers() -> Vec<TailscalePeer> {
    let output = std::process::Command::new("tailscale")
        .arg("status")
        .arg("--json")
        .output();
    let Ok(out) = output else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return Vec::new();
    };
    let mut peers = Vec::new();
    if let Some(peer_map) = val.get("Peer").and_then(|p| p.as_object()) {
        for (_, p) in peer_map {
            let hostname = p.get("HostName").and_then(|h| h.as_str()).unwrap_or("Unknown").to_string();
            let online = p.get("Online").and_then(|o| o.as_bool()).unwrap_or(false);
            let ips = p.get("TailscaleIPs").and_then(|i| i.as_array());
            if let Some(ip_arr) = ips {
                if let Some(ip_val) = ip_arr.first().and_then(|v| v.as_str()) {
                    peers.push(TailscalePeer {
                        hostname,
                        ip: ip_val.to_string(),
                        online,
                    });
                }
            }
        }
    }
    peers
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum SyncMessage {
    Hello {
        role: String,
        peer_name: String,
        version: u32,
    },
    Ping,
    Pong,
    PushAlerts {
        alerts: Vec<String>,
    }, // serialized alert JSONs
    DeleteAlert {
        uuid: String,
        revision: u64,
    },
    PullRequest {
        last_revision: u64,
    },
    SyncResponse {
        alerts: Vec<String>,
        logs: Vec<String>,
    },
    AlertFire {
        fire: String,
    },
    SyncCredentials {
        credentials: HashMap<String, String>,
        settings: HashMap<String, String>,
    },
    Ack {
        status: String,
    },
}

pub fn is_tailscale_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let [x, y, ..] = a.octets();
            a.is_loopback() || (x == 100 && (64..128).contains(&y)) || a.is_private()
        }
        IpAddr::V6(a) => a.is_loopback() || a.segments()[0] & 0xff00 == 0xfd00,
    }
}

pub fn resolve_peer_addr(addr_str: &str) -> std::io::Result<SocketAddr> {
    let target = if addr_str.contains(':') {
        addr_str.to_string()
    } else {
        format!("{}:{}", addr_str, PORT)
    };
    let resolved = target
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "could not resolve peer address"))?;
    if !is_tailscale_ip(resolved.ip()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "address is not on the Tailscale network",
        ));
    }
    Ok(resolved)
}

fn subkey(key: &[u8], label: &[u8]) -> ChaCha20Poly1305 {
    let mut h = Sha256::new();
    h.update(b"opentern-sync ");
    h.update(label);
    h.update(key);
    let digest = h.finalize();
    ChaCha20Poly1305::new(Key::from_slice(&digest))
}

pub struct Channel {
    stream: TcpStream,
    encryptor: ChaCha20Poly1305,
    decryptor: ChaCha20Poly1305,
    tx_counter: u64,
    rx_counter: u64,
}

impl Channel {
    pub fn new(stream: TcpStream, is_initiator: bool) -> std::io::Result<Channel> {
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        let (enc_label, dec_label) = if is_initiator {
            (b"client-to-host", b"host-to-client")
        } else {
            (b"host-to-client", b"client-to-host")
        };
        Ok(Channel {
            stream,
            encryptor: subkey(TRANSPORT_KEY, enc_label),
            decryptor: subkey(TRANSPORT_KEY, dec_label),
            tx_counter: 0,
            rx_counter: 0,
        })
    }

    pub fn send(&mut self, msg: &SyncMessage) -> std::io::Result<()> {
        let json = serde_json::to_string(msg).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let plain = json.as_bytes();
        let mut nonce_bytes = [0u8; 12];
        nonce_bytes[4..].copy_from_slice(&self.tx_counter.to_be_bytes());
        self.tx_counter += 1;
        let nonce = Nonce::from_slice(&nonce_bytes);
        let sealed = self
            .encryptor
            .encrypt(nonce, plain)
            .map_err(|_e| std::io::Error::other("encryption failed"))?;

        let mut buf = Vec::with_capacity(4 + sealed.len());
        buf.extend_from_slice(&(sealed.len() as u32).to_be_bytes());
        buf.extend_from_slice(&sealed);
        use std::io::Write;
        self.stream.write_all(&buf)
    }

    pub fn recv(&mut self) -> std::io::Result<SyncMessage> {
        use std::io::Read;
        let mut len_buf = [0u8; 4];
        self.stream.read_exact(&mut len_buf)?;
        let len = u32::from_be_bytes(len_buf) as usize;
        if len > MAX_FRAME {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "message too large",
            ));
        }
        let mut sealed = vec![0u8; len];
        self.stream.read_exact(&mut sealed)?;

        let mut nonce_bytes = [0u8; 12];
        nonce_bytes[4..].copy_from_slice(&self.rx_counter.to_be_bytes());
        self.rx_counter += 1;
        let nonce = Nonce::from_slice(&nonce_bytes);
        let plain = self
            .decryptor
            .decrypt(nonce, sealed.as_ref())
            .map_err(|_e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, "decryption failed"))?;

        serde_json::from_slice(&plain).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }
}

pub fn perform_handshake(
    channel: &mut Channel,
    role: &str,
    peer_name: &str,
    is_initiator: bool,
) -> std::io::Result<()> {
    if is_initiator {
        channel.send(&SyncMessage::Hello {
            role: role.into(),
            peer_name: peer_name.into(),
            version: 1,
        })?;
        let resp = match channel.recv() {
            Ok(r) => r,
            Err(e) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("handshake connection failed: {e}"),
                ));
            }
        };
        match resp {
            SyncMessage::Hello { version, .. } if version == 1 => {
                channel.send(&SyncMessage::Ack { status: "ok".into() })?;
                Ok(())
            }
            SyncMessage::Hello { version, .. } => {
                Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("incompatible protocol version {version}")))
            }
            _ => Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "unexpected handshake response")),
        }
    } else {
        let msg = match channel.recv() {
            Ok(m) => m,
            Err(e) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("handshake receive failed: {e}"),
                ));
            }
        };
        match msg {
            SyncMessage::Hello { version, .. } if version == 1 => {
                channel.send(&SyncMessage::Hello {
                    role: role.into(),
                    peer_name: peer_name.into(),
                    version: 1,
                })?;
                let ack = channel.recv()?;
                match ack {
                    SyncMessage::Ack { status } if status == "ok" => Ok(()),
                    _ => Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "handshake ack failed")),
                }
            }
            SyncMessage::Hello { version, .. } => {
                let _ = channel.send(&SyncMessage::Ack { status: "incompatible".into() });
                Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("incompatible protocol version {version}")))
            }
            _ => {
                let _ = channel.send(&SyncMessage::Ack { status: "incompatible".into() });
                Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "unexpected hello message"))
            }
        }
    }
}
