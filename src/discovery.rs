//! Origin-bound process presence and pairing handoff. No USB operations or credentials.
use crate::{http,json::{self,Json}};
use std::{collections::{BTreeMap}, io::{Read,Write}, net::{TcpListener,TcpStream},
    sync::{Arc,Mutex,atomic::{AtomicBool,Ordering}}, thread, time::{Duration,Instant}};

const HOST:&str="127.0.0.1:17843";
const PATH:&str="/v1/pairing/discover";
const MAX_HEADER:usize=4096;
const MAX_BODY:usize=128;
const MAX_NONCES:usize=4096;
const MAX_CLIENTS:usize=8;
const NONCE_RETENTION:Duration=Duration::from_secs(300);

#[derive(Default)]
struct RecentNonces { entries:BTreeMap<String,Instant> }
impl RecentNonces {
    fn insert(&mut self,nonce:String,now:Instant)->bool {
        self.entries.retain(|_,expires|*expires>now);
        if self.entries.len()>=MAX_NONCES || self.entries.contains_key(&nonce) {return false}
        self.entries.insert(nonce,now+NONCE_RETENTION);true
    }
}

#[derive(Clone)]
enum Presence { Waiting, Detecting, Pairing{code:String,expires:Instant}, Paired, Paused,
    Connection{id:String,state:Box<Presence>}, Session{control:Arc<crate::session_control::Control>,state:Box<Presence>} }
impl Presence {
    fn response(&self,nonce:String,now:Instant)->Result<String,()> {
        if let Self::Session{control,state}=self {
            return if control.snapshot().paused {Self::Paused.response(nonce,now)}else{state.response(nonce,now)}
        }
        if let Self::Connection{id,state}=self {
            let mut result=json::parse(&state.response(nonce,now)?).map_err(|_|())?;
            result.set("connection_id",Json::Str(id.clone()));return Ok(result.to_string())
        }
        let mut result=Json::obj();result.set("nonce",Json::Str(nonce));
        result.set("version",Json::Str(env!("CARGO_PKG_VERSION").into()));
        let state=match self {
            Self::Waiting=>"waiting",Self::Detecting=>"detecting",Self::Paired=>"paired",Self::Paused=>"paused",
            Self::Pairing{code,expires}=>{
                if now>=*expires{return Err(())}
                result.set("user_code",Json::Str(code.clone()));"pairing"
            }
            Self::Connection{..}|Self::Session{..}=>unreachable!(),
        };
        result.set("state",Json::Str(state.into()));Ok(result.to_string())
    }
    fn expired(&self,now:Instant)->bool {match self {Self::Connection{state,..}=>state.expired(now),
        Self::Session{control,state}=>!control.snapshot().paused&&state.expired(now),
        Self::Pairing{expires,..}=>now>=*expires,_=>false}}
    fn keep_guard(&self,next:Self)->Self {
        match self {Self::Session{control,..}=>Self::Session{control:control.clone(),
            state:Box::new(if control.snapshot().paused {Self::Paused}else{next})},_=>next}
    }
    fn transition(&self,next:Self)->Self {
        match self {
            Self::Session{control,state}=>Self::Session{control:control.clone(),
                state:Box::new(if control.snapshot().paused {Self::Paused}else{state.transition(next)})},
            Self::Connection{id,..}=>Self::Connection{id:id.clone(),state:Box::new(next)},_=>next,
        }
    }
}

