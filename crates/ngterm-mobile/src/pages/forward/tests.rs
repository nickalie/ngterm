use std::sync::atomic::{AtomicU16, Ordering};

use tokio::task::LocalSet;

use super::*;
use crate::transport::fake::FakeTransport;
use crate::transport::{ChannelInput, ChannelPeer, Transport};

fn request(cookie: &str) -> String {
    format!("GET /a HTTP/1.1\r\nHost: localhost\r\n{cookie}\r\nbody")
}

#[test]
fn only_a_request_with_the_pages_own_cookie_passes() {
    let passes = |lines: &str| carries(request(lines).as_bytes(), "s3cret");
    assert!(passes("Cookie: ngterm-page=s3cret\r\n"));
    assert!(passes("cookie: a=b; ngterm-page=s3cret; c=d\r\n"));
    assert!(passes("Cookie: a=b\r\nCookie: ngterm-page=s3cret\r\n"));
    for refused in [
        "",
        "Cookie: ngterm-page=s3cre\r\n",
        "Cookie: ngterm-page=s3cretx\r\n",
        "Cookie: ngterm-page=\r\n",
        "Cookie: other=s3cret\r\n",
        "X-Cookie: ngterm-page=s3cret\r\n",
        "\r\nCookie: ngterm-page=s3cret\r\n",
    ] {
        assert!(!passes(refused), "{refused:?}");
    }
    assert!(
        !carries(b"Cookie: ngterm-page=s3cret\r\n\r\n", "s3cret"),
        "the request line"
    );
}

#[test]
fn a_target_is_the_pages_own_host_and_port() {
    for (address, host, port) in [
        ("http://localhost:3000/a?b", "localhost", 3000),
        ("http://127.0.0.1/", "127.0.0.1", 80),
        ("http://[::1]:8080/", "::1", 8080),
    ] {
        assert_eq!(target(address), Ok((host.to_owned(), port)));
    }
    assert_eq!(target("https://localhost:3000/"), Err(HTTPS.to_owned()));
    assert!(target("not an address").is_err());
}

struct Served {
    transport: FakeTransport,
    forward: Forward,
}

impl Served {
    async fn start() -> Self {
        Self::start_at("127.0.0.1").await
    }

    /// A page at `host`, on a port that no other test here takes.
    async fn start_at(host: &str) -> Self {
        static PORT: AtomicU16 = AtomicU16::new(4000);
        Self::start_on(host, PORT.fetch_add(1, Ordering::Relaxed)).await
    }

    async fn start_on(host: &str, port: u16) -> Self {
        let address = &format!("http://{host}:{port}/");
        let transport = FakeTransport::new();
        let machine = crate::api::Machine {
            id: "m1".to_owned(),
            label: String::new(),
            host: "box".to_owned(),
            port: 22,
            user: "nick".to_owned(),
            key_id: "key".to_owned(),
            connect_timeout_secs: None,
        };
        let connection = Rc::new(transport.connect(&machine).await.unwrap());
        let forward = open(connection, address).await.unwrap();
        Self { transport, forward }
    }

    async fn visit(&self, head: &str) -> TcpStream {
        let address = ("127.0.0.1", self.forward.plan.local_port);
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(head.as_bytes()).await.unwrap();
        stream
    }

    fn own(&self) -> String {
        let cookie = self.forward.cookie();
        request(&format!("Cookie: {}={}\r\n", cookie.name, cookie.value))
    }

