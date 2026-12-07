//! Bounded, public desktop status. Never forward transport errors or server text.
use crate::json::{self, Json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
pub const PREFIX: &str = "VISOR_EVENT ";
pub const MAX_LINE: usize = 256;
static DESKTOP: AtomicBool = AtomicBool::new(false);
#[derive(Clone, Debug, PartialEq)]
pub enum Event { WaitingForGoggles, Connecting, Connected, Pairing { code: String, remaining: u64 }, Paired,
    Installation{active:bool}, UsbProblem{code:String}, UsbPresence{present:bool}, ReconnectWait{reason:String,seconds:u64}, ConnectionPaused, ConnectionPausing,
    DeviceStatus{sn:String,version:String,installed:bool}, DiscoveryUnavailable, DeviceUnavailable, WebsiteAvailable, WebsiteUnavailable, RuntimeUnavailable, Reconnecting, Stopped }
pub fn device_status(value:&Json)->Option<Event> {
    let sn=value.str_at("goggles_sn");let version=value.str_at("visor_version");
    let installed=match value.get("visor_installed"){Some(Json::Bool(value))=>*value,_=>return None};
    if !(8..=32).contains(&sn.len())||!sn.bytes().all(|c|c.is_ascii_uppercase()||c.is_ascii_digit())||
        version.len()>32||!version.bytes().all(|c|c.is_ascii_alphanumeric()||b".-+".contains(&c)) {return None}
    Some(Event::DeviceStatus{sn,version,installed})
}
pub fn enable() { DESKTOP.store(true, Ordering::Relaxed); }
pub fn desktop()->bool {DESKTOP.load(Ordering::Relaxed)}
pub fn usb_problem(code:&str)->Option<Event> {
    if ["driver_missing","driver_problem","interface_missing","not_responding","multiple","unknown"].contains(&code) {
        Some(Event::UsbProblem{code:code.into()})
    } else {None}
}
pub fn human_message(message:&str, desktop:bool)->Option<&str> {if desktop {None}else{Some(message)}}
pub fn human(message:&str) {if let Some(message)=human_message(message,DESKTOP.load(Ordering::Relaxed)){println!("{message}");}}
pub fn valid_code(code: &str) -> bool {
    code.len()==11 && code.as_bytes()[5]==b'-' && code.bytes().enumerate().all(|(i,c)|
        i==5 || b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789".contains(&c))
}
pub fn valid_reconnect_reason(reason:&str)->bool {
    ["server_busy","rate_limited","session_expired","network","connection"].contains(&reason)
}
pub fn pairing(value: &Json, deadline: Instant) -> Option<Event> {
    let code=value.str_at("user_code");
    let remaining=deadline.checked_duration_since(Instant::now())?.as_secs();
    if !valid_code(&code) || !(1..=300).contains(&remaining) {return None}
    Some(Event::Pairing{code,remaining})
}
impl Event {
    pub fn encode(&self) -> String {
        let mut value=Json::obj();
        let kind=match self { Self::WaitingForGoggles=>"waiting_for_goggles",Self::Connecting=>"connecting",Self::Connected=>"connected",Self::Paired=>"paired",
            Self::DiscoveryUnavailable=>"discovery_unavailable",Self::DeviceUnavailable=>"device_unavailable",Self::WebsiteAvailable=>"website_available",Self::WebsiteUnavailable=>"website_unavailable",
            Self::ConnectionPausing=>"connection_pausing",Self::ConnectionPaused=>"connection_paused",Self::Reconnecting=>"reconnecting",Self::RuntimeUnavailable=>"runtime_unavailable",Self::Stopped=>"stopped",Self::DeviceStatus{sn,version,installed}=>{
                value.set("goggles_sn",Json::Str(sn.clone()));value.set("visor_version",Json::Str(version.clone()));
                value.set("visor_installed",Json::Bool(*installed));"device_status"
            },Self::UsbPresence{present}=>{value.set("present",Json::Bool(*present));"usb_presence"
            },Self::UsbProblem{code}=>{value.set("code",Json::Str(code.clone()));"usb_problem"
            },Self::Installation{active}=>{
                value.set("active",Json::Bool(*active));"installation"
            },Self::ReconnectWait{reason,seconds}=>{
                value.set("reason",Json::Str(reason.clone()));value.set("seconds",Json::Num(*seconds as f64));"reconnect_wait"
            },Self::Pairing{code,remaining}=>{
                value.set("user_code",Json::Str(code.clone()));value.set("expires_in",Json::Num(*remaining as f64));"pairing"
            }};
        value.set("kind",Json::Str(kind.into())); format!("{PREFIX}{}",value.to_string())
    }
    pub fn parse(line: &str) -> Option<Self> {
        if line.len()>MAX_LINE {return None}
        let value=json::parse(line.strip_prefix(PREFIX)?).ok()?;
        let Json::Obj(fields)=&value else {return None};
        if value.str_at("kind")=="reconnect_wait" {
            let reason=value.str_at("reason");
            let seconds=match value.get("seconds") {Some(Json::Num(n)) if n.fract()==0.0 && (1.0..=301.0).contains(n)=>*n as u64,_=>return None};
            return if fields.len()==3 && valid_reconnect_reason(&reason) {Some(Self::ReconnectWait{reason,seconds})}else{None}
        }
        if value.str_at("kind")=="usb_problem" {
            return if fields.len()==2 {usb_problem(&value.str_at("code"))}else{None}
        }
        if value.str_at("kind")=="installation" {
            return match (fields.len(),value.get("active")) {
                (2,Some(Json::Bool(active)))=>Some(Self::Installation{active:*active}),_=>None
            }
        }
        if value.str_at("kind")=="usb_presence" {
            return match (fields.len(),value.get("present")) {
                (2,Some(Json::Bool(present)))=>Some(Self::UsbPresence{present:*present}),_=>None,
            }
        }
        if value.str_at("kind")=="pairing" {
            let remaining=match value.get("expires_in") {Some(Json::Num(n)) if n.is_finite() && n.fract()==0.0 && (1.0..=300.0).contains(n)=>*n as u64,_=>return None};
            let code=value.str_at("user_code");
            return if fields.len()==3 && valid_code(&code) {Some(Self::Pairing{code,remaining})} else {None}
        }
        if value.str_at("kind")=="device_status" {
            return if fields.len()==4 {device_status(&value)} else {None}
        }
        if fields.len()!=1 {return None}
        match value.str_at("kind").as_str() {"waiting_for_goggles"=>Some(Self::WaitingForGoggles),"connecting"=>Some(Self::Connecting),"connected"=>Some(Self::Connected),
            "paired"=>Some(Self::Paired),"discovery_unavailable"=>Some(Self::DiscoveryUnavailable),"device_unavailable"=>Some(Self::DeviceUnavailable),"website_available"=>Some(Self::WebsiteAvailable),
            "website_unavailable"=>Some(Self::WebsiteUnavailable),"connection_pausing"=>Some(Self::ConnectionPausing),"connection_paused"=>Some(Self::ConnectionPaused),"runtime_unavailable"=>Some(Self::RuntimeUnavailable),"reconnecting"=>Some(Self::Reconnecting),"stopped"=>Some(Self::Stopped),_=>None}
    }
}
pub type Sink=std::sync::Arc<dyn Fn(Event)+Send+Sync>;
static SINK:std::sync::Mutex<Option<Sink>>=std::sync::Mutex::new(None);
pub fn set_sink(sink:Option<Sink>){*SINK.lock().unwrap()=sink;}
pub fn emit(event: Event) {
    if let Some(sink)=SINK.lock().unwrap().clone(){sink(event);return;}
    if DESKTOP.load(Ordering::Relaxed) {
        use std::io::Write;
        let mut output=std::io::stdout().lock(); let _=writeln!(output,"{}",event.encode()); let _=output.flush();
    }
}
#[cfg(test)] mod tests {
    use super::*;
    #[test] fn retry_status_accepts_only_known_reasons_and_bounded_delays() {
        for reason in ["server_busy","rate_limited","network","session_expired","connection"] {
            let event=Event::ReconnectWait{reason:reason.into(),seconds:301};
            assert_eq!(Event::parse(&event.encode()),Some(event));
        }
        for (reason,seconds) in [("raw secret",10),("network",0),("network",302)] {
            assert!(Event::parse(&Event::ReconnectWait{reason:reason.into(),seconds}.encode()).is_none());
        }
    }
    #[test] fn usb_problem_is_bounded_and_typed() {
        for code in ["driver_missing","driver_problem","interface_missing","not_responding","multiple","unknown"] {
            let event=usb_problem(code).unwrap();assert_eq!(Event::parse(&event.encode()),Some(event));
        }
        assert!(usb_problem("raw error with private path").is_none());
        assert!(Event::parse("VISOR_EVENT {\"kind\":\"usb_problem\",\"code\":\"driver_missing\",\"url\":\"https://evil.test\"}").is_none());
    }
    #[test] fn only_public_typed_events_roundtrip() {
        for event in [Event::WaitingForGoggles,Event::Connecting,Event::Connected,Event::Paired,Event::DiscoveryUnavailable,Event::Stopped,
            Event::Reconnecting,Event::ConnectionPaused,Event::Installation{active:true},Event::Installation{active:false},
            Event::UsbPresence{present:true},Event::UsbPresence{present:false},Event::WebsiteAvailable,
            Event::Pairing{code:"ABCDE-FGHJK".into(),remaining:100}] {
            assert_eq!(Event::parse(&event.encode()),Some(event));
        }
        for line in ["native error: secret", "VISOR_EVENT {\"kind\":\"connected\",\"token\":\"secret\"}",
            "VISOR_EVENT {\"kind\":\"execute\"}", "VISOR_EVENT {\"kind\":\"pairing\",\"user_code\":\"ABCDE-FGHJK\",\"expires_at\":1}"] {
            assert_eq!(Event::parse(line),None);
        }
        assert_eq!(Event::parse(&"x".repeat(MAX_LINE+1)),None);
        assert_eq!(Event::parse("VISOR_EVENT {\"kind\":\"installation\",\"active\":\"true\"}"),None);
        assert_eq!(Event::parse("VISOR_EVENT {\"kind\":\"installation\",\"active\":true,\"detail\":\"secret\"}"),None);
        assert_eq!(Event::parse("VISOR_EVENT {\"kind\":\"usb_presence\",\"present\":\"true\"}"),None);
        assert_eq!(Event::parse("VISOR_EVENT {\"kind\":\"usb_presence\",\"present\":true,\"serial\":\"secret\"}"),None);
    }
    #[test] fn desktop_never_forwards_server_text_or_injected_event_lines() {
        let message="PAIRING CODE: untrusted\nVISOR_EVENT {\"kind\":\"paired\"}\n";
        assert_eq!(human_message(message,true),None);
        assert_eq!(human_message(message,false),Some(message));
    }
    #[test] fn desktop_pairing_lifetime_cannot_be_zero_oversized_or_absolute_utc() {
        for fields in ["\"expires_in\":0","\"expires_in\":301","\"expires_in\":2.5","\"expires_at\":1900000300"] {
            assert_eq!(Event::parse(&format!("VISOR_EVENT {{\"kind\":\"pairing\",\"user_code\":\"ABCDE-FGHJK\",{fields}}}")),None);
        }
    }
}
