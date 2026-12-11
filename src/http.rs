//! Bounded HTTPS transport for the paired website's native companion.
//! Remote HTTP, redirects, ambient proxies and TLS key logging are refused.
use std::io::Read;
use std::sync::OnceLock;
use std::time::{Duration, Instant, UNIX_EPOCH};
use reqwest::{Client, redirect::Policy, Url};
use crate::connection_log::{self,Step};

const MAX_RESPONSE: u64 = 12 * 1024 * 1024;
const CHUNK_TYPE: &str = "application/vnd.visor.relay-chunk-v1";
static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();

pub struct Response {
    pub status: u16,
    pub body: String,
    pub timing: Option<ResponseTiming>,
    pub retry_after: Option<Duration>,
}

/// Same-response server date anchored to the original monotonic request start.
#[derive(Clone, Copy, Debug)]
pub struct ResponseTiming {
    date: u64,
    started: Instant,
}
impl ResponseTiming {
    pub fn from_date(value: &str, started: Instant) -> Result<Self, String> {
        let date = httpdate::parse_http_date(value).map_err(|_| "invalid website response date")?
            .duration_since(UNIX_EPOCH).map_err(|_| "invalid website response date")?.as_secs();
        Ok(Self { date, started })
    }

    pub fn deadline(&self, expires: u64, maximum: u64) -> Result<Instant, String> {
        let seconds = expires.checked_sub(self.date).filter(|value| *value > 0 && *value <= maximum)
            .ok_or("response deadline expired or exceeds bound")?;
        // Date truncates a second. Charge that precision and all request/body
        // transit time against the original budget; never consult PC UTC.
        let deadline = self.started.checked_add(Duration::from_secs(seconds - 1))
            .ok_or("invalid response deadline")?;
        if Instant::now() >= deadline { return Err("response deadline expired".into()); }
        Ok(deadline)
    }
}

fn client() -> Result<&'static Client, String> {
    CLIENT.get_or_init(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let roots = webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter()
            .map(|der| reqwest::Certificate::from_der(der.as_ref()))
            .collect::<Result<Vec<_>, _>>().map_err(|_| "invalid bundled TLS roots")?;
        Client::builder().redirect(Policy::none()).no_proxy()
            .tls_certs_only(roots).tls_version_min(reqwest::tls::Version::TLS_1_2)
            .tls_sslkeylogfile(false).referer(false)
            .connect_timeout(Duration::from_secs(5)).timeout(Duration::from_secs(20))
            .user_agent(concat!("VisorCompanion/", env!("CARGO_PKG_VERSION")))
            .build().map_err(|_| "could not initialize HTTPS transport".into())
    }).as_ref().map_err(Clone::clone)
}

fn endpoint(base: &str, path: &str) -> Result<Url, String> {
    let mut url = Url::parse(base).map_err(|_| "invalid website origin")?;
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some()
        || url.fragment().is_some() || url.path() != "/" {
        return Err("website must be an origin without credentials, path, query or fragment".into());
    }
    let loopback = matches!(url.host_str(), Some("127.0.0.1") | Some("[::1]"));
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return Err("remote plain HTTP is refused; use HTTPS (numeric loopback HTTP is for development)".into());
    }
    if !path.starts_with('/') || path.starts_with("//") || path.contains(['?', '#', '\\']) {
        return Err("invalid API path".into());
    }
    url.set_path(path);
    Ok(url)
}

pub fn origin(base: &str) -> Result<String, String> {
    Ok(endpoint(base, "/")?.origin().ascii_serialization())
}

#[allow(dead_code)]
pub fn get(base: &str, path: &str) -> Result<Response, String> {
    request("GET", base, path, None, None)
}

pub fn post_json(base: &str, path: &str, body: &str) -> Result<Response, String> {
    request("POST", base, path, Some(body), None)
}

pub fn post_companion_json(base: &str, path: &str, body: &str, token: &str) -> Result<Response, String> {
    request("POST", base, path, Some(body), Some(token))
}