fn valid_code(code:&str)->bool {
    code.len()==11 && code.as_bytes()[5]==b'-' && code.bytes().enumerate().all(|(i,c)|
        i==5 || b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789".contains(&c))
}
fn offer(value:&Json,deadline:Instant)->Result<(String,Instant),String> {
    let code=value.str_at("user_code");
    match value.get("expires_at") {Some(Json::Num(n)) if n.is_finite()&&n.fract()==0.0&&*n>0.0=>(),
        _=>return Err("invalid discovery expiry".into())};
    let remaining=deadline.checked_duration_since(Instant::now()).ok_or("discovery offer expired")?;
    if !valid_code(&code)||remaining.is_zero()||remaining>Duration::from_secs(300) {return Err("discovery offer expired or malformed".into())}
    Ok((code,deadline))
}

// Parse exactly one bounded HTTP request; duplicated headers and proxy hops fail.
fn headers(bytes:&[u8],origin:&str)->Result<(bool,usize),()> {
    let text=std::str::from_utf8(bytes).map_err(|_|())?;
    let mut lines=text.split("\r\n");let first=lines.next().ok_or(())?;
    let preflight=first==format!("OPTIONS {PATH} HTTP/1.1");
    if !preflight && first!=format!("POST {PATH} HTTP/1.1") {return Err(())}
    let mut fields=BTreeMap::new();
    for line in lines {if line.is_empty(){continue}let (name,value)=line.split_once(':').ok_or(())?;
        if name.is_empty()||name.bytes().any(|c|!c.is_ascii_alphanumeric()&&c!=b'-') {return Err(())}
        let name=name.to_ascii_lowercase();
        if name=="forwarded"||name.starts_with("x-forwarded-")||fields.insert(name,value.trim().to_string()).is_some(){return Err(())}
    }
    if fields.get("host").map(String::as_str)!=Some(HOST)||fields.get("origin").map(String::as_str)!=Some(origin)
        ||fields.contains_key("transfer-encoding")||fields.contains_key("authorization")||fields.contains_key("cookie") {return Err(())}
    if preflight {
        if fields.get("access-control-request-method").map(String::as_str)!=Some("POST")
            ||fields.get("access-control-request-headers").map(|s|s.to_ascii_lowercase())!=Some("content-type".into()) {return Err(())}
        if fields.get("content-length").is_some_and(|v|v!="0") {return Err(())}
        return Ok((true,0))
    }
    if fields.get("content-type").map(String::as_str)!=Some("application/json") {return Err(())}
    let size=fields.get("content-length").ok_or(())?.parse::<usize>().map_err(|_|())?;
    if size==0||size>MAX_BODY {return Err(())}Ok((false,size))
}
fn discover(body:&[u8],presence:&Presence,used:&mut RecentNonces,now:Instant)->Result<String,()> {
    let value=json::parse(std::str::from_utf8(body).map_err(|_|())?).map_err(|_|())?;
    let nonce=value.str_at("nonce");
    if !matches!(&value,Json::Obj(items) if items.len()==1)||nonce.len()!=64
        ||nonce.bytes().any(|c|!c.is_ascii_digit()&&!(b'a'..=b'f').contains(&c))||!used.insert(nonce.clone(),now) {return Err(())}
    presence.response(nonce,now)
}
fn answer(socket:&mut TcpStream,status:&str,origin:Option<&str>,body:&str) {
    let cors=origin.map(|value|format!("Access-Control-Allow-Origin: {value}\r\nVary: Origin\r\nAccess-Control-Allow-Methods: POST\r\nAccess-Control-Allow-Headers: Content-Type\r\nAccess-Control-Allow-Private-Network: true\r\n")).unwrap_or_default();
    let response=format!("HTTP/1.1 {status}\r\n{cors}Content-Type: application/json\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len());
    let _=socket.write_all(response.as_bytes());
}
fn read_before(socket:&mut TcpStream,bytes:&mut [u8],deadline:std::time::Instant)->Result<(),()> {
    let mut at=0;
    while at<bytes.len() {
        let remaining=deadline.checked_duration_since(std::time::Instant::now()).ok_or(())?;
        socket.set_read_timeout(Some(remaining)).map_err(|_|())?;
        let count=socket.read(&mut bytes[at..]).map_err(|_|())?;if count==0{return Err(())}at+=count;
    }Ok(())
}
fn serve(mut socket:TcpStream,origin:&str,presence:&Mutex<Presence>,used:&Mutex<RecentNonces>,now:&dyn Fn()->Instant) {
    // Winsock inherits the listener's nonblocking mode. A read timeout alone
    // does not change that: a split HTTP body would immediately abort on EWOULDBLOCK.
    if socket.set_nonblocking(false).is_err() {return}
    let _=socket.set_write_timeout(Some(Duration::from_millis(500)));
    let deadline=std::time::Instant::now()+Duration::from_millis(750);
    let mut bytes=Vec::new();let end=loop {
        if bytes.len()>=MAX_HEADER {answer(&mut socket,"400 Bad Request",None,"{}");return}
        let Some(remaining)=deadline.checked_duration_since(Instant::now()) else {return};
        if socket.set_read_timeout(Some(remaining)).is_err(){return}
        let mut chunk=[0u8;1024];
        match socket.read(&mut chunk) {
            Ok(0)=>return,
            Ok(size)=>bytes.extend_from_slice(&chunk[..size]),
            Err(error) if error.kind()==std::io::ErrorKind::Interrupted=>continue,
            Err(_)=>return,
        }
        if let Some(at)=bytes.windows(4).position(|part|part==b"\r\n\r\n") {
            if at+4>MAX_HEADER {answer(&mut socket,"400 Bad Request",None,"{}");return}
            break at+4
        }
    };
    let Ok((preflight,size))=headers(&bytes[..end],origin) else {answer(&mut socket,"403 Forbidden",None,"{}");return};
    if bytes.len()-end>size {answer(&mut socket,"400 Bad Request",Some(origin),"{}");return}
    if preflight {answer(&mut socket,"204 No Content",Some(origin),"");return}
    let mut body=bytes.split_off(end);let received=body.len();body.resize(size,0);
    if read_before(&mut socket,&mut body[received..],deadline).is_err(){answer(&mut socket,"408 Request Timeout",Some(origin),"{}");return}
    let Ok(presence)=presence.lock().map(|value|value.clone()) else {return};
    if presence.expired(now()) {answer(&mut socket,"410 Gone",Some(origin),"{}");return}
    let response=match used.lock() {Ok(mut used)=>discover(&body,&presence,&mut used,now()),Err(_)=>return};
    match response {
        Ok(response)=>answer(&mut socket,"200 OK",Some(origin),&response),
        Err(())=>answer(&mut socket,"400 Bad Request",Some(origin),"{}"),
    }
}
pub struct Discovery {stop:Arc<AtomicBool>,presence:Arc<Mutex<Presence>>,worker:Option<thread::JoinHandle<()>>}
impl Discovery {
    pub fn start(server:&str)->Result<Self,String> {
        let origin=http::origin(server)?;
        let listener=TcpListener::bind(HOST).map_err(|_|"another companion/local listener already owns the discovery port")?;
        Self::listen(listener,origin,Presence::Waiting)
    }
    fn transition(&self,next:Presence) {if let Ok(mut current)=self.presence.lock(){
        *current=current.transition(next);
    }}
    pub fn guard(&self,control:Arc<crate::session_control::Control>) {
        if let Ok(mut current)=self.presence.lock(){*current=Presence::Session{control,state:Box::new(Presence::Waiting)};}
    }
    pub fn detecting(&self) {self.transition(Presence::Detecting);}
    pub fn paired(&self) {self.transition(Presence::Paired);}
    pub fn is_running(&self)->bool {self.worker.as_ref().is_some_and(|worker|!worker.is_finished())}
    pub fn reconnecting(&self) {
        // Process presence survives a server reconnect, but the previous
        // connection identifier and one-time code must disappear together.
        if let Ok(mut current)=self.presence.lock(){*current=Presence::Waiting;}
    }
    pub fn paused(&self) {if let Ok(mut current)=self.presence.lock(){*current=current.keep_guard(Presence::Paused);}}
    pub fn pairing(&self,value:&Json,deadline:Instant)->Result<(),String> {
        let (code,expires)=offer(value,deadline)?;
        let mut next=Presence::Pairing{code,expires};let id=value.str_at("pairing_id");
        if !id.is_empty(){
            if id.len()>64||!id.bytes().all(|c|c.is_ascii_alphanumeric()||c==b'-'||c==b'_') {return Err("invalid connection identifier".into())}
            next=Presence::Connection{id,state:Box::new(next)};
        }
        let mut current=self.presence.lock().map_err(|_|"local discovery state unavailable")?;
        *current=current.keep_guard(next);Ok(())
    }
    fn listen(listener:TcpListener,origin:String,initial:Presence)->Result<Self,String> {
        Self::listen_with_clock(listener,origin,initial,Instant::now)
    }
    fn listen_with_clock<F:Fn()->Instant+Send+Sync+'static>(listener:TcpListener,origin:String,initial:Presence,now:F)->Result<Self,String> {
        listener.set_nonblocking(true).map_err(|_|"could not bound local discovery listener")?;
        let stop=Arc::new(AtomicBool::new(false));let closed=Arc::clone(&stop);
        let presence=Arc::new(Mutex::new(initial));let current=Arc::clone(&presence);
        let worker=thread::spawn(move||{let used=Arc::new(Mutex::new(RecentNonces::default()));
            let now=Arc::new(now);let origin=Arc::new(origin);let mut clients:Vec<thread::JoinHandle<()>>=Vec::new();
            while !closed.load(Ordering::SeqCst) {
                while let Some(at)=clients.iter().position(|client|client.is_finished()) {let _=clients.swap_remove(at).join();}
                // A speculative browser connection may send nothing. Bound its
                // lifetime without serializing all other requests behind it.
                if clients.len()>=MAX_CLIENTS {thread::sleep(Duration::from_millis(25));continue}
                match listener.accept() {Ok((socket,peer)) if peer.ip().is_loopback()=>{
                        let origin=Arc::clone(&origin);let current=Arc::clone(&current);
                        let used=Arc::clone(&used);let now=Arc::clone(&now);
                        if let Ok(client)=thread::Builder::new().name("visor-discovery".into()).stack_size(256*1024)
                            .spawn(move||serve(socket,&origin,&current,&used,&*now)) {clients.push(client);}
                    },
                    Ok(_)=>{},Err(error) if error.kind()==std::io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(25)),Err(_)=>break}
            }
            for client in clients {let _=client.join();}
        });Ok(Self{stop,presence,worker:Some(worker)})
    }
}
impl Drop for Discovery {fn drop(&mut self){self.stop.store(true,Ordering::SeqCst);if let Some(worker)=self.worker.take(){let _=worker.join();}}}

