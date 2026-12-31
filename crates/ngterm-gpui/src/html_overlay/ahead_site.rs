//! A page that asks its engine to load addresses ahead of a navigation, for the tests of each engine (this crate's on
//! macOS and Windows, `ngterm-wpe`'s on Linux). One local server serves the page and sets its cookie. A second one, on
//! another port of the same host, records what reaches it: a cookie is bound to no port, so each request that the engine
//! sends there carries the page's.

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// How long a page gets to load something ahead: an engine that does takes well under a second.
pub const AHEAD: Duration = Duration::from_millis(1500);

/// The title of the page that the page's link opens.
pub const NEXT_TITLE: &str = "next";

/// What a server got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub path: String,
    pub cookie: Option<String>,
    /// The mark an engine puts on a load ahead of a navigation (`Sec-Purpose`, or `Purpose` before it).
    pub purpose: Option<String>,
}

type Answer = Arc<dyn Fn(&str) -> String + Send + Sync>;

struct Server {
    origin: String,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl Server {
    fn start(answer: Answer) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let origin = format!("http://{}", listener.local_addr()?);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&requests);
        std::thread::spawn(move || {
            // an engine can open a connection that it does not use yet
            for stream in listener.incoming().flatten() {
                let (record, answer) = (Arc::clone(&record), Arc::clone(&answer));
                std::thread::spawn(move || serve(&stream, &record, &answer));
            }
        });
        Ok(Self { origin, requests })
    }

    fn seen(&self) -> Vec<Request> {
        self.requests.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

fn serve(mut stream: &TcpStream, requests: &Mutex<Vec<Request>>, answer: &Answer) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let head: Vec<String> = BufReader::new(stream)
        .lines()
        .map_while(Result::ok)
        .take_while(|line| !line.is_empty())
        .collect();
    let Some(path) = head.first().and_then(|line| line.split_whitespace().nth(1)) else {
        return;
    };
    let header = |wanted: &str| {
        head[1..].iter().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case(wanted).then(|| value.trim().to_owned())
        })
    };
    requests.lock().unwrap_or_else(PoisonError::into_inner).push(Request {
        path: path.to_owned(),
        cookie: header("Cookie"),
        purpose: header("Sec-Purpose").or_else(|| header("Purpose")),
    });
    let _ = stream.write_all(answer(path).as_bytes());
}

fn reply(status: &str, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// Rules that load `/next`, and through a redirect and at once the other server's addresses, by `action`.
fn rules(action: &str, from: &str, other: &str) -> String {
    format!(
        "{{\"{action}\":[{{\"urls\":[\"/next\",\"/302/{from}-{action}\",\"/307/{from}-{action}\",\
         \"{other}/{from}-{action}\"],\"eagerness\":\"immediate\"}}]}}"
    )
}

/// The page: rules and link hints that load ahead, and what must go on working. Its link fills the top left corner.
fn page(other: &str) -> String {
    format!(
        "<!doctype html><title>ahead</title>\
         <script type=speculationrules>{}</script><script type=speculationrules>{}</script>\
         <link rel=prefetch href=/302/link-prefetch><link rel=prefetch as=document href=/302/link-prefetch-document>\
         <link rel=prerender href=/302/link-prerender>\
         <a id=next href=/next style='position:fixed;left:0;top:0;width:100px;height:100px'>next</a>\
         <iframe src=/frame></iframe><img src=/picture><script src=/script></script><form action=/form></form>{}",
        rules("prefetch", "page", other),
        rules("prerender", "page", other),
        // WPE without its audio plugins never ends the load of a page with a film
        if cfg!(target_os = "linux") {
            ""
        } else {
            "<video src=/film></video>"
        },
    )
}

pub struct AheadSite {
    own: Server,
    other: Server,
}

impl AheadSite {
    pub fn start() -> std::io::Result<Self> {
        let html = "Content-Type: text/html\r\n";
        let other = Server::start(Arc::new(move |_| reply("200 OK", html, "<title>other</title>")))?;
        let elsewhere = other.origin.clone();
        let own = Server::start(Arc::new(move |path| match path {
            "/" => reply(
                "200 OK",
                &format!(
                    "{html}Set-Cookie: key=secret; HttpOnly; Path=/\r\n\
                     Speculation-Rules: \"/rules-prefetch\", \"/rules-prerender\"\r\n\
                     Link: </302/link-header>; rel=prefetch\r\n"
                ),
                &page(&elsewhere),
            ),
            "/rules-prefetch" | "/rules-prerender" => reply(
                "200 OK",
                "Content-Type: application/speculationrules+json\r\n",
                &rules(path.trim_start_matches("/rules-"), "header", &elsewhere),
            ),
            "/next" => reply("200 OK", html, &format!("<title>{NEXT_TITLE}</title>")),
            "/form" | "/form?" => reply("200 OK", html, "<title>form</title>"),
            "/many" => {
                use std::fmt::Write as _;
                let mut body = String::from("<title>many</title>");
                for at in 0..400 {
                    let _ = write!(body, "<img src=/tiny?{at}>");
                }
                reply("200 OK", &format!("{html}Cache-Control: no-store\r\n"), &body)
            }
            path if path.starts_with("/tiny") => reply(
                "200 OK",
                "Content-Type: image/svg+xml\r\nCache-Control: no-store\r\n",
                "<svg xmlns='http://www.w3.org/2000/svg' width='1' height='1'/>",
            ),
            "/script" => reply("200 OK", "Content-Type: text/javascript\r\n", ""),
            _ => match path.get(1..4) {
                Some(status @ ("302" | "307")) => reply(
                    &format!("{status} Found"),
                    &format!("Location: {elsewhere}{path}\r\n"),
                    "",
                ),
                _ => reply("200 OK", html, "<title>other</title>"),
            },
        }))?;
        Ok(Self { own, other })
    }

    pub fn address(&self) -> String {
        format!("{}/", self.own.origin)
    }

    /// What reached the page's own server.
    pub fn own(&self) -> Vec<Request> {
        self.own.seen()
    }

    /// What reached the other port.
    pub fn other(&self) -> Vec<Request> {
        self.other.seen()
    }
}