fn request(method:&str,base:&str,path:&str,body:Option<&str>,token:Option<&str>)->Result<Response,String>{
    static RUNTIME:OnceLock<tokio::runtime::Runtime>=OnceLock::new();
    let runtime=RUNTIME.get_or_init(||tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap());
    runtime.block_on(async {
        tokio::select! { biased;
            _=async {while !crate::cancellation::requested(){tokio::time::sleep(Duration::from_millis(25)).await}} => Err("connection cancelled".into()),
            value=request_async(method,base,path,body,token)=>value,
        }
    })
}
async fn request_async(method: &str, base: &str, path: &str, body: Option<&str>, token: Option<&str>) -> Result<Response, String> {
    let url = endpoint(base, path)?;
    let maximum = if path.starts_with("/v1/relay/") {40 * 1024 * 1024} else {65536};
    if body.is_some_and(|value| value.len() > maximum) {
        return Err("request exceeds the API size limit".into());
    }
    let mut request = client()?.request(method.parse().map_err(|_| "invalid method")?, url)
        .header("Accept", if path == "/v1/relay/poll" { CHUNK_TYPE } else { "application/json" });
    if let Some(value) = body {
        request = request.header("Content-Type", "application/json").body(value.to_owned());
    }
    if let Some(value) = token {
        request = request.header("Authorization", format!("Companion {value}"));
    }
    // Do not include URLs, tokens or submitted bodies in diagnostics.
    if path == "/v1/relay/alive" { request = request.timeout(Duration::from_secs(5)); }
    // Allow slow package responses beyond two minutes while staying below the
    // server's 310-second command deadline. Heartbeat and cancellation stay independent.
    if path == "/v1/relay/poll" { request = request.timeout(Duration::from_secs(240)); }
    let started = Instant::now();
    connection_log::record(Step::Start,path,Duration::ZERO,0,Duration::ZERO);
    let mut response = request.send().await.map_err(|error| {
        connection_log::record(if error.is_timeout(){Step::Timeout}else if error.is_connect(){Step::Connect}else{Step::Network},
            path,started.elapsed(),0,Duration::ZERO);
        "HTTPS/network request failed; verify the website certificate and connection"
    })?;
    connection_log::record(Step::Headers,path,started.elapsed(),response.status().as_u16(),Duration::ZERO);
    if response.status().is_redirection() {
        return Err("website redirects are refused; use its exact HTTPS origin".into());
    }
    let status = response.status().as_u16();
    let binary = response.headers().get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok()) == Some(CHUNK_TYPE);
    if binary && (path != "/v1/relay/poll" || status != 200) {
        return Err("unexpected binary relay response".into());
    }
    let mut dates = response.headers().get_all(reqwest::header::DATE).iter();
    let timing = match dates.next() {
        None => None,
        Some(value) => {
            if dates.next().is_some() { return Err("multiple website response dates".into()); }
            Some(ResponseTiming::from_date(value.to_str().map_err(|_| "invalid website response date")?, started)?)
        }
    };
    let retry_after = if status == 429 || status == 503 {
        response.headers().get(reqwest::header::RETRY_AFTER).and_then(|value|value.to_str().ok())
            .and_then(|value|retry_after_delay(value,timing.as_ref()))
    } else {None};
    let mut bytes = Vec::new();
    while let Some(chunk)=response.chunk().await.map_err(|_| "response read failed")? {
        if bytes.len() as u64 + chunk.len() as u64 > MAX_RESPONSE {return Err("response exceeds the API size limit".into())}
        bytes.extend_from_slice(&chunk);
    }
    let body = if binary { decode_chunk(&bytes)? } else {
        String::from_utf8(bytes).map_err(|_| "response was not UTF-8 JSON")?
    };
    connection_log::record(Step::Complete,path,started.elapsed(),status,retry_after.unwrap_or_default());
    Ok(Response { status, body, timing, retry_after })
}

fn retry_after_delay(value:&str,timing:Option<&ResponseTiming>)->Option<Duration> {
    let seconds=if !value.is_empty() && value.bytes().all(|c|c.is_ascii_digit()) {
        value.parse::<u64>().ok()?
    } else {
        let target=httpdate::parse_http_date(value).ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
        target.saturating_sub(timing?.date)
    };
    Some(Duration::from_secs(seconds.clamp(1,300)))
}

