mod auth;
mod devices;

use super::*;
use crate::{
    management::{Failure, Response},
    storage::Store,
    xiaomi::auth::tests::login_peer::{Failure as PeerFailure, make_peers},
};

fn run(task: impl Future<Output = ()>) {
    future::block_on(future::or(task, async {
        Timer::after(Duration::from_secs(8)).await;
        panic!("test timed out")
    }));
}

#[test]
fn mismatch_closes_without_sending_a_request() {
    let dir = tempfile::tempdir().unwrap();
    let socket = Async::new(SocketAddress::new(dir.path()).unwrap().bind().unwrap()).unwrap();
    run(async {
        future::zip(
            async {
                assert!(matches!(
                    Client::connect(dir.path()).await,
                    Err(ConnectError::Protocol)
                ));
            },
            async {
                let (mut peer, _) = socket.accept().await.unwrap();
                peer.write_all(b"migate/3\n").await.unwrap();
                assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
            },
        )
        .await;
    });
}

#[test]
fn socket_is_private_and_cleanup_preserves_replacements() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("d".repeat(120));
    assert!(matches!(
        future::block_on(Client::connect(&path)),
        Err(ConnectError::NotRunning)
    ));
    assert!(!path.exists());
    let lock = InstanceLock::acquire(&path).unwrap();
    let socket = path.join(SOCKET_FILE_NAME);
    drop(SocketAddress::new(&path).unwrap().bind().unwrap());
    let listener = Listener::bind(&lock).unwrap();
    assert_eq!(fs::metadata(&socket).unwrap().mode() & 0o777, 0o600);
    let _client = SocketAddress::new(&path).unwrap().connect().unwrap();
    assert!(InstanceLock::try_acquire(&path).unwrap().is_none());
    fs::remove_file(&socket).unwrap();
    let _new = SocketAddress::new(&path).unwrap().bind().unwrap();
    drop(listener);
    SocketAddress::new(&path).unwrap().connect().unwrap();
    fs::remove_file(&socket).unwrap();
    fs::write(&socket, b"occupied").unwrap();
    assert!(Listener::bind(&lock).is_err());
    assert!(matches!(
        future::block_on(Client::connect(&path)),
        Err(ConnectError::Inaccessible(error)) if error.kind() == ErrorKind::AlreadyExists
    ));
    assert_eq!(fs::read(socket).unwrap(), b"occupied");
}

#[test]
fn classify_failures_by_submission_and_discard_unfinished_connection() {
    let dir = tempfile::tempdir().unwrap();
    let server = Async::new(SocketAddress::new(dir.path()).unwrap().bind().unwrap()).unwrap();
    run(async {
        future::zip(
            async {
                let mut client = Client::connect(dir.path()).await.unwrap();
                let oversized = Request::Show {
                    device: "x".repeat(REQUEST_LIMIT as usize),
                    verbose: false,
                };
                assert!(matches!(
                    client.execute(&oversized, async |_| panic!()).await,
                    Err(ClientError::BeforeSubmission(error)) if error.kind() == ErrorKind::InvalidInput
                ));
                assert!(!client.submitted() && client.connected());
                assert!(matches!(
                    client
                        .execute(&Request::OpenPairing, async |_| panic!())
                        .await,
                    Err(ClientError::Unknown(error)) if error.kind() == ErrorKind::UnexpectedEof
                ));
                assert!(client.submitted() && !client.connected());
            },
            async {
                let (mut peer, _) = server.accept().await.unwrap();
                peer.write_all(b"migate/2\n").await.unwrap();
                assert_eq!(
                    read_frame::<Request>(&mut BufReader::new(peer), REQUEST_LIMIT)
                        .await
                        .unwrap(),
                    Some(Request::OpenPairing)
                );
            },
        )
        .await;
    });
}
