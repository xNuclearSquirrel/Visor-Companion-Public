#[path="../src/cancellation.rs"] mod cancellation;
// Transport safety and JSON tests; no device or workflow implementation.
#[path="../src/json.rs"] mod json;
#[path="../src/http.rs"] mod http;
#[path="../src/connection_log.rs"] mod connection_log;
#[path="../src/session_control.rs"] mod session_control;
#[path="../src/relay.rs"] mod relay;
#[path="../src/discovery.rs"] mod discovery;
#[path="../src/events.rs"] mod events;
#[path="../src/polling.rs"] mod polling;
use json::Json;
use std::time::{Duration,Instant,UNIX_EPOCH};
#[test]
fn explicit_stop_cancels_stalled_http_without_waiting_for_poll_timeout(){
    use std::{net::TcpListener,io::Read,sync::mpsc};
    cancellation::reset();
    let listener=TcpListener::bind("127.0.0.1:0").unwrap();
    let origin=format!("http://{}",listener.local_addr().unwrap());
    let (sent,received)=mpsc::channel();
    let server=std::thread::spawn(move||{
        let(mut socket,_)=listener.accept().unwrap();socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut bytes=[0;4096];let _=socket.read(&mut bytes).unwrap();sent.send(()).unwrap();
        // No HTTP headers: response remains pending until cancellation drops it.
        let _=socket.read(&mut bytes);
    });
    let stop=std::thread::spawn(move||{received.recv_timeout(Duration::from_secs(3)).unwrap();cancellation::request();});
    let started=Instant::now();let result=http::post_companion_json(&origin,"/v1/relay/poll","{}","synthetic-token");
    stop.join().unwrap();server.join().unwrap();cancellation::reset();
    assert!(result.is_err());assert!(started.elapsed()<Duration::from_secs(2));
}
#[test]
fn cancellation_stops_backoff_and_does_not_dispatch_native_commands(){
    cancellation::reset();cancellation::request();
    let started=Instant::now();assert!(!cancellation::wait(Duration::from_secs(60)));
    let mut request=Json::obj();request.set("op",Json::Str("stock.bootstrap.launch".into()));
    assert!(relay::invoke(&request).is_err());
    assert!(started.elapsed()<Duration::from_millis(100));cancellation::reset();
}
#[test]
#[cfg(target_os="windows")]
fn host_observation_does_not_collect_unrelated_system_inventory() {
    let report=relay::local("host.observe").unwrap();
    assert_eq!(report.str_at("host_observation_profile"),"minimal-v1");
    assert_eq!(report.get("processes"),Some(&Json::Arr(vec![])));
    assert_eq!(report.get("drivers"),Some(&Json::Arr(vec![])));
    for field in ["SystemManufacturer","SystemProductName","BIOSVendor"] {
        assert!(report.get(field).is_none());
    }
    assert!(matches!(report.get("debugger_present"),Some(Json::Bool(_))));
    assert!(matches!(report.get("notes"),Some(Json::Arr(notes)) if !notes.is_empty()));
    assert_eq!(report.get("usb_diagnostics_protocol"),Some(&Json::Num(1.0)));
}
const SERVER:u64=1_700_000_000;
fn timing(server:u64,started:Instant)->http::ResponseTiming {
    http::ResponseTiming::from_date(&httpdate::fmt_http_date(UNIX_EPOCH+Duration::from_secs(server)),started).unwrap()
}
fn command_at(op:&str,id:&str,server:u64,offset:i64)->Json {
    let mut value=Json::obj();value.set("id",Json::Str(id.into()));value.set("expires_at",Json::Num((server as i64+offset) as f64));
    let mut request=Json::obj();request.set("op",Json::Str(op.into()));value.set("request",request);value
}
fn command(op:&str,id:&str,offset:i64)->Json {command_at(op,id,SERVER,offset)}
#[test] fn valid_opaque_transport_envelope(){assert!(relay::validate(&command("bulk.exchange","one",30),"",Some(&timing(SERVER,Instant::now()))).is_ok());}
#[test] fn bounded_stock_batches_keep_deadline_and_replay_checks(){
    let clock=timing(SERVER,Instant::now());
    for op in ["stock.bootstrap.launch","stock.stage.small"]{
        assert!(relay::validate(&command(op,"stock",180),"",Some(&clock)).is_ok());
        assert!(relay::validate(&command(op,"stock",180),"stock",Some(&clock)).is_err());
        assert!(relay::validate(&command(op,"stock",311),"",Some(&clock)).is_err());
    }
}
#[test] fn expired_and_repeated_command_refused(){let clock=timing(SERVER,Instant::now());assert!(relay::validate(&command("bulk.exchange","one",-1),"",Some(&clock)).is_err());assert!(relay::validate(&command("bulk.exchange","one",30),"one",Some(&clock)).is_err());}
#[test] fn full_file_commit_gets_native_upload_budget_without_replay_or_clock_extension(){
    let started=Instant::now();let clock=timing(SERVER,started);
    assert_eq!(relay::validate(&command("stock.stage.commit","file",630),"",Some(&clock)).unwrap(),started+Duration::from_secs(629));
    assert!(relay::validate(&command("stock.stage.commit","file",631),"",Some(&clock)).is_err());
    assert!(relay::validate(&command("stock.stage.commit","file",630),"file",Some(&clock)).is_err());
    for op in ["stock.stage.begin","stock.stage.chunk","stock.stage.small","bulk.exchange"] {
        assert!(relay::validate(&command(op,"file",311),"",Some(&clock)).is_err());
    }
    let elapsed=timing(SERVER,Instant::now());std::thread::sleep(Duration::from_millis(1100));
    assert!(relay::validate(&command("stock.stage.commit","late",2),"",Some(&elapsed)).is_err());
    assert!(relay::validate(&command("stock.stage.commit","missing",630),"",None).is_err());
}
#[test] fn host_execution_and_business_actions_refused(){let clock=timing(SERVER,Instant::now());for op in ["host.exec","powershell","adb.run","install-plugin","initial_install_base"]{assert!(relay::validate(&command(op,"one",30),"",Some(&clock)).is_err());}}
#[test] fn excessively_long_deadline_refused(){assert!(relay::validate(&command("bulk.exchange","one",1000),"",Some(&timing(SERVER,Instant::now()))).is_err());}
#[test] fn server_date_accepts_skew_without_extending_the_310_second_maximum(){
    let pc=std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    for server in [pc-3,pc+3,1_000_000_000,1_900_000_000] {
        let started=Instant::now();let clock=timing(server,started);
        assert_eq!(relay::validate(&command_at("usb.presence","skew",server,310),"",Some(&clock)).unwrap(),started+Duration::from_secs(309));
        assert!(relay::validate(&command_at("usb.presence","long",server,311),"",Some(&clock)).is_err());
    }
}
#[test] fn timed_commands_require_server_date_and_charge_original_network_delay(){
    assert!(relay::validate(&command("usb.presence","missing",30),"",None).is_err());
    assert!(http::ResponseTiming::from_date("not a date",Instant::now()).is_err());
    let delayed=timing(SERVER,Instant::now());std::thread::sleep(Duration::from_millis(1100));
    assert!(relay::validate(&command("usb.presence","late",2),"",Some(&delayed)).is_err());
    let clock=timing(SERVER,Instant::now());
    for offset in [0,1,311] {assert!(relay::validate(&command("usb.presence","expired",offset),"",Some(&clock)).is_err());}
}
#[test] fn pairing_uses_the_same_server_deadline_and_bounded_public_lifetime(){
    let started=Instant::now();let clock=timing(SERVER,started);
    let deadline=clock.deadline(SERVER+300,300).unwrap();assert_eq!(deadline,started+Duration::from_secs(299));
    assert!(clock.deadline(SERVER+301,300).is_err());
    let mut offer=Json::obj();offer.set("user_code",Json::Str("ABCDE-FGHJK".into()));offer.set("expires_at",Json::Num((SERVER+300) as f64));
    let event=events::pairing(&offer,deadline).unwrap();
    assert!(matches!(&event,events::Event::Pairing{remaining,..} if (1..=299).contains(remaining)));
    assert_eq!(events::Event::parse(&event.encode()),Some(event));
    assert!(events::pairing(&offer,Instant::now()).is_none());
}
#[test] fn excessive_json_nesting_refused(){assert!(json::parse(&format!("{}0{}","[".repeat(5000),"]".repeat(5000))).is_err());}
#[test] fn json_roundtrip_escaped_data(){let mut value=Json::obj();value.set("data",Json::Str("quote \\\" and newline\n".into()));assert_eq!(json::parse(&value.to_string()).unwrap(),value);}