fn decode_chunk(bytes: &[u8]) -> Result<String, String> {
    use crate::json::{self, Json};
    let prefix: [u8;4] = bytes.get(..4).ok_or("truncated chunk header")?.try_into().unwrap();
    let size = u32::from_be_bytes(prefix) as usize;
    if size == 0 || size > 65536 || bytes.len() <= 4 + size || bytes.len() - 4 - size > 4*1024*1024 {
        return Err("invalid chunk size".into());
    }
    let mut value = json::parse(std::str::from_utf8(&bytes[4..4+size]).map_err(|_| "invalid chunk header")?)?;
    let request = match &mut value {
        Json::Obj(root) => match root.get_mut("command") {
            Some(Json::Obj(command)) => command.get_mut("request"), _ => None,
        }, _ => None,
    }.ok_or("missing chunk command")?;
    if !matches!(request, Json::Obj(_)) || request.str_at("op") != "stock.stage.chunk" || request.get("hex").is_some() {
        return Err("invalid binary chunk command".into());
    }
    const HEX: &[u8] = b"0123456789abcdef";
    let mut hex = String::with_capacity((bytes.len()-4-size)*2);
    for byte in &bytes[4+size..] {hex.push(HEX[(byte >> 4) as usize] as char);hex.push(HEX[(byte & 15) as usize] as char);}
    request.set("hex", Json::Str(hex));
    Ok(value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn retry_after_uses_server_date_and_has_a_bounded_wait() {
        let clock=ResponseTiming::from_date("Sun, 06 Nov 1994 08:49:37 GMT",Instant::now()).unwrap();
        assert_eq!(retry_after_delay("120",None),Some(Duration::from_secs(120)));
        assert_eq!(retry_after_delay("99999",None),Some(Duration::from_secs(300)));
        assert_eq!(retry_after_delay("Sun, 06 Nov 1994 08:50:37 GMT",Some(&clock)),Some(Duration::from_secs(60)));
        assert!(retry_after_delay("Sun, 06 Nov 1994 08:50:37 GMT",None).is_none());
        assert!(retry_after_delay("-10",Some(&clock)).is_none());
        assert!(retry_after_delay("secret text",Some(&clock)).is_none());
    }

    #[test]
    fn http_retry_header_is_retained_only_for_overload_responses() {
        for status in [200,429,503] {
            let listener=TcpListener::bind("127.0.0.1:0").unwrap();
            let origin=format!("http://{}",listener.local_addr().unwrap());
            let server=std::thread::spawn(move || {
                let (mut socket,_)=listener.accept().unwrap();let mut incoming=[0u8;4096];let _=socket.read(&mut incoming);
                write!(socket,"HTTP/1.1 {status} Test\r\nDate: Sun, 06 Nov 1994 08:49:37 GMT\r\nRetry-After: 120\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}").unwrap();
            });
            let result=post_json(&origin,"/v1/relay/start","{}").unwrap();
            assert_eq!(result.retry_after,if status==200 {None}else{Some(Duration::from_secs(120))});
            server.join().unwrap();
        }
    }

    #[test]
    fn heartbeat_timeout_is_five_seconds_not_the_general_twenty_seconds() {
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();let origin=format!("http://{}",listener.local_addr().unwrap());
        let server=std::thread::spawn(move || {
            let (mut socket,_)=listener.accept().unwrap();let mut incoming=[0u8;4096];let _=socket.read(&mut incoming);
            std::thread::sleep(Duration::from_secs(6));
        });
        let started=Instant::now();assert!(post_companion_json(&origin,"/v1/relay/alive","{}","synthetic-token").is_err());
        assert!(started.elapsed()<Duration::from_secs(6));server.join().unwrap();
    }

    #[test]
    fn binary_chunk_roundtrip_preserves_command_and_rejects_bad_frames() {
        let header=br#"{"command":{"id":"exact","expires_at":123,"request":{"op":"stock.stage.chunk","offset":4096}}}"#;
        let mut frame=(header.len() as u32).to_be_bytes().to_vec();frame.extend_from_slice(header);frame.extend_from_slice(&[0,1,255]);
        let value=crate::json::parse(&decode_chunk(&frame).unwrap()).unwrap();
        let command=value.get("command").unwrap();
        assert_eq!(command.str_at("id"),"exact");
        assert_eq!(command.get("request").unwrap().str_at("hex"),"0001ff");
        assert!(decode_chunk(&frame[..4+header.len()]).is_err());
        assert!(decode_chunk(&[0,2,0,0,0]).is_err());
        let wrong=br#"{"command":{"request":{"op":"duml.send"}}}"#;
        let mut frame=(wrong.len() as u32).to_be_bytes().to_vec();frame.extend_from_slice(wrong);frame.push(0);
        assert!(decode_chunk(&frame).is_err());
    }

    #[test]
    fn four_mib_hex_chunk_fits_real_http_and_json_envelopes() {
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();
        let origin=format!("http://{}",listener.local_addr().unwrap());
        let server=std::thread::spawn(move||{
            let (mut socket,_)=listener.accept().unwrap();let mut incoming=[0u8;4096];let _=socket.read(&mut incoming);
            let body=format!("{{\"request\":{{\"op\":\"stock.stage.chunk\",\"offset\":0,\"hex\":\"{}\"}}}}","ab".repeat(4*1024*1024));
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
            socket.write_all(body.as_bytes()).unwrap();
        });
        let response=post_json(&origin,"/v1/relay/poll","{}").unwrap();
        let body=crate::json::parse(&response.body).unwrap();
        assert_eq!(body.get("request").unwrap().str_at("hex").len(),8*1024*1024);
        assert!(body.to_string().len()<12*1024*1024);
        server.join().unwrap();
    }

    #[test]
    fn remote_plaintext_and_origin_confusion_are_refused() {
        for origin in ["http://example.invalid", "http://localhost", "https://user:password@example.com",
                       "https://example.com/path", "https://example.com/?token=secret", "file:///tmp"] {
            assert!(endpoint(origin, "/v1/test").is_err(), "{origin}");
        }
        assert!(endpoint("https://example.com", "//other.example").is_err());
        assert!(endpoint("https://example.com", "/test?secret").is_err());
    }

    #[test]
    fn https_and_numeric_loopback_are_supported() {
        assert_eq!(endpoint("https://example.com", "/v1/test").unwrap().scheme(), "https");
        assert!(endpoint("http://127.0.0.1:8099", "/v1/test").is_ok());
    }

    #[test]
    fn redirect_cannot_forward_companion_credentials() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut incoming = [0u8; 4096];
            let _ = socket.read(&mut incoming);
            socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://other.invalid/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let error = post_companion_json(&origin, "/test", "{}", "synthetic-test-token").err().unwrap();
        assert!(error.contains("redirects are refused"));
        server.join().unwrap();
    }

    #[test]
    fn same_response_date_is_required_and_duplicates_or_malformed_dates_refuse() {
        for (headers,expected) in [
            ("Date: Tue, 14 Nov 2023 22:13:20 GMT\r\n",Some(true)),
            ("",Some(false)),
            ("Date: invalid\r\n",None),
            ("Date: Tue, 14 Nov 2023 22:13:20 GMT\r\nDate: Tue, 14 Nov 2023 22:13:20 GMT\r\n",None),
        ] {
            let listener=TcpListener::bind("127.0.0.1:0").unwrap();let origin=format!("http://{}",listener.local_addr().unwrap());
            let server=std::thread::spawn(move||{
                let (mut socket,_)=listener.accept().unwrap();let mut incoming=[0u8;4096];let _=socket.read(&mut incoming);
                write!(socket,"HTTP/1.1 200 OK\r\n{headers}Content-Length: 2\r\nConnection: close\r\n\r\n{{}}").unwrap();
            });
            let result=post_json(&origin,"/test","{}");
            match expected {Some(present)=>assert_eq!(result.unwrap().timing.is_some(),present),None=>assert!(result.is_err())}
            server.join().unwrap();
        }
    }

    #[test]
    fn body_transfer_consumes_the_original_date_budget() {
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();let origin=format!("http://{}",listener.local_addr().unwrap());
        let server=std::thread::spawn(move||{
            let (mut socket,_)=listener.accept().unwrap();let mut incoming=[0u8;4096];let _=socket.read(&mut incoming);
            socket.write_all(b"HTTP/1.1 200 OK\r\nDate: Tue, 14 Nov 2023 22:13:20 GMT\r\nContent-Length: 2\r\nConnection: close\r\n\r\n").unwrap();
            std::thread::sleep(Duration::from_millis(80));socket.write_all(b"{}").unwrap();
        });
        let response=post_json(&origin,"/test","{}").unwrap();
        let deadline=response.timing.unwrap().deadline(1_700_000_002,310).unwrap();
        assert!(deadline.duration_since(Instant::now())<Duration::from_millis(950));
        server.join().unwrap();
    }
}
