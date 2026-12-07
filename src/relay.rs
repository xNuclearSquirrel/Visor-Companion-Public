use crate::{http,json::{self,Json}};
use std::time::{Duration,Instant};
use std::sync::{Arc,Mutex};

fn upload_snapshot()->Option<[u64;4]>{
    #[cfg(any(windows,target_os="macos"))] {
        extern "C" {fn visor_relay_upload_progress(output:*mut u64,capacity:u32)->i32;}
        let mut value=[0u64;4];
        if unsafe{visor_relay_upload_progress(value.as_mut_ptr(),4)}==4 {Some(value)}else{None}
    }
    #[cfg(not(any(windows,target_os="macos")))] {None}
}
#[derive(Clone)]
struct TransferContext {command:String,baseline:u64,total:u64}
impl TransferContext {
    fn message(&self,value:[u64;4])->Option<Json>{
        if value[0]<=self.baseline||value[3]!=1||value[2]!=self.total||
           self.total==0||self.total>128*1024*1024||value[1]>=self.total{return None}
        let mut progress=Json::obj();progress.set("command_id",Json::Str(self.command.clone()));
        progress.set("completed",Json::Num(value[1] as f64));progress.set("total",Json::Num(value[2] as f64));
        Some(progress)
    }
}
struct TransferScope {context:Arc<Mutex<Option<TransferContext>>>,command:String}
impl Drop for TransferScope {
    fn drop(&mut self){if let Ok(mut value)=self.context.lock(){
        if value.as_ref().is_some_and(|item|item.command==self.command){*value=None;}
    }}
}

pub fn invoke(request:&Json)->Result<Json,String>{
    let started=Instant::now();
    let op=request.str_at("op");
    if crate::cancellation::requested() && !["close","usb.release","stock.stage.abort"].contains(&op.as_str()){return Err("connection cancelled".into());}
    crate::connection_log::record(crate::connection_log::Step::NativeStart,&op,Duration::ZERO,0,Duration::ZERO);
    struct Finish<'a>(&'a str,Instant);
    impl Drop for Finish<'_>{fn drop(&mut self){crate::connection_log::record(crate::connection_log::Step::NativeEnd,self.0,self.1.elapsed(),0,Duration::ZERO);}}
    let _finish=Finish(&op,started);
    #[cfg(any(windows,target_os="macos"))] {
        extern "C" {fn visor_relay_invoke(input:*const u8,length:u32)->i32;fn visor_relay_read(output:*mut u8,capacity:u32)->i32;}
        let text=request.to_string();if text.len()>12*1024*1024{return Err("transport request exceeds bound".into())}
        let size=unsafe{visor_relay_invoke(text.as_ptr(),text.len() as u32)};
        if size<0||size as usize>36*1024*1024{return Err("transport response exceeds bound".into())}
        let mut bytes=vec![0u8;size as usize];
        let read=unsafe{visor_relay_read(bytes.as_mut_ptr(),bytes.len() as u32)};
        if read!=size{return Err("transport result read failed; operation is not retried".into())}
        json::parse(std::str::from_utf8(&bytes).map_err(|_|"transport encoding failed")?)
    }
    #[cfg(not(any(windows,target_os="macos")))] {let _=request;Err("real transport currently requires Windows x64 or macOS".into())}
}
pub fn local(op:&str)->Result<Json,String>{
    let mut request=Json::obj();request.set("op",Json::Str(op.into()));let response=invoke(&request)?;
    if response.get("ok")!=Some(&Json::Bool(true)){return Err(response.str_at("error"))}
    response.get("result").cloned().ok_or("transport result omitted".into())
}
#[derive(Debug)]
struct RelayError {message:String,retry_after:Option<Duration>,reason:&'static str}
impl From<String> for RelayError {
    fn from(message:String)->Self {Self{message,retry_after:None,reason:"connection"}}
}
impl From<&str> for RelayError {
    fn from(message:&str)->Self {message.to_owned().into()}
}
impl std::fmt::Display for RelayError {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {self.message.fmt(f)}
}
fn rejected_relay(status:u16,body:&str)->String{
    if status==429 {
        let code=json::parse(body).ok().and_then(|v|v.get("error").cloned()).map(|e|e.str_at("code")).unwrap_or_default();
        if code=="relay_busy" {return "Server is busy. Keep Companion open; it will retry automatically.".into();}
        if code=="rate_limited" {return "Connection attempts are temporarily paused. Companion will retry automatically.".into();}
    }
    if status==409 && json::parse(body).ok()
        .and_then(|body|body.get("error").cloned())
        .is_some_and(|error|error.str_at("code")=="relay_lost") {
        return "Companion connection expired. Restart it and inspect the goggles before another action.".into();
    }
    format!("website refused relay ({status})")
}
fn post(server:&str,path:&str,body:&Json,token:Option<&str>)->Result<(Json,Option<http::ResponseTiming>),RelayError>{
    let response=(if let Some(token)=token{http::post_companion_json(server,path,&body.to_string(),token)}
        else{http::post_json(server,path,&body.to_string())})
        .map_err(|message|RelayError{message,retry_after:None,reason:"network"})?;
    if response.status!=200{return Err(RelayError{message:rejected_relay(response.status,&response.body),retry_after:response.retry_after,
        reason:rejection_reason(response.status,&response.body)})}
    Ok((json::parse(&response.body)?,response.timing))
}
fn rejection_reason(status:u16,body:&str)->&'static str {
    let code=json::parse(body).ok().and_then(|v|v.get("error").cloned()).map(|v|v.str_at("code")).unwrap_or_default();
    match (status,code.as_str()) {
        (429,"relay_busy")| (503,_)=>"server_busy",(429,"rate_limited")=>"rate_limited",
        (401,"invalid_relay")|(409,"relay_lost")=>"session_expired",_=>"connection",
    }
}

