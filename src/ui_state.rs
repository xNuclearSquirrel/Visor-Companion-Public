//! Public status model and bounded pipe decoding, independently host-testable.
use crate::events::{Event, MAX_LINE};
use std::io::BufRead;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Status {
    pub generation: u64,
    pub running: bool,
    pub paired: bool,
    pub website_connected: bool,
    pub goggles_present: bool,
    pub code: String,
    pub expires: Option<Instant>,
    pub title: String,
    pub detail: String,
    pub phase: String,
    pub goggles_sn: String,
    pub installing: bool,
    pub driver_help: bool,
    pub paused: bool,
    pub pausing: bool,
    retry: Option<(String,Instant)>,
    problem: bool,
}
impl Status {
    pub fn needs_interruption_warning(&self)->bool {self.running && !self.paused && !self.pausing}
    pub fn start(&mut self) {
        self.generation+=1; self.running=true; self.paired=false; self.installing=false;self.problem=false;self.clear_code();
        self.website_connected=false;self.goggles_present=false;
        self.retry=None;self.paused=false;self.pausing=false;
        self.phase="waiting".into();self.goggles_sn.clear();
        self.title="Connecting".into(); self.detail="Connect one pair of goggles. Preparing the companion…".into();
    }
    fn clear_code(&mut self) {self.code.clear();self.expires=None;}
    pub fn event(&mut self, generation: u64, event: Event) {
        if generation!=self.generation || !self.running {return}
        if self.paused && !matches!(&event,Event::UsbPresence{..}) {return}
        if self.pausing && !matches!(&event,Event::UsbPresence{..}|Event::ConnectionPaused) {return}
        if matches!(&event,Event::ConnectionPaused|Event::ConnectionPausing) && (self.paired || self.installing) {return}
        if !matches!(&event,Event::ReconnectWait{..}|Event::UsbPresence{..}) {self.retry=None;}
        match &event {
            Event::Connected|Event::Pairing{..}|Event::Paired|Event::WebsiteAvailable=>self.website_connected=true,
            Event::WebsiteUnavailable|Event::Reconnecting|Event::ReconnectWait{..}|Event::RuntimeUnavailable|Event::Stopped=>self.website_connected=false,
            _=>{},
        }
        match &event {
            Event::UsbPresence{present}=>{self.goggles_present=*present;
                if !present {self.goggles_sn.clear();if matches!(self.phase.as_str(),"visor"|"stock"|"checking"){self.phase="waiting".into();}}},
            Event::DeviceStatus{..}|Event::Connecting=>self.goggles_present=true,
            Event::RuntimeUnavailable|Event::Stopped=>self.goggles_present=false,
            _=>{},
        }
        if self.installing && matches!(&event,Event::WaitingForGoggles|Event::Connecting|Event::Connected|
                Event::DeviceStatus{..}|Event::DeviceUnavailable|Event::UsbProblem{..}) {return}
        if !matches!(&event,Event::UsbProblem{..}|Event::UsbPresence{..}|Event::WebsiteAvailable) {self.driver_help=false;}
        match event {
            Event::ConnectionPausing=>{
                self.pausing=true;self.website_connected=false;self.paired=false;self.clear_code();self.retry=None;
                self.goggles_sn.clear();self.phase="waiting".into();self.problem=false;
                self.title="Pausing connection…".into();self.detail="Finishing the connection check. Reconnect will be available shortly.".into();
            },
            Event::ConnectionPaused=>{
                self.paused=true;self.pausing=false;self.paired=false;self.website_connected=false;self.installing=false;
                self.retry=None;self.clear_code();self.goggles_sn.clear();self.phase="waiting".into();self.problem=false;
                self.title="Connection paused".into();
                self.detail="Open Visor and click Reconnect when you are ready.".into();
            },
            Event::ReconnectWait{reason,seconds}=>{
                self.paired=false;self.clear_code();self.installing=false;
                self.title=match reason.as_str(){"server_busy"=>"Server busy","rate_limited"=>"Waiting to reconnect",_=>"Reconnecting"}.into();
                self.retry=Some((reason,Instant::now()+Duration::from_secs(seconds)));
                self.tick(Instant::now());
            },
            Event::UsbPresence{..}|Event::WebsiteAvailable=>{},
            Event::UsbProblem{code}=>{
                self.phase="usb_problem".into();self.problem=true;self.goggles_sn.clear();
                self.driver_help=matches!(code.as_str(),"driver_missing"|"driver_problem");
                let (title,detail)=match code.as_str(){
                    "driver_missing"=>("DJI USB driver needed","Install DJI Assistant 2 (Consumer Drones Series) with its drivers. Close Assistant, then reconnect your goggles."),
                    "driver_problem"=>("DJI USB driver needs attention","Windows reports a driver problem. Repair the drivers using DJI Assistant 2, then close Assistant and reconnect."),
                    "interface_missing"=>("Goggles USB interface unavailable","Reconnect your goggles with a data cable. Try another USB port if the control connection remains unavailable."),
                    "multiple"=>("Connect one pair of goggles","Disconnect the other goggles. The connection is checked automatically."),
                    _=>("Cannot reach goggles","Close other goggles software, then reconnect your goggles. Check your data cable and USB port. Retrying automatically."),
                };
                self.title=title.into();self.detail=detail.into();
            },
            Event::Installation{active}=>{
                self.installing=active;
                if active {self.problem=false;self.title="Installing Visor".into();
                    self.detail="Keep this window open and your goggles connected. This may take a few minutes.".into();}
                else if !self.problem {self.title="Companion connected".into();
                    self.detail="Follow the installation result on the website. Keep your goggles connected.".into();}
            },
            Event::WaitingForGoggles=>{self.phase="waiting".into();self.goggles_sn.clear();self.problem=false;self.title="Waiting for goggles".into();
                self.detail="The companion is running. Connect and power on one pair of goggles to continue.".into();},
            Event::Connecting=>{self.phase="checking".into();self.title="Checking for Visor…".into();self.detail="Keep your goggles connected.".into();},
            Event::Connected=>{self.title="Companion ready".into();self.detail="Open Live Management on the website to connect.".into();},
            Event::Pairing{code,remaining}=>{self.paired=false;self.code=code;self.expires=Instant::now().checked_add(Duration::from_secs(remaining));
                self.problem=false;self.title="Companion ready".into();self.detail="Open Live Management, or enter this code in manual connection.".into();},
            Event::Paired=>{self.paired=true;self.clear_code();self.title="Waiting for goggles".into();
                self.detail="Keep this window open while managing your goggles on the website.".into();},
            Event::DeviceStatus{sn,version,installed}=>{self.phase=if installed{"visor"}else{"stock"}.into();
                self.goggles_sn=sn;self.problem=false;
                self.title=if installed{"Visor connected"}else{"Goggles connected"}.into();
                self.detail=if installed{format!("Visor {version}")}else{"Keep this window open and your goggles connected. Follow the installation status on the website.".into()};},
            Event::DiscoveryUnavailable=>{self.detail="Automatic discovery is unavailable. Copy the code into manual pairing on the website.".into();},
            Event::DeviceUnavailable=>{self.phase="unavailable".into();self.problem=true;self.clear_code();self.title="Goggles not found".into();
                self.detail="Connect and power on one pair of goggles. The connection is checked automatically.".into();},
            Event::WebsiteUnavailable=>{let interrupted=self.installing;self.installing=false;if self.title=="Pairing code expired" {return} self.problem=true;self.clear_code();
                self.title=if interrupted {"Installation needs checking"} else {"Website connection ended"}.into();
                self.detail=if interrupted {"Delivery is unavailable. Keep the same goggles connected and check the result on the website. Installation is not confirmed."}
                    else {"Check your internet connection. Keep this window open while the connection is restored."}.into();},
            Event::Reconnecting=>{self.installing=false;self.paired=false;self.problem=false;self.clear_code();self.phase="waiting".into();
                self.title="Reconnecting".into();
                self.detail="Keep this window open and your goggles connected. Checking the connection automatically.".into();},
            Event::RuntimeUnavailable=>{self.problem=true;self.clear_code();self.title="Could not start companion".into();
                self.detail="The local runtime could not be prepared or started. Download a fresh copy; if this persists, contact support.".into();},
            Event::Stopped=>{self.installing=false;if self.problem || self.title=="Pairing code expired" {return} self.problem=true;self.clear_code();self.title="Connection ended".into();
                self.detail="Check USB and your internet connection. Keep this window open while the connection is restored.".into();},
        }
    }
    pub fn remaining(&self, now:Instant)->u64 {
        self.expires.and_then(|expires|expires.checked_duration_since(now)).map(|v|v.as_secs()).unwrap_or(0)
    }
    pub fn tick(&mut self, now:Instant) {
        if let Some((reason,until))=&self.retry {
            let seconds=until.saturating_duration_since(now).as_secs();
            let explanation=match reason.as_str(){
                "server_busy"=>"The server is busy.","rate_limited"=>"The server has paused connection attempts.",
                "session_expired"=>"The previous connection expired.","network"=>"The website could not be reached.",_=>"The connection was interrupted.",
            };
            self.detail=if seconds==0 {format!("{explanation} Retrying now. Keep Companion open.")}
                else {format!("{explanation} Retrying in {seconds}s. Keep Companion open.")};
        }
        if self.expires.is_some_and(|expires|expires<=now) {
            self.clear_code();self.title="Pairing code expired".into();
            self.detail="Waiting for a new pairing code…".into();
        }
    }
    pub fn indicator(&self)->(&str,u8) {
        // Independent bits: website/account ring, physical goggles dot, known Visor.
        let ring=self.running&&self.website_connected&&self.paired;
        let dot=(self.running||self.paused)&&self.goggles_present;
        let style=u8::from(ring)|(u8::from(dot)<<1)|(u8::from(dot&&self.phase=="visor")<<2);
        let label=if self.paused {"Paused"}else if self.pausing {"Pausing"}else if !self.running||!self.website_connected {"Not connected"}
            else if self.phase=="usb_problem" {"Check USB"}
            else if self.problem {"Companion connected"}
            else {match self.phase.as_str(){"visor"=>"Visor connected","stock"=>"Goggles connected",
                "checking"=>"Checking goggles",_=>"Companion ready"}};
        (label,style)
    }
    pub fn exited(&mut self, generation:u64) {
        if generation!=self.generation{return}
        if self.paused||self.pausing {self.running=false;self.pausing=false;self.paused=true;
            self.title="Connection paused".into();self.detail="Open Visor and click Reconnect when you are ready.".into();return}
        self.running=false; self.installing=false; self.clear_code();
        self.retry=None;
        self.website_connected=false;self.goggles_present=false;
        if self.title!="Pairing code expired" && !self.problem {
            self.title="Disconnected".into();self.detail="Companion stopped unexpectedly. Close and reopen it, then check the website for the result of any interrupted action.".into();
            if self.paired {self.detail="Companion stopped unexpectedly. Close and reopen it, then check the website. Interrupted actions are not repeated automatically.".into();}
        }
    }
}

