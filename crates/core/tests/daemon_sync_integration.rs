use opentern_core::Store;
use opentern_core::sync::{Channel, PairingConfig, SyncMessage, PORT};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

#[test]
fn test_headless_host_and_client_sync_lifecycle() {
    let host_dir = tempfile::tempdir().unwrap();
    let client_dir = tempfile::tempdir().unwrap();

    let secret = b"secure-test-pairing-secret-32b!!".to_vec();

    let mut host_store = Store::open(host_dir.path()).unwrap();
    host_store.save_pairing(&PairingConfig {
        role: "host".into(),
        peer_name: "host-server".into(),
        tailscale_addr: "0.0.0.0".into(),
        secret_key: secret.clone(),
        paired_at: 1000,
        settings_transferred: true,
    }).unwrap();

    let mut client_store = Store::open(client_dir.path()).unwrap();
    client_store.save_pairing(&PairingConfig {
        role: "client".into(),
        peer_name: "client-desktop".into(),
        tailscale_addr: "127.0.0.1".into(),
        secret_key: secret.clone(),
        paired_at: 1000,
        settings_transferred: true,
    }).unwrap();

    let listener = TcpListener::bind(("127.0.0.1", PORT)).unwrap();

    let host_path = host_dir.path().to_path_buf();
    let host_secret = secret.clone();
    let host_handle = thread::spawn(move || {
        for stream_res in listener.incoming().take(1) {
            if let Ok(stream) = stream_res {
                let mut store = Store::open(&host_path).unwrap();
                let mut channel = Channel::new(stream, &host_secret, false).unwrap();
                if let Ok(SyncMessage::PushAlerts { alerts }) = channel.recv() {
                    for json in alerts {
                        let _ = store.save_alert(0, &json);
                    }
                    let _ = channel.send(&SyncMessage::Ack { status: "ok".into() });
                }
            }
        }
    });

    thread::sleep(Duration::from_millis(100));
    let stream = TcpStream::connect(("127.0.0.1", PORT)).unwrap();
    let mut client_channel = Channel::new(stream, &secret, true).unwrap();

    let alert_json = "{\"id\":0,\"uuid\":\"daemon-test-uuid-1\",\"revision\":1,\"shared\":true,\"name\":\"Host Test Alert\",\"symbol\":\"BINANCE:BTCUSDT\",\"tf\":\"1m\",\"condition\":{\"Price\":{\"op\":\"GreaterThan\",\"value\":60000.0}},\"freq\":\"Once\",\"message\":\"BTC > 60k\",\"active\":true}";
    client_channel.send(&SyncMessage::PushAlerts { alerts: vec![alert_json.into()] }).unwrap();
    let resp = client_channel.recv().unwrap();
    match resp {
        SyncMessage::Ack { status } => assert_eq!(status, "ok"),
        _ => panic!("expected ack"),
    }

    host_handle.join().unwrap();

    let host_final_store = Store::open(host_dir.path()).unwrap();
    let alerts = host_final_store.alerts();
    assert_eq!(alerts.len(), 1);
    assert!(alerts[0].1.contains("daemon-test-uuid-1"));
}