#[cfg(test)] mod tests {
    use super::*;
    #[test] fn terminal_latch_hides_offer_immediately_and_fences_late_offer_writes() {
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();let address=listener.local_addr().unwrap();
        let instance=Discovery::listen(listener,"https://visor.technology".into(),Presence::Waiting).unwrap();
        let control=Arc::new(crate::session_control::Control::new(&json::parse(r#"{"session_control":1}"#).unwrap(),true));
        instance.guard(control.clone());let offer=json::parse(r#"{"user_code":"ABCDE-FGHJK","pairing_id":"synthetic-connection","expires_at":1}"#).unwrap();
        instance.pairing(&offer,Instant::now()+Duration::from_secs(60)).unwrap();
        control.observe(&json::parse(r#"{"session_control":1,"session_state":"paused","closed":true,"reconnect_required":true,"pause_reason":"capacity_reclaimed","pairing_offer":null}"#).unwrap());
        // Do NOT call instance.paused(): teardown is still waiting elsewhere.
        for nonce in [710,711] {
            let mut socket=TcpStream::connect(address).unwrap();socket.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            let (header,body)=http_request(nonce);socket.write_all(format!("{header}{body}").as_bytes()).unwrap();
            let mut response=String::new();socket.read_to_string(&mut response).unwrap();
            assert!(response.contains("\"state\":\"paused\""));assert!(!response.contains("user_code")&&!response.contains("connection_id"));
            instance.pairing(&offer,Instant::now()+Duration::from_secs(60)).unwrap();instance.paired();
        }
    }
    #[test] fn paused_discovery_clears_old_connection_and_offer_without_auto_resuming() {
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();
        let instance=Discovery::listen(listener,"https://visor.technology".into(),Presence::Waiting).unwrap();
        let offer=json::parse(r#"{"user_code":"ABCDE-FGHJK","pairing_id":"synthetic-connection","expires_at":1}"#).unwrap();
        instance.pairing(&offer,Instant::now()+Duration::from_secs(60)).unwrap();instance.paused();
        for n in 1..=3 {
            let response=instance.presence.lock().unwrap().response(format!("{n:064x}"),Instant::now()).unwrap();
            assert!(response.contains("\"state\":\"paused\""));
            assert!(!response.contains("user_code") && !response.contains("connection_id"));
        }
    }

    fn http_request(nonce:u64)->(String,String) {
        let body=format!("{{\"nonce\":\"{nonce:064x}\"}}");
        let header=format!("POST {PATH} HTTP/1.1\r\nHost: {HOST}\r\nOrigin: https://visor.technology\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",body.len());
        (header,body)
    }
    #[test] fn idle_browser_connection_does_not_block_discovery_or_state_changes() {
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();let address=listener.local_addr().unwrap();
        let instance=Discovery::listen(listener,"https://visor.technology".into(),Presence::Waiting).unwrap();
        let idle=TcpStream::connect(address).unwrap();
        thread::sleep(Duration::from_millis(80));
        instance.paired();
        let mut socket=TcpStream::connect(address).unwrap();socket.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
        let (head,body)=http_request(101);socket.write_all(format!("{head}{body}").as_bytes()).unwrap();
        let mut response=String::new();socket.read_to_string(&mut response).expect("idle preconnection must not hold the discovery listener");
        assert!(response.starts_with("HTTP/1.1 200 OK") && response.contains("\"state\":\"paired\""));
        drop(idle);drop(instance);
    }
    #[test] fn fragmented_headers_and_delayed_body_keep_the_nonce_and_current_offer() {
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();let address=listener.local_addr().unwrap();
        let instance=Discovery::listen(listener,"https://visor.technology".into(),Presence::Waiting).unwrap();
        let mut socket=TcpStream::connect(address).unwrap();socket.set_nodelay(true).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();let (head,body)=http_request(102);
        for part in head.as_bytes().chunks(17) {socket.write_all(part).unwrap();thread::sleep(Duration::from_millis(3));}
        thread::sleep(Duration::from_millis(120));
        instance.transition(Presence::Pairing{code:"ABCDE-FGHJK".into(),expires:Instant::now()+Duration::from_secs(40)});
        for part in body.as_bytes().chunks(11) {socket.write_all(part).unwrap();}
        let mut response=String::new();socket.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK") && response.contains("ABCDE-FGHJK"));
        assert!(response.contains(&format!("{:064x}",102)));drop(instance);
    }
    #[test] fn delayed_body_times_out_and_next_request_still_succeeds() {
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();let address=listener.local_addr().unwrap();
        let instance=Discovery::listen(listener,"https://visor.technology".into(),Presence::Waiting).unwrap();
        let mut slow=TcpStream::connect(address).unwrap();slow.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let (head,body)=http_request(103);slow.write_all(head.as_bytes()).unwrap();
        let mut response=String::new();slow.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 408 Request Timeout"));
        let mut next=TcpStream::connect(address).unwrap();next.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        next.write_all(format!("{head}{body}").as_bytes()).unwrap();response.clear();next.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"));drop(instance);
    }
    #[test] fn concurrent_nonce_replays_are_rejected_once() {
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();let address=listener.local_addr().unwrap();
        let instance=Discovery::listen(listener,"https://visor.technology".into(),Presence::Waiting).unwrap();
        let mut clients=Vec::new();
        for _ in 0..4 {clients.push(thread::spawn(move||{
            let mut socket=TcpStream::connect(address).unwrap();socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let (head,body)=http_request(104);socket.write_all(format!("{head}{body}").as_bytes()).unwrap();
            let mut response=String::new();socket.read_to_string(&mut response).unwrap();response
        }));}
        let replies:Vec<_>=clients.into_iter().map(|worker|worker.join().unwrap()).collect();
        assert_eq!(replies.iter().filter(|reply|reply.starts_with("HTTP/1.1 200 OK")).count(),1);
        assert_eq!(replies.iter().filter(|reply|reply.starts_with("HTTP/1.1 400 Bad Request")).count(),3);drop(instance);
    }
    #[test] fn buffered_header_bounds_are_preserved() {
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();let address=listener.local_addr().unwrap();
        let instance=Discovery::listen(listener,"https://visor.technology".into(),Presence::Waiting).unwrap();
        for (n,extra,status) in [(105,0,"200 OK"),(106,1,"400 Bad Request")] {
            let (head,body)=http_request(n);let padding="x".repeat(MAX_HEADER-head.len()-7+extra);
            let head=head.replace("\r\n\r\n",&format!("\r\nX-P: {padding}\r\n\r\n"));
            assert_eq!(head.len(),MAX_HEADER+extra);
            let mut socket=TcpStream::connect(address).unwrap();socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            socket.write_all(format!("{head}{body}").as_bytes()).unwrap();let mut response=String::new();
            let read=socket.read_to_string(&mut response);
            if extra==0 {read.unwrap();assert!(response.starts_with(&format!("HTTP/1.1 {status}")),"{response}");}
            else {
                // Refusing an oversized header can reset the peer while its
                // remaining bytes are still queued on Windows.
                assert!(response.starts_with("HTTP/1.1 400 Bad Request") ||
                    response.is_empty() && read.is_err_and(|e|e.kind()==std::io::ErrorKind::ConnectionReset));
            }
        }
        drop(instance);
    }
    fn request(method:&str,origin:&str,host:&str,extra:&str)->Vec<u8> {
        format!("{method} {PATH} HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\n{extra}\r\n").into_bytes()
    }
    #[test] fn exact_origin_host_and_bounded_json_only() {
        let origin="https://visor.technology";
        let extra="Content-Type: application/json\r\nContent-Length: 76\r\n";
        assert_eq!(headers(&request("POST",origin,HOST,extra),origin),Ok((false,76)));
        for (site,host) in [("https://evil.invalid",HOST),("null",HOST),(origin,"evil.invalid:17843"),(origin,"localhost:17843")] {
            assert!(headers(&request("POST",site,host,extra),origin).is_err());
        }
        for extra in ["Content-Type: text/plain\r\nContent-Length: 76\r\n","Content-Type: application/json\r\nContent-Length: 129\r\n",
            "Content-Type: application/json\r\nContent-Length: 76\r\nForwarded: x\r\n",
            "Content-Type: application/json\r\nContent-Length: 76\r\nX-Forwarded-Host:\r\n",
            "Content-Type: application/json\r\nContent-Length: 76\r\nHost: evil\r\n"] {
            assert!(headers(&request("POST",origin,HOST,extra),origin).is_err());
        }
        assert!(headers(&request("GET",origin,HOST,extra),origin).is_err());
        assert!(headers(&request("OPTIONS",origin,HOST,"Access-Control-Request-Method: POST\r\nAccess-Control-Request-Headers: content-type\r\n"),origin).is_ok());
    }
    #[test] fn nonce_is_fresh_exact_and_no_extra_fields() {
        let mut used=RecentNonces::default();let body=format!("{{\"nonce\":\"{}\"}}","a".repeat(64));
        assert!(discover(body.as_bytes(),&Presence::Waiting,&mut used,Instant::now()).is_ok());
        assert!(discover(body.as_bytes(),&Presence::Waiting,&mut used,Instant::now()).is_err());
        for body in ["{}","{\"nonce\":\"short\"}","{\"nonce\":\"short\",\"serial\":\"other-PC\"}"] {
            assert!(discover(body.as_bytes(),&Presence::Waiting,&mut used,Instant::now()).is_err());
        }
    }
    #[test] fn expired_offer_is_not_accepted() {
        let mut value=Json::obj();value.set("user_code",Json::Str("ABCDE-FGHJK".into()));value.set("expires_at",Json::Num(1.0));
        assert!(offer(&value,Instant::now()).is_err());
        assert!(offer(&value,Instant::now()+Duration::from_secs(301)).is_err());
        let valid=Instant::now()+Duration::from_secs(299);
        assert_eq!(offer(&value,valid).unwrap().1,valid);
    }
    #[test] fn drop_closes_listener_and_releases_the_port() {
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();let address=listener.local_addr().unwrap();
        let instance=Discovery::listen(listener,"https://visor.technology".into(),Presence::Waiting).unwrap();
        drop(instance);
        assert!(TcpListener::bind(address).is_ok());
    }
    #[test] fn slow_partial_request_has_total_deadline_and_never_prevents_shutdown() {
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();let address=listener.local_addr().unwrap();
        let instance=Discovery::listen(listener,"https://visor.technology".into(),Presence::Waiting).unwrap();
        let mut socket=TcpStream::connect(address).unwrap();socket.write_all(b"POST ").unwrap();
        thread::sleep(Duration::from_millis(50));let started=std::time::Instant::now();
        drop(instance);assert!(started.elapsed()<Duration::from_secs(2));
    }
    #[test] fn discovery_retains_the_original_monotonic_offer_deadline() {
        let mut value=Json::obj();value.set("user_code",Json::Str("ABCDE-FGHJK".into()));value.set("expires_at",Json::Num(1_700_000_300.0));
        let deadline=Instant::now()+Duration::from_millis(40);
        assert_eq!(offer(&value,deadline).unwrap().1,deadline);
        thread::sleep(Duration::from_millis(50));assert!(offer(&value,deadline).is_err());
    }
    #[test] fn process_states_never_include_identity_or_credentials_or_a_pairing_code() {
        for (presence,state) in [(Presence::Waiting,"waiting"),(Presence::Detecting,"detecting"),(Presence::Paired,"paired")] {
            let value=json::parse(&presence.response("a".repeat(64),Instant::now()).unwrap()).unwrap();
            let Json::Obj(fields)=&value else {panic!("object required")};
            assert_eq!(fields.len(),3);assert_eq!(value.str_at("state"),state);
            assert_eq!(value.str_at("version"),env!("CARGO_PKG_VERSION"));
            assert!(value.get("user_code").is_none());
        }
    }
    #[test] fn offer_transition_expiry_and_pairing_clear_never_retain_a_code() {
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();
        let instance=Discovery::listen(listener,"https://visor.technology".into(),Presence::Waiting).unwrap();
        instance.detecting();assert!(matches!(*instance.presence.lock().unwrap(),Presence::Detecting));
        let mut value=Json::obj();value.set("user_code",Json::Str("ABCDE-FGHJK".into()));value.set("expires_at",Json::Num(1.0));
        let deadline=Instant::now()+Duration::from_secs(60);instance.pairing(&value,deadline).unwrap();
        let current=instance.presence.lock().unwrap().clone();
        assert_eq!(json::parse(&current.response("b".repeat(64),Instant::now()).unwrap()).unwrap().str_at("user_code"),"ABCDE-FGHJK");
        assert!(current.response("c".repeat(64),deadline).is_err());
        instance.paired();assert!(matches!(*instance.presence.lock().unwrap(),Presence::Paired));
        assert!(instance.presence.lock().unwrap().response("d".repeat(64),deadline).unwrap().find("user_code").is_none());
    }
    #[test] fn reconnecting_keeps_listener_and_nonce_guards_but_erases_the_old_offer() {
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();let address=listener.local_addr().unwrap();
        let instance=Discovery::listen(listener,"https://visor.technology".into(),Presence::Waiting).unwrap();
        let request=|nonce| {
            let mut socket=TcpStream::connect(address).unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let (head,body)=http_request(nonce);socket.write_all(format!("{head}{body}").as_bytes()).unwrap();
            let mut response=String::new();socket.read_to_string(&mut response).unwrap();response
        };
        let mut offer=Json::obj();offer.set("user_code",Json::Str("ABCDE-FGHJK".into()));
        offer.set("expires_at",Json::Num(1.0));offer.set("pairing_id",Json::Str("old-connection".into()));
        instance.pairing(&offer,Instant::now()+Duration::from_secs(60)).unwrap();
        assert!(request(301).contains("old-connection"));
        instance.reconnecting();
        let waiting=request(302);
        assert!(waiting.starts_with("HTTP/1.1 200 OK") && waiting.contains("\"state\":\"waiting\""));
        assert!(!waiting.contains("connection_id") && !waiting.contains("user_code"));
        assert!(request(301).starts_with("HTTP/1.1 400 Bad Request"));
        offer.set("pairing_id",Json::Str("new-connection".into()));
        instance.pairing(&offer,Instant::now()+Duration::from_secs(60)).unwrap();
        assert!(request(303).contains("new-connection"));
        instance.paired();instance.reconnecting();
        assert!(!request(304).contains("connection_id"));
        drop(instance);assert!(TcpStream::connect(address).is_err());
    }
    #[test] fn stopped_listener_can_be_recognized_before_a_transport_retry() {
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();
        let instance=Discovery::listen(listener,"https://visor.technology".into(),Presence::Waiting).unwrap();
        assert!(instance.is_running());instance.stop.store(true,Ordering::SeqCst);
        let deadline=Instant::now()+Duration::from_secs(2);
        while instance.is_running() && Instant::now()<deadline {thread::sleep(Duration::from_millis(5));}
        assert!(!instance.is_running());
    }
    #[test] fn nonce_budget_rejects_recent_replays_and_recovers_after_expiration() {
        let mut used=RecentNonces::default();let now=Instant::now();
        for n in 0..MAX_NONCES {
            let body=format!("{{\"nonce\":\"{n:064x}\"}}");
            assert!(discover(body.as_bytes(),&Presence::Waiting,&mut used,now).is_ok());
        }
        assert_eq!(used.entries.len(),MAX_NONCES);
        let next=format!("{{\"nonce\":\"{:064x}\"}}",MAX_NONCES);
        let first=format!("{{\"nonce\":\"{:064x}\"}}",0);
        assert!(discover(next.as_bytes(),&Presence::Waiting,&mut used,now+NONCE_RETENTION-Duration::from_nanos(1)).is_err());
        assert!(discover(first.as_bytes(),&Presence::Waiting,&mut used,now+NONCE_RETENTION-Duration::from_nanos(1)).is_err());
        assert!(discover(next.as_bytes(),&Presence::Waiting,&mut used,now+NONCE_RETENTION).is_ok());
        assert!(discover(first.as_bytes(),&Presence::Waiting,&mut used,now+NONCE_RETENTION).is_ok());
        assert_eq!(used.entries.len(),2);
        assert!(discover(first.as_bytes(),&Presence::Waiting,&mut used,now+NONCE_RETENTION).is_err());
    }
    #[test] fn continuous_discovery_does_not_exhaust_nonce_capacity() {
        let mut used=RecentNonces::default();let now=Instant::now();
        for n in 0..(24*60*60/2) {
            let body=format!("{{\"nonce\":\"{n:064x}\"}}");
            assert!(discover(body.as_bytes(),&Presence::Waiting,&mut used,now+Duration::from_secs(n*2)).is_ok());
            assert!(used.entries.len()<=150);
        }
    }
    #[test] fn waiting_listener_serves_only_the_exact_origin_nonce_protocol() {
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();let address=listener.local_addr().unwrap();
        let instance=Discovery::listen(listener,"https://visor.technology".into(),Presence::Waiting).unwrap();
        let body=format!("{{\"nonce\":\"{}\"}}","a".repeat(64));
        let mut socket=TcpStream::connect(address).unwrap();socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let request=format!("POST {PATH} HTTP/1.1\r\nHost: {HOST}\r\nOrigin: https://visor.technology\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",body.len());
        socket.write_all(request.as_bytes()).unwrap();
        let mut response=String::new();socket.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"));
        assert!(response.contains("\"state\":\"waiting\""));assert!(!response.contains("user_code"));
        drop(instance);
    }
    #[test] fn live_listener_survives_hours_and_expired_offers_without_extending_codes() {
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();let address=listener.local_addr().unwrap();
        let start=Instant::now();let clock=Arc::new(Mutex::new(start));let worker_clock=Arc::clone(&clock);
        let instance=Discovery::listen_with_clock(listener,"https://visor.technology".into(),Presence::Waiting,
            move||*worker_clock.lock().unwrap()).unwrap();
        let call=|nonce:u64| {
            let body=format!("{{\"nonce\":\"{nonce:064x}\"}}");
            let mut socket=TcpStream::connect(address).unwrap();socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let req=format!("POST {PATH} HTTP/1.1\r\nHost: {HOST}\r\nOrigin: https://visor.technology\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",body.len());
            socket.write_all(req.as_bytes()).unwrap();let mut response=String::new();socket.read_to_string(&mut response).unwrap();response
        };
        assert!(call(1).starts_with("HTTP/1.1 200 OK"));
        let later=start+Duration::from_secs(2*3600);*clock.lock().unwrap()=later;
        instance.paired();assert!(call(2).contains("\"state\":\"paired\""));
        instance.transition(Presence::Pairing{code:"ABCDE-FGHJK".into(),expires:later+Duration::from_secs(300)});
        assert!(call(3).contains("ABCDE-FGHJK"));
        *clock.lock().unwrap()=later+Duration::from_secs(300);
        assert!(call(4).starts_with("HTTP/1.1 410 Gone"));
        instance.transition(Presence::Pairing{code:"KJHGF-EDCBA".into(),expires:later+Duration::from_secs(600)});
        assert!(call(5).contains("KJHGF-EDCBA"));
        instance.paired();*clock.lock().unwrap()=start+Duration::from_secs(24*3600);
        assert!(call(6).contains("\"state\":\"paired\""));
        drop(instance);assert!(TcpListener::bind(address).is_ok());
    }
}