// Drain overlong/unrecognized lines without allocating arbitrary child output.
pub fn read_events(reader:&mut impl BufRead, mut receive:impl FnMut(Event)) -> std::io::Result<()> {
    let mut line=Vec::new();let mut oversized=false;
    loop {
        let bytes=reader.fill_buf()?;
        if bytes.is_empty(){return Ok(())}
        let end=bytes.iter().position(|b|*b==b'\n');let count=end.map(|n|n+1).unwrap_or(bytes.len());
        if !oversized {
            if line.len()+count>MAX_LINE+1 {line.clear();oversized=true;}
            else {line.extend_from_slice(&bytes[..count]);}
        }
        reader.consume(count);
        if end.is_some() {
            if !oversized {if let Ok(text)=std::str::from_utf8(&line) {if let Some(event)=Event::parse(text.trim_end_matches(['\r','\n'])) {receive(event);}}}
            line.clear();oversized=false;
        }
    }
}

#[cfg(test)] mod tests {
    use super::*;
    #[test] fn pause_retains_usb_dot_but_ignores_old_network_events() {
        let mut s=Status::default();s.start();s.event(1,Event::UsbPresence{present:true});
        s.event(1,Event::Pairing{code:"ABCDE-FGHJK".into(),remaining:100});
        s.event(1,Event::ConnectionPaused);
        assert!(s.paused && s.running);assert!(!s.needs_interruption_warning());
        assert_eq!(s.indicator(),("Paused",2));assert!(s.code.is_empty());
        for event in [Event::WebsiteAvailable,Event::Paired,Event::Stopped,Event::Reconnecting] {s.event(1,event);}
        assert_eq!(s.title,"Connection paused");assert_eq!(s.indicator(),("Paused",2));
        s.event(1,Event::UsbPresence{present:false});assert_eq!(s.indicator(),("Paused",0));
        s.exited(1);s.start();assert_eq!(s.generation,2);assert!(!s.paused);
        s.event(1,Event::ConnectionPaused);s.event(1,Event::Paired);s.exited(1);
        assert!(s.running && !s.paused && !s.paired);
    }
    #[test] fn cleanup_keeps_reconnect_disabled_and_cannot_reactivate_old_state() {
        let mut s=Status::default();s.start();s.event(1,Event::UsbPresence{present:true});
        s.event(1,Event::ConnectionPausing);assert!(s.pausing && !s.paused);
        for event in [Event::WebsiteAvailable,Event::Paired,Event::Installation{active:true}] {s.event(1,event);}
        assert!(s.pausing && !s.paused && !s.paired && !s.installing);assert_eq!(s.indicator(),("Pausing",2));
        s.event(1,Event::ConnectionPaused);assert!(s.paused && !s.pausing);
    }
    #[test] fn unpaired_pause_event_cannot_override_a_paired_or_installing_ui() {
        let mut s=Status::default();s.start();s.event(1,Event::Paired);s.event(1,Event::ConnectionPaused);
        assert!(s.paired && !s.paused);
        s.start();s.event(2,Event::Installation{active:true});s.event(2,Event::ConnectionPaused);
        assert!(s.installing && !s.paused);
    }
    #[test] fn server_busy_remains_visible_during_usb_presence_and_counts_down() {
        let mut s=Status::default();s.start();s.event(1,Event::Paired);
        s.event(1,Event::Reconnecting);
        s.event(1,Event::ReconnectWait{reason:"server_busy".into(),seconds:10});
        s.event(1,Event::UsbPresence{present:true});
        assert_eq!(s.title,"Server busy");assert_eq!(s.indicator().1,2);
        assert!(s.detail.contains("Retrying in"));assert!(!s.paired);
        s.tick(Instant::now()+Duration::from_secs(12));assert!(s.detail.contains("Retrying now"));
        s.event(1,Event::Connected);s.tick(Instant::now()+Duration::from_secs(20));
        assert_eq!(s.title,"Companion ready");assert!(!s.detail.contains("server is busy"));
    }
    #[test] fn same_fresh_pairing_offer_restores_code_after_temporary_outage() {
        let mut s=Status::default();s.start();
        let offer=Event::Pairing{code:"ABCDE-FGHJK".into(),remaining:100};
        s.event(1,offer.clone());assert_eq!(s.code,"ABCDE-FGHJK");
        s.event(1,Event::WebsiteUnavailable);assert!(s.code.is_empty());
        s.event(1,Event::WebsiteAvailable);assert!(s.code.is_empty());
        s.event(1,offer);assert_eq!(s.code,"ABCDE-FGHJK");assert_eq!(s.title,"Companion ready");
        s.event(1,Event::Reconnecting);assert!(s.code.is_empty());assert!(!s.website_connected);
    }
    #[test] fn driver_problem_preserves_pairing_and_clears_on_success() {
        let mut s=Status::default();s.start();s.event(1,Event::Paired);
        for _ in 0..3 {s.event(1,Event::UsbProblem{code:"driver_missing".into()});}
        assert!(s.running && s.paired && s.driver_help);assert_eq!(s.title,"DJI USB driver needed");
        assert_eq!(s.indicator(),("Check USB",1));
        s.event(1,Event::DeviceStatus{sn:"TESTGOGGLE01".into(),version:"".into(),installed:false});
        assert!(!s.driver_help);assert_eq!(s.title,"Goggles connected");
        s.event(1,Event::Installation{active:true});
        s.event(1,Event::UsbProblem{code:"driver_missing".into()});
        assert_eq!(s.title,"Installing Visor");assert!(!s.driver_help);
    }
    #[test] fn terminal_connection_events_clear_installation_display() {
        for event in [Event::Stopped, Event::WebsiteUnavailable] {
            let mut status=Status::default();status.start();
            status.event(1,Event::Installation{active:true});
            assert!(status.installing);
            status.event(1,event);
            assert!(!status.installing);
            assert_ne!(status.title,"Installing Visor");
        }
        let mut status=Status::default();status.start();
        status.event(1,Event::Installation{active:true});status.exited(1);
        assert!(!status.installing);assert!(!status.running);
    }
    #[test] fn installation_holds_simple_copy_through_connection_observations() {
        let mut status=Status::default();status.start();
        status.event(1,Event::Installation{active:true});
        for event in [Event::WaitingForGoggles,Event::Connecting,Event::DeviceUnavailable,
            Event::DeviceStatus{sn:"TESTSERIAL1234".into(),version:String::new(),installed:false}] {
            status.event(1,event);
            assert_eq!(status.title,"Installing Visor");
            assert!(status.detail.contains("keep") || status.detail.contains("Keep"));
            assert!(!status.detail.to_lowercase().contains("power cycl"));
        }
        status.event(1,Event::Installation{active:false});
        status.event(1,Event::DeviceStatus{sn:"TESTSERIAL1234".into(),version:"0.3.85".into(),installed:true});
        assert_eq!(status.title,"Visor connected");
        status.start();status.event(1,Event::Installation{active:true});
        assert!(!status.installing);
    }
    #[test] fn expiry_exit_and_old_generation_cannot_restore_code_or_restart() {
        let mut status=Status::default();status.start();let generation=status.generation;
        status.event(generation,Event::Pairing{code:"ABCDE-FGHJK".into(),remaining:10});status.tick(status.expires.unwrap());
        assert!(status.code.is_empty());assert_eq!(status.title,"Pairing code expired");
        status.exited(generation);assert!(!status.running);assert_eq!(status.title,"Pairing code expired");
        status.event(generation,Event::Paired);assert!(!status.paired);
        status.start();status.event(generation,Event::Pairing{code:"OLDXX-XXXXX".into(),remaining:10});
        status.exited(generation);assert!(status.running);assert!(status.code.is_empty());
    }
    #[test] fn paired_and_stopped_clear_pairing_code() {
        let mut status=Status::default();status.start();
        status.event(1,Event::Pairing{code:"ABCDE-FGHJK".into(),remaining:10});status.event(1,Event::Paired);
        assert!(status.paired);assert!(status.code.is_empty());
        status.event(1,Event::Stopped);assert!(status.code.is_empty());
    }
    #[test] fn pipe_flood_and_untrusted_text_are_bounded_and_skipped() {
        let good=Event::Connected.encode();
        let input=format!("{}\nsecret native error\n{good}\n", "x".repeat(1024*1024));
        let mut received=Vec::new();read_events(&mut std::io::Cursor::new(input),|e|received.push(e)).unwrap();
        assert_eq!(received,vec![Event::Connected]);
    }
    #[test] fn a_live_child_always_warns_even_before_paired_status_arrives() {
        let mut status=Status::default();status.start();
        assert!(!status.paired);assert!(status.needs_interruption_warning());
        status.event(1,Event::Stopped);assert!(status.needs_interruption_warning());
        status.exited(1);assert!(!status.needs_interruption_warning());
    }
    #[test] fn pairing_countdown_uses_monotonic_elapsed_time() {
        let mut status=Status::default();status.start();status.event(1,Event::Pairing{code:"ABCDE-FGHJK".into(),remaining:20});
        let deadline=status.expires.unwrap();assert_eq!(status.remaining(deadline-Duration::from_secs(7)),7);
        status.tick(deadline);assert!(status.code.is_empty());assert_eq!(status.remaining(deadline),0);
    }
    #[test] fn waiting_is_running_without_claiming_website_pairing_or_exposing_a_code() {
        let mut status=Status::default();status.start();status.event(1,Event::WaitingForGoggles);
        assert_eq!(status.title,"Waiting for goggles");assert!(status.running);
        assert!(!status.paired);assert!(status.code.is_empty());assert!(status.expires.is_none());
        status.event(1,Event::Connecting);assert_eq!(status.title,"Checking for Visor…");
    }
    #[test] fn pairing_code_is_available_while_waiting_and_rotates_without_restarting() {
        let mut status=Status::default();status.start();
        status.event(1,Event::Pairing{code:"ABCDE-FGHJK".into(),remaining:59});
        status.event(1,Event::WaitingForGoggles);
        assert_eq!(status.code,"ABCDE-FGHJK");assert_eq!(status.indicator(),("Companion ready",0));
        status.event(1,Event::Pairing{code:"KJHGF-EDCBA".into(),remaining:59});
        assert_eq!(status.code,"KJHGF-EDCBA");assert!(!status.paired);
        status.event(1,Event::Paired);assert!(status.code.is_empty());
        status.event(1,Event::Connecting);assert_eq!(status.indicator(),("Checking goggles",3));
        status.event(1,Event::DeviceStatus{sn:"753XM4A7023MZE".into(),version:"0.3.85".into(),installed:true});
        assert_eq!(status.indicator(),("Visor connected",7));
        status.event(1,Event::WaitingForGoggles);assert!(status.goggles_sn.is_empty());assert!(status.paired);
    }
}

