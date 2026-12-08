use opentern_core::sync::{Channel, SyncMessage, is_tailscale_ip};
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
use std::thread;

#[test]
fn test_tailscale_ip_detection() {
    assert!(is_tailscale_ip(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
    assert!(is_tailscale_ip(IpAddr::V4(Ipv4Addr::new(100, 64, 1, 2))));
    assert!(is_tailscale_ip(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10))));
    assert!(!is_tailscale_ip(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))));
}

#[test]
fn test_encrypted_sync_channel() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let secret = b"my-shared-pairing-secret-key-32b!".to_vec();

    let secret_server = secret.clone();
    let server_handle = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut channel = Channel::new(stream, &secret_server, false).unwrap();
        let msg = channel.recv().unwrap();
        match msg {
            SyncMessage::Hello { peer_name, .. } => {
                assert_eq!(peer_name, "client-device");
                channel
                    .send(&SyncMessage::Ack {
                        status: "welcome".into(),
                    })
                    .unwrap();
            }
            _ => panic!("unexpected message"),
        }
    });

    let stream = TcpStream::connect(addr).unwrap();
    let mut channel = Channel::new(stream, &secret, true).unwrap();
    channel
        .send(&SyncMessage::Hello {
            role: "client".into(),
            peer_name: "client-device".into(),
            version: 1,
        })
        .unwrap();

    let resp = channel.recv().unwrap();
    match resp {
        SyncMessage::Ack { status } => {
            assert_eq!(status, "welcome");
        }
        _ => panic!("unexpected response"),
    }

    server_handle.join().unwrap();
}