#[cfg(test)]
mod tests {
    use super::{rejected_relay,Heartbeat};
    fn completing_on_join(control:std::sync::Arc<crate::session_control::Control>,response:&str)->Heartbeat {
        use std::sync::{Arc,Mutex,atomic::AtomicBool,mpsc};
        let response=crate::json::parse(response).unwrap();let (stop,waiting)=mpsc::channel();
        let thread=std::thread::spawn(move || {waiting.recv().unwrap();control.observe(&response);});
        Heartbeat{stop,thread:Some(thread),interrupted:Arc::new(AtomicBool::new(false)),
            transfer:Arc::new(Mutex::new(None)),active:Arc::new(AtomicBool::new(true))}
    }
    #[test]
    fn late_terminal_alive_wins_over_every_error_exit_during_join() {
        for error in ["poll 503","invalid command from question-mark exit"] {
            let control=std::sync::Arc::new(crate::session_control::Control::new(&crate::json::parse(r#"{"session_control":1}"#).unwrap(),true));
            let heartbeat=completing_on_join(control.clone(),r#"{"session_control":1,"session_state":"paused","closed":true,"reconnect_required":true,"pause_reason":"capacity_reclaimed","pairing_offer":null}"#);
            // The thread cannot publish pause until settle drops and joins it.
            assert!(!control.snapshot().paused);
            assert!(super::settle_connected(Err(error.into()),heartbeat,&control,"invalid-origin-must-not-be-called","test",
                &mut crate::session_control::Budget::new(std::time::Instant::now())).unwrap());
            assert!(control.snapshot().paused);
        }
    }
    #[test]
    fn paired_alive_during_join_preserves_the_same_bearer_instead_of_local_pause() {
        let control=std::sync::Arc::new(crate::session_control::Control::new(&crate::json::parse(r#"{"session_control":1}"#).unwrap(),true));
        let heartbeat=completing_on_join(control.clone(),r#"{"session_control":1,"session_state":"paired"}"#);
        assert!(!super::settle_connected(Ok(()),heartbeat,&control,"invalid-origin-must-not-be-called","test",
            &mut crate::session_control::Budget::new(std::time::Instant::now())).unwrap());
        assert!(control.snapshot().paired && !control.snapshot().paused);
    }
    #[test]
    fn error_during_join_updates_budget_only_for_final_paired_or_protected() {
        use crate::session_control::{Budget,Control,UNPAIRED_LIMIT};
        use std::{sync::Arc,time::{Instant,Duration}};
        for (response,renewed) in [
            (r#"{"session_control":1,"session_state":"paired"}"#,true),
            (r#"{"operation_active":true}"#,true),(r#"{"session_control":1,"session_state":"pending"}"#,false),
        ] {
            let control=Arc::new(Control::new(&crate::json::parse(r#"{"session_control":1}"#).unwrap(),true));
            let start=Instant::now();let now=start+UNPAIRED_LIMIT+Duration::from_secs(1);let mut budget=Budget::new(start);
            let heartbeat=completing_on_join(control.clone(),response);
            let result=super::settle_connected(Err("poll failed".into()),heartbeat,&control,
                "invalid-origin-must-not-be-called","test",&mut budget);
            assert_eq!(result.unwrap_err().message,"poll failed"); // Normal error/recovery, never replay.
            let retry_at=now;budget.pending(retry_at); // Same transition as outer loop, using the test clock.
            assert_eq!(budget.remaining(retry_at),Some(if renewed {UNPAIRED_LIMIT}else{Duration::ZERO}));
            budget.pending(retry_at+Duration::from_secs(5));
            assert_eq!(budget.remaining(retry_at+Duration::from_secs(5)),Some(if renewed {UNPAIRED_LIMIT-Duration::from_secs(5)}else{Duration::ZERO}));
        }
    }
    #[test]
    #[cfg(windows)]
    fn ambiguous_old_server_busy_envelopes_cannot_extend_idle_budget_forever() {
        use std::{io::{Read,Write},net::TcpListener,time::{Instant,Duration,SystemTime,UNIX_EPOCH},sync::mpsc};
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();let origin=format!("http://{}",listener.local_addr().unwrap());
        let server=std::thread::spawn(move || {
            let mut polls=0;let mut starts=0;
            loop {
                let (mut socket,_)=listener.accept().unwrap();let mut incoming=[0u8;4096];let count=socket.read(&mut incoming).unwrap();
                let request=std::str::from_utf8(&incoming[..count]).unwrap();let alive=request.starts_with("POST /v1/relay/alive ");
                let body=if request.starts_with("POST /v1/relay/start ") {starts+=1;r#"{"relay_token":"synthetic"}"#.to_string()}
                else if alive {"{}".to_string()}else{
                    polls+=1;if polls==1 {format!(r#"{{"pairing_offer":{{"pairing_id":"synthetic","user_code":"ABCDE-FGHJK","expires_at":{}}},"operation_active":false}}"#,
                        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()+240)}else{r#"{"pairing_offer":null,"operation_active":false}"#.into()}
                };
                write!(socket,"HTTP/1.1 200 OK\r\nDate: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",httpdate::fmt_http_date(SystemTime::now()),body.len()).unwrap();
                if alive {assert_eq!(starts,1);assert!(polls>=2);break}
            }listener
        });
        let (done,result)=mpsc::channel();std::thread::spawn(move||{let _=done.send(super::connect_with_budget(&origin,
            crate::session_control::Budget::short(Instant::now(),Duration::from_secs(2))));});
        assert!(result.recv_timeout(Duration::from_secs(8)).unwrap().is_ok());let listener=server.join().unwrap();
        listener.set_nonblocking(true).unwrap();assert!(listener.accept().is_err());
    }
    #[test]
    #[cfg(windows)]
    fn previously_paired_then_all_start_refusals_get_one_new_absolute_budget() {
        use std::{io::{Read,Write},net::TcpListener,time::{Instant,Duration},sync::mpsc};
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();let origin=format!("http://{}",listener.local_addr().unwrap());
        let server=std::thread::spawn(move || {
            let mut starts=0;let mut polls=0;
            for _ in 0..4 {
                let (mut socket,_)=listener.accept().unwrap();let mut incoming=[0u8;4096];let count=socket.read(&mut incoming).unwrap();
                let request=std::str::from_utf8(&incoming[..count]).unwrap();
                let (status,body)=if request.starts_with("POST /v1/relay/start ") {
                    starts+=1;if starts==1 {(200,r#"{"relay_token":"synthetic","session_control":1}"#)}else{(503,"{}")}
                }else{assert!(request.starts_with("POST /v1/relay/poll "));polls+=1;
                    if polls==1 {(200,r#"{"session_control":1,"session_state":"paired","pairing_offer":null,"operation_active":false}"#)}else{(503,"{}")}};
                let retry=if starts==2 {"Retry-After: 300\r\n"}else{""};
                write!(socket,"HTTP/1.1 {status} Test\r\n{retry}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
            assert_eq!((starts,polls),(2,2));listener
        });
        let (done,result)=mpsc::channel();
        std::thread::spawn(move || {let _=done.send(super::connect_with_budget(&origin,
            crate::session_control::Budget::short(Instant::now(),Duration::from_secs(3))));});
        assert!(result.recv_timeout(Duration::from_secs(9)).unwrap().is_ok());
        let listener=server.join().unwrap();listener.set_nonblocking(true).unwrap();assert!(listener.accept().is_err());
    }
    #[test]
    fn rejection_status_never_forwards_server_messages() {
        assert_eq!(super::rejection_reason(429,r#"{"error":{"code":"relay_busy","message":"private"}}"#),"server_busy");
        assert_eq!(super::rejection_reason(429,r#"{"error":{"code":"rate_limited"}}"#),"rate_limited");
        assert_eq!(super::rejection_reason(409,r#"{"error":{"code":"relay_lost"}}"#),"session_expired");
        assert_eq!(super::rejection_reason(409,"secret"),"connection");
    }
    #[test]
    #[cfg(windows)]
    fn no_token_capacity_refusal_pauses_at_budget_without_another_start() {
        use std::{io::{Read,Write},net::TcpListener,time::{Instant,Duration}};
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();
        let origin=format!("http://{}",listener.local_addr().unwrap());
        let server=std::thread::spawn(move || {
            let (mut socket,_)=listener.accept().unwrap();let mut incoming=[0u8;4096];let count=socket.read(&mut incoming).unwrap();
            assert!(std::str::from_utf8(&incoming[..count]).unwrap().starts_with("POST /v1/relay/start "));
            socket.write_all(b"HTTP/1.1 503 Busy\r\nRetry-After: 300\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").unwrap();
            listener
        });
        let started=Instant::now();let budget=crate::session_control::Budget::short(started,Duration::from_secs(2));
        assert!(super::connect_with_budget(&origin,budget).is_ok());
        assert!(started.elapsed()<Duration::from_secs(5));
        let listener=server.join().unwrap();listener.set_nonblocking(true).unwrap();
        assert_eq!(listener.accept().err().unwrap().kind(),std::io::ErrorKind::WouldBlock);
    }
    #[test]
    fn stock_identity_is_a_supported_relay_operation() {
        use crate::json::Json;
        let mut request=Json::obj();request.set("op",Json::Str("stock.identity".into()));
        request.set("production_sn",Json::Str("ABC123".into()));
        let mut command=Json::obj();command.set("id",Json::Str("identity-once".into()));
        let now=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        command.set("expires_at",Json::Num((now+45) as f64));command.set("request",request);
        let clock=crate::http::ResponseTiming::from_date(
            &httpdate::fmt_http_date(std::time::UNIX_EPOCH+std::time::Duration::from_secs(now)),
            std::time::Instant::now()).unwrap();
        assert!(super::validate(&command,"",Some(&clock)).is_ok());
        assert!(super::validate(&command,"identity-once",Some(&clock)).is_err());
        assert!(super::validate(&command,"",None).is_err());
    }
    #[cfg(any(windows,target_os="macos"))]
    #[test]
    fn idle_progress_export_reads_only_host_memory() {
        let snapshot=super::upload_snapshot().expect("native progress ABI");
        assert_eq!(snapshot[3],0);
    }
    #[test]
    fn transfer_progress_is_current_command_bound_and_never_terminal() {
        let context=super::TransferContext{command:"one-command".into(),baseline:7,total:1000};
        let value=context.message([8,400,1000,1]).unwrap();
        assert_eq!(value.str_at("command_id"),"one-command");
        assert_eq!(value.get("completed"),Some(&crate::json::Json::Num(400.0)));
        for snapshot in [[7,400,1000,1],[8,400,999,1],[8,1000,1000,1],[8,400,1000,0]] {
            assert!(context.message(snapshot).is_none());
        }
    }
    #[test]
    fn transfer_scope_retirement_cannot_clear_a_newer_command() {
        let context=std::sync::Arc::new(std::sync::Mutex::new(Some(super::TransferContext{
            command:"new".into(),baseline:1,total:100})));
        drop(super::TransferScope{context:context.clone(),command:"old".into()});
        assert!(context.lock().unwrap().is_some());
        drop(super::TransferScope{context:context.clone(),command:"new".into()});
        assert!(context.lock().unwrap().is_none());
    }
    #[test]
    fn large_plugin_transfer_progress_keeps_bounds_and_command_identity() {
        for total in [84_603_253,128*1024*1024] {
            let context=super::TransferContext{command:"font-upload".into(),baseline:7,total};
            let value=context.message([8,total-1,total,1]).unwrap();
            assert_eq!(value.str_at("command_id"),"font-upload");
            assert!(context.message([8,total,total,1]).is_none());
            assert!(context.message([8,1,total-1,1]).is_none());
        }
        let total=128*1024*1024+1;
        let context=super::TransferContext{command:"oversize".into(),baseline:7,total};
        assert!(context.message([8,1,total,1]).is_none());
    }
    #[test]
    fn session_heartbeat_runs_without_usb_commands_and_stops_on_drop() {
        let (sent,received)=std::sync::mpsc::channel();
        let heartbeat=Heartbeat::spawn(std::time::Duration::from_millis(5),move || {let _=sent.send(());});
        for _ in 0..3 {received.recv_timeout(std::time::Duration::from_secs(1)).unwrap();}
        drop(heartbeat);
        while received.try_recv().is_ok() {}
        assert!(received.recv_timeout(std::time::Duration::from_millis(30)).is_err());
    }

    #[test]
    fn real_http_heartbeats_continue_while_poll_response_is_stalled() {
        use std::{io::{Read,Write},net::TcpListener,sync::{Arc,atomic::{AtomicUsize,Ordering}},time::Duration};
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();
        let address=listener.local_addr().unwrap();let server=format!("http://{address}");
        let beats=Arc::new(AtomicUsize::new(0));let observed=beats.clone();
        let serving=std::thread::spawn(move || {
            let mut workers=Vec::new();
            // A delayed poll and the first two independent heartbeats.
            for _ in 0..3 {
                let (mut socket,_)=listener.accept().unwrap();let observed=observed.clone();
                workers.push(std::thread::spawn(move || {
                    socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                    let mut request=[0u8;4096];let count=socket.read(&mut request).unwrap();
                    let poll=std::str::from_utf8(&request[..count]).unwrap().starts_with("POST /v1/relay/poll ");
                    if poll {std::thread::sleep(Duration::from_secs(7));}else{observed.fetch_add(1,Ordering::SeqCst);}
                    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").unwrap();
                }));
            }
            for worker in workers {worker.join().unwrap();}
        });
        let heartbeat=Heartbeat::start(server.clone(),"synthetic-token".into());
        let result=super::post(&server,"/v1/relay/poll",&crate::json::Json::obj(),Some("synthetic-token"));
        assert!(result.is_ok());assert_eq!(beats.load(Ordering::SeqCst),2);
        drop(heartbeat);serving.join().unwrap();
    }

    #[test]
    fn expired_relay_requires_restart_and_never_promises_replay() {
        let error=rejected_relay(409,r#"{"error":{"code":"relay_lost","message":"expired"}}"#);
        assert!(error.contains("Restart") && error.contains("inspect"));
        assert_eq!(rejected_relay(409,r#"{"error":{"code":"receipt_required"}}"#),
                   "website refused relay (409)");
        assert!(rejected_relay(429,r#"{"error":{"code":"relay_busy","message":"private"}}"#).starts_with("Server is busy."));
        assert!(!rejected_relay(429,r#"{"error":{"code":"rate_limited","message":"private"}}"#).contains("private"));
    }

}
fn deadline(value:&Json,timing:Option<&http::ResponseTiming>,maximum:u64)->Result<Instant,String>{
    let expires=match value.get("expires_at"){Some(Json::Num(value)) if value.is_finite()&&*value>=0.0&&value.fract()==0.0=>*value as u64,_=>return Err("invalid relay deadline".into())};
    timing.ok_or("website response timing unavailable")?.deadline(expires,maximum)
}
pub fn validate(command:&Json,previous:&str,timing:Option<&http::ResponseTiming>)->Result<Instant,String>{
    let id=command.str_at("id");
    if id.is_empty()||id==previous||id.len()>64||!id.bytes().all(|c|c.is_ascii_alphanumeric()||c==b'-'){
        return Err("invalid or repeated relay command".into())
    }
    let op=command.get("request").ok_or("relay request omitted")?.str_at("op");
    if !["usb.presence","usb.bind","usb.diagnostics","usb.release","bulk.open","bulk.exchange","bulk.close","duml.send",
          "stock.stage.begin","stock.stage.chunk","stock.stage.commit","stock.stage.abort",
          "stock.read","stock.discard","stock.stage.small","stock.bootstrap.launch","stock.identity"].contains(&op.as_str()){
        return Err("unsupported transport primitive".into())
    }
    // The bounded native file upload can run for ten minutes. Allow its final
    // acknowledgement to arrive without extending unrelated USB operations.
    let maximum=if op=="stock.stage.commit" {630} else {310};
    Ok(deadline(command,timing,maximum)?)
}
struct Close;
impl Drop for Close{fn drop(&mut self){let _=local("close");}}
// One heartbeat spans the entire session, including host observation, HTTP
// polling and server-side computation between USB requests.
struct Heartbeat {
    stop: std::sync::mpsc::Sender<()>,
    thread: Option<std::thread::JoinHandle<()>>,
    interrupted:std::sync::Arc<std::sync::atomic::AtomicBool>,
    transfer:Arc<Mutex<Option<TransferContext>>>,
    active:Arc<std::sync::atomic::AtomicBool>,
}
impl Heartbeat {
    fn start(server:String, token:String)->Self {
        Self::start_control(server,token,Arc::new(crate::session_control::Control::new(&Json::obj(),false)))
    }
    fn start_control(server:String, token:String, control:Arc<crate::session_control::Control>)->Self {
        let interrupted=std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let notice=interrupted.clone();
        let transfer=Arc::new(Mutex::new(None::<TransferContext>));
        let updates=transfer.clone();
        let active=Arc::new(std::sync::atomic::AtomicBool::new(true));
        let activity=active.clone();
        let mut last_beat=Instant::now();
        let mut heartbeat=Self::spawn(Duration::from_secs(3), move || {
            if control.snapshot().paused {return;}
            if !crate::polling::heartbeat_due(activity.load(std::sync::atomic::Ordering::Relaxed),last_beat.elapsed()) {return;}
            last_beat=Instant::now();
            // A transient failed heartbeat changes display only, never replay.
            let mut body=Json::obj();
            let context=updates.lock().ok().and_then(|value|value.clone());
            if let Some(progress)=context.and_then(|context|upload_snapshot().and_then(|snapshot|context.message(snapshot))){
                body.set("transfer_progress",progress);
            }
            if control.snapshot().paused {return;}
            match post(&server,"/v1/relay/alive",&body,Some(&token)) {
                Err(_)=>{crate::events::emit(crate::events::Event::WebsiteUnavailable);
                    notice.store(true,std::sync::atomic::Ordering::Relaxed);},
                Ok((value,_))=>{if control.observe(&value).paused {crate::events::emit(crate::events::Event::ConnectionPausing);}
                    else {crate::events::emit(crate::events::Event::WebsiteAvailable);}},
            }
        });
        heartbeat.interrupted=interrupted;
        heartbeat.transfer=transfer;
        heartbeat.active=active;
        heartbeat
    }
    fn spawn(interval:Duration, mut beat:impl FnMut()+Send+'static)->Self {
        let (stop, receiver)=std::sync::mpsc::channel();
        let thread=std::thread::spawn(move || {
            while receiver.recv_timeout(interval)==Err(std::sync::mpsc::RecvTimeoutError::Timeout) {if crate::cancellation::requested(){break}beat();}
        });
        Self{stop,thread:Some(thread),interrupted:std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),transfer:Arc::new(Mutex::new(None)),active:Arc::new(std::sync::atomic::AtomicBool::new(true))}
    }
    fn track_transfer(&self,request:&Json,command:&str)->Option<TransferScope>{
        if request.get("progress_version")!=Some(&Json::Num(1.0)){return None}
        let total=match request.str_at("op").as_str(){
            "stock.stage.commit"=>match request.get("size"){
                Some(Json::Num(value)) if value.is_finite()&&*value>0.0&&value.fract()==0.0&&*value<=128.0*1024.0*1024.0=>*value as u64,_=>return None},
            "stock.stage.small"=>(request.str_at("hex").len()/2) as u64,
            _=>return None,
        };
        let baseline=upload_snapshot()?[0];
        *self.transfer.lock().ok()?=Some(TransferContext{command:command.into(),baseline,total});
        Some(TransferScope{context:self.transfer.clone(),command:command.into()})
    }
}
impl Drop for Heartbeat {
    fn drop(&mut self){let _=self.stop.send(());if let Some(thread)=self.thread.take(){let _=thread.join();}}
}
fn presence_event(value:Option<&Json>)->crate::events::Event {
    let present=value.is_some_and(|value|matches!(value.get("count"),
        Some(Json::Num(count)) if count.is_finite() && *count>0.0));
    crate::events::Event::UsbPresence{present}
}
fn report_usb_presence() {
    // Enumeration only: no binding, device command, account or installation authority.
    crate::events::emit(presence_event(local("usb.presence").ok().as_ref()));
}
fn wait_reconnect(delay:Duration,budget:&crate::session_control::Budget) {
    let deadline=Instant::now()+delay;
    loop {
        if crate::cancellation::requested(){return}
        if budget.expired(Instant::now()) || crate::cancellation::requested() {break;}
        report_usb_presence();
        let Some(remaining)=deadline.checked_duration_since(Instant::now()) else {break};
        crate::cancellation::wait(remaining.min(Duration::from_secs(2)).min(budget.remaining(Instant::now()).unwrap_or(remaining)));
    }
}
fn pause_connection(discovery:Option<&crate::discovery::Discovery>)->Result<(),String> {
    // Called after connect_once has dropped its heartbeat and native handles.
    if let Some(listener)=discovery {listener.paused();}
    crate::events::emit(crate::events::Event::ConnectionPaused);
    crate::events::human("Connection paused. Run Companion again when you are ready to connect.");
    if !crate::events::desktop() {return Ok(())}
    // The GUI Reconnect action replaces this idle process with one new generation.
    // No HTTP requests, account binding or USB commands occur while parked.
    while !crate::cancellation::requested(){report_usb_presence();crate::cancellation::wait(Duration::from_secs(2));}Ok(())
}
pub fn connect(server:&str)->Result<(),String>{
    let mut budget=crate::session_control::Budget::new(Instant::now());
    // macOS desktop needs its own Reconnect UI before opting into this protocol.
    if !cfg!(windows) {budget.protect();}
    connect_with_budget(server,budget)
}
fn connect_with_budget(server:&str,mut budget:crate::session_control::Budget)->Result<(),String>{
    http::origin(server)?;
    let mut retry_attempt=0;
    let mut discovery:Option<crate::discovery::Discovery>=None;
    loop {
        if crate::cancellation::requested(){return Ok(())}
        if budget.expired(Instant::now()) {return pause_connection(discovery.as_ref())}
        if discovery.as_ref().is_some_and(|listener|!listener.is_running()) {discovery=None;}
        if discovery.is_none() {
            discovery=match crate::discovery::Discovery::start(server) {
                Ok(listener)=>Some(listener),Err(error)=>{
                    crate::events::emit(crate::events::Event::DiscoveryUnavailable);
                    eprintln!("Local discovery unavailable: {error}; use the manual pairing fallback.");None
                }
            };
        }
        let started=Instant::now();
        let (retry_after,reason)=match connect_once(server,discovery.as_ref(),&mut budget) {
            Err(error)=>{
                // A finished paired/active generation has no bearer left to
                // protect. Start one budget for finding its replacement, even
                // if every following start is refused. pending never renews it.
                if cfg!(windows) {budget.pending(Instant::now());}
                eprintln!("{error}");(error.retry_after,error.reason)
            },Ok(())=>return pause_connection(discovery.as_ref()),
        };
        if crate::cancellation::requested(){return Ok(())}
        if let Some(listener)=&discovery {listener.reconnecting();}
        crate::events::emit(crate::events::Event::Reconnecting);
        crate::events::human("Connection interrupted. Reconnecting automatically; installations are not repeated.");
        if started.elapsed()>=Duration::from_secs(30){retry_attempt=0;}
        let jitter=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map(|value|u64::from(value.subsec_millis())).unwrap_or(0);
        let delay=crate::polling::reconnect_wait(retry_attempt,retry_after,jitter);
        crate::connection_log::record(crate::connection_log::Step::Reconnect,reason,started.elapsed(),0,delay);
        crate::events::emit(crate::events::Event::ReconnectWait{reason:reason.into(),seconds:delay.as_secs()+1});
        wait_reconnect(delay,&budget);
        retry_attempt=retry_attempt.saturating_add(1);
    }
}
fn connect_once(server:&str,discovery:Option<&crate::discovery::Discovery>,budget:&mut crate::session_control::Budget)->Result<(),RelayError>{
    http::origin(server)?;
    crate::events::emit(crate::events::Event::WaitingForGoggles);
    let _close=Close;
    report_usb_presence();
    let mut body=Json::obj();body.set("serial",Json::Str(String::new()));body.set("protocol",Json::Num(2.0));
    body.set("companion_version",Json::Str(env!("CARGO_PKG_VERSION").into()));
    if cfg!(windows) {body.set("session_control",Json::Num(1.0));}
    body.set("host",local("host.observe")?);
    let (start,_)=post(server,"/v1/relay/start",&body,None).map_err(|error|{crate::events::emit(crate::events::Event::WebsiteUnavailable);error})?;
    let token=start.str_at("relay_token");if token.is_empty(){return Err("website omitted relay credential".into())}
    let control=Arc::new(crate::session_control::Control::new(&start,cfg!(windows)));
    if let Some(listener)=discovery {listener.guard(control.clone());}
    loop {
        let heartbeat=Heartbeat::start_control(server.to_owned(),token.clone(),control.clone());
        let result=connected_loop(server,&token,discovery,budget,&control,&heartbeat);
        if settle_connected(result,heartbeat,&control,server,&token,budget)? {
            crate::events::emit(crate::events::Event::ConnectionPausing);return Ok(())
        }else{
            // A successful binding overtook the local idle check. Preserve the
            // same bearer; this idle-only return has no receipt/operation to replay.
            budget.protect();continue;
        }
    }
}
fn settle_connected(result:Result<(),RelayError>,heartbeat:Heartbeat,control:&crate::session_control::Control,
    server:&str,token:&str,budget:&mut crate::session_control::Budget)->Result<bool,RelayError>{
    // Every exit, including a ? error, joins the heartbeat before selecting
    // retry/paused. Its last /alive may change disposition DURING the join.
    drop(heartbeat);
    if crate::cancellation::requested(){return Err("connection cancelled".into())}
    let state=control.snapshot();
    // The final alive response may establish pairing/activity during join,
    // even when a poll error was already chosen. Reflect it before any ? exit.
    if state.paired||state.protected {budget.protect();}
    if state.paused {return Ok(true)}
    result?;
    if state.paired||state.protected {return Ok(false)}
    // Local budget expired. One bounded read-only check, even for an old server
    // returning ambiguous BUSY envelopes; never poll/replay a device receipt.
    if let Ok((fresh,_))=post(server,"/v1/relay/alive",&Json::obj(),Some(token)) {control.observe(&fresh);}
    Ok(control.retire_idle())
}
fn connected_loop(server:&str,token:&str,discovery:Option<&crate::discovery::Discovery>,
    budget:&mut crate::session_control::Budget,control:&crate::session_control::Control,_heartbeat:&Heartbeat)->Result<(),RelayError>{
    crate::events::human(&format!("Connected to {server}. Waiting for server-driven pairing instructions."));
    crate::events::emit(crate::events::Event::Connected);
    let mut previous=String::new();let mut reply=Json::obj();let mut host_at=std::time::Instant::now();
    let mut seen=std::collections::BTreeSet::new();
    let mut previous_status=String::new();
    let mut paired_announced=false;
    let mut installation_active=false;
    let jitter_seed=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map(|value|value.as_nanos() as u64).unwrap_or(1)^u64::from(std::process::id());
    let mut cadence=crate::polling::Cadence::new(Instant::now(),jitter_seed);
    loop {
        if crate::cancellation::requested(){return Err("connection cancelled".into())}
        if control.snapshot().paired {budget.protect();}
        if control.snapshot().paused {return Ok(())}
        if host_at.elapsed()>=Duration::from_secs(3){reply.set("host",local("host.observe")?);host_at=std::time::Instant::now();}
        if reply.get("id").is_some() {budget.protect();}
        if control.snapshot().paused {return Ok(())}
        let (current,timing)=match post(server,"/v1/relay/poll",&reply,Some(&token)) {
            Ok(value)=>value,
            Err(error)=>{
                let state=control.snapshot();if state.paired||state.protected {budget.protect();}
                if state.paused {return Ok(())}
                crate::events::emit(crate::events::Event::WebsiteUnavailable);return Err(error)
            },
        };reply=Json::obj();
        if crate::cancellation::requested(){return Err("connection cancelled".into())}
        let state=control.observe(&current);
        if state.paired||state.protected {budget.protect();}
        else if state.pending && cfg!(windows) {budget.pending(Instant::now());}
        if state.paused {crate::events::emit(crate::events::Event::ConnectionPausing);return Ok(())}
        if current.get("closed")==Some(&Json::Bool(true)){return Err("website closed relay; inspect before retrying any interrupted operation".into())}
        // Fresh authenticated account state wins over the local timer. Receipt
        // delivery and any observed operation disable this idle-only budget.
        if !state.paired && !state.protected && budget.expired(Instant::now()) {return Ok(())}
        crate::events::emit(crate::events::Event::WebsiteAvailable);
        if state.paired {
            if !paired_announced {if let Some(listener)=&discovery {listener.paired();}
                crate::events::emit(crate::events::Event::Paired);paired_announced=true;}
        }else if let Some(offer)=current.get("pairing_offer") {
            if !matches!(offer,Json::Null) {
                // Every fresh offer restores a code cleared by a temporary
                // heartbeat failure, even when the code itself is unchanged.
                // Revalidate the server deadline; never resurrect a cached code.
                let expires=deadline(offer,timing.as_ref(),300).map_err(|error|{crate::events::emit(crate::events::Event::WebsiteUnavailable);error})?;
                if let Some(event)=crate::events::pairing(offer,expires) {crate::events::emit(event);}
                if let Some(listener)=&discovery {
                    listener.pairing(offer,expires)?;
                    crate::events::human("Use Detect & Connect on the website to connect this PC.");
                } else {
                    crate::events::emit(crate::events::Event::DiscoveryUnavailable);
                }
            }
        }
        let active=current.get("installing_visor")==Some(&Json::Bool(true));
        // Connection observations cannot overwrite an active-install message.
        // Mark installation active before ordinary observations, and refresh
        // the ordinary state after it ends.
        let interrupted=_heartbeat.interrupted.swap(false,std::sync::atomic::Ordering::Relaxed);
        if active!=installation_active || interrupted {
            installation_active=active;previous_status.clear();
            crate::events::emit(crate::events::Event::Installation{active});
        }
        let phase=current.str_at("connection_state");
        let state_key=format!("{}:{}:{}:{}",phase,current.str_at("goggles_sn"),current.str_at("visor_version"),current.str_at("usb_problem"));
        if state_key!=previous_status {
            previous_status=state_key;
            let event=match phase.as_str(){
                "waiting"=>Some(crate::events::Event::WaitingForGoggles),
                "checking"=>Some(crate::events::Event::Connecting),
                "ready"=>crate::events::device_status(&current),
                "unavailable"=>Some(crate::events::Event::DeviceUnavailable),_=>None};
            let event=if phase=="usb_problem" {crate::events::usb_problem(&current.str_at("usb_problem"))}else{event};
            if let Some(event)=event {crate::events::emit(event);}
        }
        if let Some(Json::Str(message))=current.get("message"){crate::events::human(message);}
        let scheduling=cadence.received(&current,Instant::now());
        _heartbeat.active.store(scheduling.active,std::sync::atomic::Ordering::Relaxed);
        if let Some(command)=current.get("command"){
            let expires=validate(command,&previous,timing.as_ref())?;previous=command.str_at("id");
            if seen.len()>=200000||!seen.insert(previous.clone()){return Err("repeated command or connection budget exceeded".into())}
            let request=command.get("request").cloned().ok_or("transport request omitted")?;
            let _transfer=_heartbeat.track_transfer(&request,&previous);
            let response=if Instant::now()<expires {invoke(&request)}else{Err("relay command expired before dispatch".into())}?;
            if request.str_at("op")=="usb.presence" {
                let result=if response.get("ok")==Some(&Json::Bool(true)){response.get("result")}else{None};
                crate::events::emit(presence_event(result));
            }
            #[cfg(feature="trace")] if std::env::var_os("VISOR_COMPANION_TRACE").is_some() {trace(&request,&response);}
            reply.set("id",Json::Str(previous.clone()));reply.set("response",response);
        }else{
            // Only empty responses back off. Commands and their exact receipts
            // retain the immediate next poll and the independent heartbeat.
            crate::cancellation::wait(scheduling.delay);
        }
    }
}

// Diagnostics: compiled in with `--features trace` and then still off unless VISOR_COMPANION_TRACE
// is set. One stderr line per relay command with its operation and outcome; never payloads, hex,
// serials or tokens. The macOS app is built with the feature, sets the variable and keeps stderr
// in memory for its Export log. The Windows build does not enable the feature.
#[cfg(feature="trace")]
fn trace(request:&Json,response:&Json){
    let text=|value:Option<&Json>|value.map(|v|v.to_string()).unwrap_or_default();
    let result=response.get("result");
    eprintln!("TRACE op={} ok={} result_ok={} error={:?} result_error={:?}",request.str_at("op"),
        text(response.get("ok")),text(result.and_then(|r|r.get("ok"))),response.str_at("error"),
        result.map(|r|r.str_at("error")).unwrap_or_default());
}
