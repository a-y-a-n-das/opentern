use opentern_core::Store;
use opentern_core::sync::{Channel, PairingConfig, SyncMessage};
use std::net::{TcpListener, TcpStream};
use std::thread;

#[test]
fn test_local_bidirectional_alert_sync_flow() {
    let dir_host = tempfile::tempdir().unwrap();
    let dir_client = tempfile::tempdir().unwrap();

    let mut host_store = Store::open(dir_host.path()).unwrap();
    let mut client_store = Store::open(dir_client.path()).unwrap();

    let secret = b"test-shared-secret-key-32bytes!!!!".to_vec();
    let pairing = PairingConfig {
        role: "host".into(),
        peer_name: "host-pc".into(),
        tailscale_addr: "127.0.0.1".into(),
        secret_key: secret.clone(),
        paired_at: 1000,
        settings_transferred: true,
    };
    host_store.save_pairing(&pairing).unwrap();
    client_store.save_pairing(&PairingConfig {
        role: "client".into(),
        peer_name: "client-pc".into(),
        tailscale_addr: "127.0.0.1".into(),
        secret_key: secret.clone(),
        paired_at: 1000,
        settings_transferred: true,
    }).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let dir_host_path = dir_host.path().to_path_buf();
    let server_secret = secret.clone();
    let server_handle = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut channel = Channel::new(stream, &server_secret, false).unwrap();
        let mut store = Store::open(&dir_host_path).unwrap();
        while let Ok(msg) = channel.recv() {
            match msg {
                SyncMessage::PushAlerts { alerts } => {
                    for json in alerts {
                        let _ = store.save_alert(0, &json);
                    }
                    let _ = channel.send(&SyncMessage::Ack { status: "ok".into() });
                }
                SyncMessage::PullRequest { .. } => {
                    let alerts = store.alerts().into_iter().map(|(_, j)| j).collect();
                    let logs = store.alert_log(10).into_iter().map(|(_, _, j)| j).collect();
                    let _ = channel.send(&SyncMessage::SyncResponse { alerts, logs });
                }
                _ => {}
            }
        }
    });

    let stream = TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();
    let mut client_channel = Channel::new(stream, &secret, true).unwrap();

    let alert_json = "{\"id\":0,\"uuid\":\"test-uuid-123\",\"revision\":1,\"shared\":true,\"name\":\"BTC Alert\",\"symbol\":\"BINANCE:BTCUSDT\",\"tf\":\"1m\",\"condition\":{\"Price\":{\"op\":\"GreaterThan\",\"value\":50000.0}},\"freq\":\"Once\",\"message\":\"BTC > 50k\",\"active\":true}";
    client_channel.send(&SyncMessage::PushAlerts { alerts: vec![alert_json.into()] }).unwrap();
    let resp = client_channel.recv().unwrap();
    match resp {
        SyncMessage::Ack { status } => assert_eq!(status, "ok"),
        _ => panic!("expected ack"),
    }

    client_channel.send(&SyncMessage::PullRequest { last_revision: 0 }).unwrap();
    let sync_resp = client_channel.recv().unwrap();
    match sync_resp {
        SyncMessage::SyncResponse { alerts, .. } => {
            assert_eq!(alerts.len(), 1);
            assert!(alerts[0].contains("test-uuid-123"));
        }
        _ => panic!("expected sync response"),
    }

    drop(client_channel);
    server_handle.join().unwrap();
}