#[cfg(test)] mod reconnect_tests {
    use super::*;
    #[test] fn website_ring_requires_live_account_pairing_and_usb_is_independent() {
        let mut state=Status::default();state.start();
        assert_eq!(state.indicator(),("Not connected",0));
        state.event(1,Event::UsbPresence{present:true});
        assert_eq!(state.indicator(),("Not connected",2));
        state.event(1,Event::Connected);
        assert_eq!(state.indicator().1,2); // Reachable server is not account pairing.
        state.event(1,Event::Paired);
        assert_eq!(state.indicator().1,3);
        state.event(1,Event::DeviceStatus{sn:"TESTSERIAL123".into(),version:"0.3.239".into(),installed:true});
        assert_eq!(state.indicator().1,7);
        state.event(1,Event::WebsiteUnavailable);
        assert_eq!(state.indicator(),("Not connected",6));
        let detail=state.detail.clone();
        state.event(1,Event::WebsiteAvailable);
        assert_eq!(state.indicator().1,7);assert_eq!(state.detail,detail);
        state.event(1,Event::WebsiteUnavailable);
        state.event(1,Event::Reconnecting);
        assert_eq!(state.indicator(),("Not connected",2));
        state.event(1,Event::UsbPresence{present:false});
        assert_eq!(state.indicator(),("Not connected",0));
        state.event(1,Event::UsbPresence{present:true});
        assert_eq!(state.indicator().1,2);
        state.event(1,Event::Connected);
        state.event(1,Event::Paired);
        state.event(1,Event::UsbPresence{present:false});
        state.event(1,Event::WaitingForGoggles);
        assert_eq!(state.indicator().1,1); // Website only; no goggles dot.
        state.exited(1);assert_eq!(state.indicator().1,0);
        state.start();state.event(1,Event::Paired);state.event(1,Event::UsbPresence{present:true});
        assert_eq!(state.indicator().1,0); // Old process cannot restore either signal.
    }
    #[test] fn connection_loss_clears_ring_even_during_installation_and_expired_code() {
        for event in [Event::WebsiteUnavailable,Event::Reconnecting,Event::Stopped,Event::RuntimeUnavailable] {
            let mut state=Status::default();state.start();state.event(1,Event::Paired);
            state.event(1,Event::Installation{active:true});state.event(1,event);
            assert_eq!(state.indicator().1&1,0);
        }
        let mut state=Status::default();state.start();state.event(1,Event::Paired);
        state.title="Pairing code expired".into();state.event(1,Event::WebsiteUnavailable);
        assert_eq!(state.indicator().1&1,0);
    }
    #[test] fn server_waiting_or_usb_error_cannot_erase_physical_presence() {
        let mut state=Status::default();state.start();
        state.event(1,Event::UsbPresence{present:true});
        state.event(1,Event::Connected);state.event(1,Event::WaitingForGoggles);
        assert_eq!(state.indicator().1,2);
        state.event(1,Event::UsbProblem{code:"driver_problem".into()});
        assert_eq!(state.indicator().1,2);
        assert!(state.driver_help);
        state.event(1,Event::UsbPresence{present:true});state.event(1,Event::WebsiteAvailable);
        assert!(state.driver_help);assert_eq!(state.title,"DJI USB driver needs attention");
        state.event(1,Event::DeviceUnavailable);assert_eq!(state.indicator().1,2);
        state.event(1,Event::UsbPresence{present:false});assert_eq!(state.indicator().1,0);
    }
    #[test] fn unplug_then_presence_does_not_restore_a_stale_visor_dot() {
        let mut state=Status::default();state.start();state.event(1,Event::Paired);
        state.event(1,Event::DeviceStatus{sn:"TESTSERIAL123".into(),version:"0.3.239".into(),installed:true});
        assert_eq!(state.indicator().1,7);
        state.event(1,Event::UsbPresence{present:false});assert_eq!(state.indicator().1,1);
        state.event(1,Event::UsbPresence{present:true});assert_eq!(state.indicator().1,3);
        assert!(state.goggles_sn.is_empty());
    }
    #[test] fn heartbeat_loss_clears_installing_without_claiming_completion() {
        let mut state=Status::default();state.start();
        state.event(1,Event::Installation{active:true});
        state.event(1,Event::WebsiteUnavailable);
        assert!(!state.installing);assert!(state.running);
        assert_eq!(state.title,"Installation needs checking");
        assert!(state.detail.contains("not confirmed"));
        // A fresh server poll may truthfully re-establish active execution.
        state.event(1,Event::Installation{active:true});
        assert!(state.installing);assert_eq!(state.title,"Installing Visor");
    }
    #[test] fn reconnect_keeps_window_runtime_alive_and_clears_stale_code() {
        let mut state=Status::default();state.start();
        state.event(1,Event::Installation{active:true});
        state.event(1,Event::Reconnecting);
        assert!(state.running);assert!(!state.installing);assert!(state.code.is_empty());
        assert_eq!(state.title,"Reconnecting");
        state.event(1,Event::DeviceStatus{sn:"TESTSERIAL123".into(),version:"0.3.90".into(),installed:true});
        assert_eq!(state.title,"Visor connected");
    }
}
