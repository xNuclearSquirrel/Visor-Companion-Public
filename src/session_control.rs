//! Account pairing lifetime, independent of USB readiness and code rotation.
use crate::json::Json;
use std::{sync::Mutex,time::{Duration,Instant}};
pub const UNPAIRED_LIMIT:Duration=Duration::from_secs(600);
pub struct Budget {since:Option<Instant>,limit:Duration}
impl Budget {
    pub fn new(now:Instant)->Self {Self{since:Some(now),limit:UNPAIRED_LIMIT}}
    #[cfg(test)] pub fn short(now:Instant,limit:Duration)->Self {Self{since:Some(now),limit}}
    pub fn protect(&mut self) {self.since=None;}
    pub fn pending(&mut self,now:Instant) {self.since.get_or_insert(now);}
    pub fn expired(&self,now:Instant)->bool {self.since.is_some_and(|since|now.saturating_duration_since(since)>=self.limit)}
    pub fn remaining(&self,now:Instant)->Option<Duration> {self.since.map(|since|self.limit.saturating_sub(now.saturating_duration_since(since)))}
}
#[derive(Default)]
struct State {paired:bool,protected:bool,paused:bool,offer_id:Option<String>}
pub struct Control {supported:bool,state:Mutex<State>}
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Observation {pub paired:bool,pub pending:bool,pub paused:bool,pub protected:bool}
pub fn activity(value:&Json)->bool {
    value.get("command").is_some_and(|v|!matches!(v,Json::Null)) ||
        value.get("installing_visor")==Some(&Json::Bool(true)) ||
        value.get("operation_active")==Some(&Json::Bool(true))
}
impl Control {
    pub fn new(start:&Json,requested:bool)->Self {Self{supported:requested&&start.get("session_control")==Some(&Json::Num(1.0)),state:Mutex::new(State::default())}}
    pub fn snapshot(&self)->Observation {
        let state=self.state.lock().unwrap();
        Observation{paired:state.paired,pending:false,paused:state.paused,protected:state.protected}
    }
    pub fn retire_idle(&self)->bool {
        // Called only after joining heartbeat and the bounded final state check.
        let mut state=self.state.lock().unwrap();
        if state.paired||state.protected {return false}
        state.paused=true;true
    }
    pub fn observe(&self,value:&Json)->Observation {
        let mut state=self.state.lock().unwrap();
        // An authenticated terminal pause retires this transport. Late replies
        // cannot reopen it or supply another device operation.
        if state.paused {return Observation{paired:false,pending:false,paused:true,protected:false}}
        state.protected|=activity(value);
        let echoed=value.get("session_control")==Some(&Json::Num(1.0));
        let offer=value.get("pairing_offer");
        let nonnull_offer=matches!(offer,Some(Json::Obj(_)));
        if nonnull_offer {
            let id=offer.unwrap().str_at("pairing_id");
            if !id.is_empty() && id.len()<=64 && id.bytes().all(|c|c.is_ascii_alphanumeric()||b"-_".contains(&c)) {
                state.offer_id=Some(id);
            }
        }
        let explicit_paired=if self.supported {echoed && value.str_at("session_state")=="paired"}else{
            offer==Some(&Json::Null) && state.offer_id.as_ref().is_some_and(|id|*id==value.str_at("connection_id")) &&
                ["waiting","checking","ready","unavailable","usb_problem"].contains(&value.str_at("connection_state").as_str())
        };
        if explicit_paired {state.paired=true;state.paused=false;}
        let pending=if self.supported {echoed && value.str_at("session_state")=="pending"}else{nonnull_offer};
        if self.supported && echoed && !state.paired && !state.protected &&
            value.str_at("session_state")=="paused" && value.get("closed")==Some(&Json::Bool(true)) &&
            value.get("reconnect_required")==Some(&Json::Bool(true)) && offer==Some(&Json::Null) &&
            ["pairing_window_expired","capacity_reclaimed"].contains(&value.str_at("pause_reason").as_str()) {
            state.paused=true;
        }
        Observation{paired:state.paired,pending:pending&&!state.paired,paused:state.paused,protected:state.protected}
    }
}
#[cfg(test)] mod tests {
    use super::*;
    fn value(text:&str)->Json {crate::json::parse(text).unwrap()}
    fn new()->Control {Control::new(&value(r#"{"session_control":1}"#),true)}
    fn pause()->Json {value(r#"{"session_control":1,"closed":true,"session_state":"paused","pause_reason":"capacity_reclaimed","reconnect_required":true,"pairing_offer":null}"#)}
    #[test] fn negotiated_pause_is_typed_and_paired_is_monotonic() {
        let c=new();assert!(c.observe(&pause()).paused);
        assert!(c.observe(&value(r#"{"session_control":1,"session_state":"paired","command":{}}"#)).paused);
        let c=new();
        assert!(c.observe(&value(r#"{"session_control":1,"session_state":"paired"}"#)).paired);
        assert!(!c.observe(&pause()).paused);assert!(!c.observe(&value(r#"{"session_state":"pending"}"#)).pending);
        let legacy=Control::new(&value("{}"),true);assert!(!legacy.observe(&pause()).paused);
        let unrequested=Control::new(&value(r#"{"session_control":1}"#),false);assert!(!unrequested.observe(&pause()).paused);
        let c=new();let mut malformed=pause();malformed.set("reconnect_required",Json::Bool(false));assert!(!c.observe(&malformed).paused);
        for field in ["session_control","pause_reason","closed"] {
            let c=new();let mut malformed=pause();malformed.set(field,Json::Null);assert!(!c.observe(&malformed).paused);
        }
    }
    #[test] fn null_offer_from_busy_response_is_never_pairing_evidence() {
        for start in ["{}",r#"{"session_control":1}"#] {
            let c=Control::new(&value(start),true);
            c.observe(&value(r#"{"pairing_offer":{"pairing_id":"test-pair"},"session_state":"pending"}"#));
            assert!(!c.observe(&value(r#"{"pairing_offer":null,"operation_active":false}"#)).paired);
            assert!(!c.observe(&value(r#"{"pairing_offer":null,"connection_id":"wrong","connection_state":"ready"}"#)).paired);
        }
        let c=Control::new(&value("{}"),true);c.observe(&value(r#"{"pairing_offer":{"pairing_id":"test-pair"}}"#));
        assert!(c.observe(&value(r#"{"pairing_offer":null,"connection_id":"test-pair","connection_state":"waiting"}"#)).paired);
    }
    #[test] fn activity_and_recovery_commands_preclude_idle_pause() {
        for text in [r#"{"installing_visor":true}"#,r#"{"operation_active":true}"#,r#"{"command":{"request":{"op":"stock.read"}}}"#] {
            let c=new();assert!(c.observe(&value(text)).protected);assert!(!c.observe(&pause()).paused);
        }
    }
    #[test] fn absolute_budget_spans_retries_and_rotation_but_not_paired_work() {
        let now=Instant::now();let mut b=Budget::new(now);
        for seconds in [1,60,300,599] {b.pending(now+Duration::from_secs(seconds));assert!(!b.expired(now+Duration::from_secs(seconds)));}
        assert!(b.expired(now+UNPAIRED_LIMIT));b.protect();assert!(!b.expired(now+UNPAIRED_LIMIT*10));
        b.pending(now+UNPAIRED_LIMIT*10);assert!(!b.expired(now+UNPAIRED_LIMIT*10));
        assert!(b.expired(now+UNPAIRED_LIMIT*11));
    }
    #[test] fn fresh_pairing_at_deadline_wins_and_late_pending_cannot_downgrade_it() {
        let start=Instant::now();let now=start+UNPAIRED_LIMIT;let mut budget=Budget::new(start);assert!(budget.expired(now));let c=new();
        let paired=c.observe(&value(r#"{"session_control":1,"session_state":"paired","pairing_offer":null}"#));
        if paired.paired {budget.protect();}
        assert!(!budget.expired(now));
        let late=c.observe(&value(r#"{"session_control":1,"session_state":"pending","pairing_offer":{"pairing_id":"test"}}"#));
        assert!(late.paired && !late.pending);assert!(!c.observe(&pause()).paused);
    }
}
