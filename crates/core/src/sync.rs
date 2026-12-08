//! Bidirectional alert sync, pairing, and secure transport over Tailscale.

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::{IpAddr, TcpStream};
use std::time::Duration;

pub const PORT: u16 = 47812;
const MAX_FRAME: usize = 1024 * 1024; // 1 MB max message

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PairingConfig {
    pub role: String, // "host" or "client"
    pub peer_name: String,
    pub tailscale_addr: String,
    pub secret_key: Vec<u8>,
    pub paired_at: i64,
    pub settings_transferred: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum SyncMessage {
    Hello {
        role: String,
        peer_name: String,
        version: u32,
    },
    Auth {
        proof: Vec<u8>,
    },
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
    pub fn new(stream: TcpStream, key: &[u8], is_initiator: bool) -> std::io::Result<Channel> {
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
            encryptor: subkey(key, enc_label),
            decryptor: subkey(key, dec_label),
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
            .map_err(|e| std::io::Error::other(e.to_string()))?;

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
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e.to_string()))?;

        serde_json::from_slice(&plain).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }
}