    async fn far(&self) -> ChannelPeer {
        for _ in 0..500 {
            if let Some(peer) = self.transport.take_forwarded().pop() {
                return peer;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no forward opened")
    }
}

async fn read_all(mut stream: TcpStream) -> Vec<u8> {
    let mut read = Vec::new();
    let _ = stream.read_to_end(&mut read).await;
    read
}

async fn input(peer: &mut ChannelPeer) -> ChannelInput {
    tokio::time::timeout(Duration::from_secs(5), peer.input())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn the_page_and_its_server_talk_both_ways() {
    let test = async {
        let served = Served::start().await;
        let mut stream = served.visit(&served.own()).await;
        let mut far = served.far().await;
        assert_eq!(input(&mut far).await, ChannelInput::Data(served.own().into_bytes()));
        assert!(far.data(b"one".to_vec()).await);
        let mut read = [0; 3];
        stream.read_exact(&mut read).await.unwrap();
        assert_eq!(&read, b"one");
        // a web socket goes on with no head of its own
        stream.write_all(b"\x81\x02hi").await.unwrap();
        assert_eq!(input(&mut far).await, ChannelInput::Data(b"\x81\x02hi".to_vec()));
        stream.shutdown().await.unwrap();
        assert_eq!(input(&mut far).await, ChannelInput::Eof);
        assert!(far.data(b"two".to_vec()).await);
        far.end(crate::transport::ChannelEnd::Lost("gone".to_owned())).await;
        assert_eq!(read_all(stream).await, b"two");
    };
    LocalSet::new().run_until(test).await;
}

#[tokio::test]
async fn another_apps_connection_reaches_nothing() {
    let test = async {
        let served = Served::start().await;
        let answer = read_all(served.visit(&request("Cookie: ngterm-page=guess\r\n")).await).await;
        assert_eq!(answer, REFUSED);
        let endless = "x".repeat(MAX_HEAD + 2);
        assert!(read_all(served.visit(&endless).await).await.is_empty());
        let mut half = served.visit("GET / HTTP/1.1\r\n").await;
        half.shutdown().await.unwrap();
        assert!(read_all(half).await.is_empty());
        assert!(served.transport.forwards().is_empty());
    };
    LocalSet::new().run_until(test).await;
}

#[tokio::test]
async fn two_pages_do_not_take_each_others_cookie() {
    let test = async {
        let one = Served::start().await;
        let two = Served::start_on("127.0.0.1", one.forward.plan.target_port).await;
        assert_ne!(one.forward.plan.local_port, two.forward.plan.local_port);
        assert_eq!(read_all(two.visit(&one.own()).await).await, REFUSED);
    };
    LocalSet::new().run_until(test).await;
}

#[tokio::test]
async fn a_forward_ends_with_its_page() {
    let test = async {
        let served = Served::start().await;
        let stream = served.visit(&served.own()).await;
        let mut far = served.far().await;
        input(&mut far).await;
        let port = served.forward.plan.local_port;
        drop(served.forward);
        assert!(read_all(stream).await.is_empty());
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    };
    LocalSet::new().run_until(test).await;
}

#[test]
fn a_printed_forward_shows_no_secret() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    LocalSet::new().block_on(&runtime, async {
        let served = Served::start().await;
        assert!(!format!("{:?}", served.forward).contains(&served.forward.secret));
    });
}

#[tokio::test]
async fn a_page_at_a_name_under_localhost_is_reached_on_both_loopback_addresses() {
    if std::net::TcpListener::bind(("::1", 0)).is_err() {
        return; // this computer has no IPv6 loopback
    }
    LocalSet::new()
        .run_until(async {
            let served = Served::start_at("app.localhost").await;
            let port = served.forward.plan.local_port;
            let mut stream = TcpStream::connect(("::1", port)).await.unwrap();
            stream.write_all(served.own().as_bytes()).await.unwrap();
            let mut far = served.far().await;
            assert_eq!(input(&mut far).await, ChannelInput::Data(served.own().into_bytes()));
            assert_eq!(
                served.transport.forwards(),
                [("localhost".to_owned(), served.forward.plan.target_port)]
            );
        })
        .await;
}

#[tokio::test]
async fn a_request_whose_head_never_ends_reaches_nothing() {
    LocalSet::new()
        .run_until(async {
            let served = Served::start().await;
            let head = format!("GET / HTTP/1.1\r\nX: {}", "a".repeat(MAX_HEAD + 1));
            let address = ("127.0.0.1", served.forward.plan.local_port);
            let mut stream = TcpStream::connect(address).await.unwrap();
            let _ = stream.write_all(head.as_bytes()).await;
            assert!(read_all(stream).await.is_empty());
            assert!(served.transport.forwards().is_empty());
        })
        .await;
}
