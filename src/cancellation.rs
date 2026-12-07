//! One joined transport generation at a time. Cancellation never authorizes replay.
use std::{sync::atomic::{AtomicBool,Ordering},time::{Duration,Instant}};
static STOP:AtomicBool=AtomicBool::new(false);
pub fn requested()->bool {STOP.load(Ordering::Acquire)}
pub fn request(){STOP.store(true,Ordering::Release);unsafe{visor_transport_cancel(1);}}
pub fn reset(){unsafe{visor_transport_cancel(0);}STOP.store(false,Ordering::Release);}
pub fn wait(duration:Duration)->bool {
    let end=Instant::now()+duration;
    while !requested(){let Some(left)=end.checked_duration_since(Instant::now())else{return true};
        std::thread::sleep(left.min(Duration::from_millis(50)));}
    false
}
pub fn shutdown_native(){unsafe{visor_transport_shutdown();}}
unsafe extern "C" {fn visor_transport_cancel(value:i32);fn visor_transport_shutdown();}
