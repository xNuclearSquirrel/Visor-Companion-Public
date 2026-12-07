#![cfg_attr(not(test),windows_subsystem="windows")]
mod http; mod json; mod relay; mod discovery; mod events; mod polling;
mod connection_log; mod session_control; mod cancellation; mod ui; mod ui_state;
const VERSION:&str=env!("CARGO_PKG_VERSION");
const WEBSITE:&str="https://visor.technology";
fn main(){
    let args:Vec<_>=std::env::args().skip(1).collect();
    if args==["--help"] {println!("Visor Companion {} portable Windows build",env!("CARGO_PKG_VERSION"));return;}
    if args==["usb-diagnostics"] || args==["usb-presence"] {
        let op=if args[0]=="usb-presence"{"usb.presence"}else{"usb.diagnostics"};
        match relay::local(op){Ok(v)=>println!("{}",v.to_string()),Err(e)=>eprintln!("{e}")};return;
    }
    // Explicit command-line transport mode is for synthetic loopback regression
    // tests and diagnostics; it is this same executable, never an embedded child.
    if args.first().is_some_and(|x|x=="connect") {
        let server=args.windows(2).find(|v|v[0]=="--server").map(|v|v[1].as_str()).unwrap_or(WEBSITE);
        events::enable();connection_log::initialize();let result=relay::connect(server);
        cancellation::request();cancellation::shutdown_native();
        if let Err(e)=result {eprintln!("{e}");std::process::exit(1)}return;
    }
    if !args.is_empty(){return;}
    connection_log::initialize();
    if ui::run().is_err(){ui::fatal();}
}
