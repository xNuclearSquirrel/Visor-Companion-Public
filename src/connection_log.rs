//! Bounded local connection diagnostics. No bodies, tokens, codes or device IDs.
//! Disk work is isolated from heartbeat/USB threads behind a lossy bounded queue.
use std::{fs::{self, File, OpenOptions}, io::{self, Write, Seek, SeekFrom}, path::{Path, PathBuf},
    sync::{OnceLock, mpsc::{self, SyncSender}}, time::{Duration, SystemTime, UNIX_EPOCH}};

const LIMIT: u64 = 256 * 1024;
static LOG: OnceLock<Option<SyncSender<Record>>> = OnceLock::new();
#[derive(Clone, Copy, Debug)]
pub enum Step { Start, Headers, Complete, Timeout, Connect, Read, Network, Reconnect, NativeStart, NativeEnd }
#[derive(Clone, Copy)]
struct Record { at: u64, step: Step, area: &'static str, elapsed_ms: u64, status: u16, retry: u64 }
impl Record {
    fn line(self) -> String {
        format!("utc_ms={} pid={} step={:?} area={} elapsed_ms={} status={} retry_s={}\n",
            self.at, std::process::id(), self.step, self.area, self.elapsed_ms, self.status, self.retry)
    }
}
fn area(value: &str) -> &'static str {
    match value {
        "/v1/relay/start"=>"start", "/v1/relay/poll"=>"poll", "/v1/relay/alive"=>"alive",
        "usb.presence"=>"usb.presence", "host.observe"=>"host.observe", "close"=>"close",
        "usb.bind"=>"usb.bind", "usb.diagnostics"=>"usb.diagnostics", "usb.release"=>"usb.release",
        "bulk.open"=>"bulk.open", "bulk.exchange"=>"bulk.exchange", "bulk.close"=>"bulk.close",
        "duml.send"=>"duml.send", "stock.identity"=>"stock.identity", "stock.read"=>"stock.read",
        "stock.stage.begin"=>"stock.stage.begin", "stock.stage.chunk"=>"stock.stage.chunk",
        "stock.stage.commit"=>"stock.stage.commit", "stock.stage.abort"=>"stock.stage.abort",
        "stock.stage.small"=>"stock.stage.small", "stock.bootstrap.launch"=>"stock.bootstrap.launch",
        "stock.discard"=>"stock.discard", "server_busy"=>"server_busy", "rate_limited"=>"rate_limited",
        "session_expired"=>"session_expired", "network"=>"network", _=>"other",
    }
}
pub fn record(step: Step, source: &str, elapsed: Duration, status: u16, retry: Duration) {
    if let Some(Some(sender)) = LOG.get() {
        let value=Record {at:SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64,
            step,area:area(source),elapsed_ms:elapsed.as_millis().min(u64::MAX as u128) as u64,status,retry:retry.as_secs()};
        let _=sender.try_send(value); // Logging must never hold up a connection.
    }
}
pub fn initialize() {
    LOG.get_or_init(|| {
        // Windows first. macOS has a separate export-log facility.
        if !cfg!(windows) {return None}
        let mut path=PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
        for component in ["Visor","Companion","Diagnostics"] {
            path.push(component);
            if !path.exists() {fs::create_dir(&path).ok()?;}
            let metadata=fs::symlink_metadata(&path).ok()?;
            if !metadata.is_dir() || linked(&metadata) {return None}
        }
        let (sender,receiver)=mpsc::sync_channel::<Record>(128);
        std::thread::Builder::new().name("connection-diagnostics".into()).spawn(move || {
            let Ok(mut writer)=Writer::new(path,LIMIT) else {return};
            for record in receiver {if writer.write(record.line().as_bytes()).is_err() {break}}
        }).ok()?;
        Some(sender)
    });
}
fn linked(metadata:&fs::Metadata)->bool {
    #[cfg(windows)] {use std::os::windows::fs::MetadataExt; metadata.file_attributes()&0x400!=0}
    #[cfg(not(windows))] {metadata.file_type().is_symlink()}
}
fn open(path:&Path)->io::Result<File> {
    if let Ok(metadata)=fs::symlink_metadata(path) {
        if !metadata.is_file() || linked(&metadata) {return Err(io::Error::other("linked diagnostic file refused"))}
    }
    let mut options=OpenOptions::new();options.create(true).write(true).truncate(false);
    #[cfg(windows)] {use std::os::windows::fs::OpenOptionsExt; options.custom_flags(0x00200000);}
    let mut file=options.open(path)?;
    if !file.metadata()?.is_file() || linked(&file.metadata()?) {return Err(io::Error::other("invalid diagnostic file"))}
    file.seek(SeekFrom::End(0))?;Ok(file)
}
struct Writer {path:PathBuf,slot:usize,file:File,size:u64,limit:u64}
impl Writer {
    fn filename(path:&Path,slot:usize)->PathBuf {path.join(format!("connection-{slot}.log"))}
    fn new(path:PathBuf,limit:u64)->io::Result<Self> {
        let newest=|slot|fs::symlink_metadata(Self::filename(&path,slot)).and_then(|m|m.modified()).unwrap_or(UNIX_EPOCH);
        let slot=usize::from(newest(1)>newest(0));let file=open(&Self::filename(&path,slot))?;
        let size=file.metadata()?.len();Ok(Self{path,slot,file,size,limit})
    }
    fn write(&mut self,bytes:&[u8])->io::Result<()> {
        if bytes.len() as u64>self.limit {return Ok(())}
        if self.size+bytes.len() as u64>self.limit {
            self.slot=1-self.slot;self.file=open(&Self::filename(&self.path,self.slot))?;
            self.file.set_len(0)?;self.file.seek(SeekFrom::Start(0))?;self.size=0;
        }
        self.file.write_all(bytes)?;self.size+=bytes.len() as u64;Ok(())
    }
}
#[cfg(test)] mod tests {
    use super::*;
    #[test] fn arbitrary_private_text_cannot_enter_log() {
        let private="https://private/?token=secret ABCDE-FGHJK device-serial";
        let line=Record{at:0,step:Step::Network,area:area(private),elapsed_ms:5,status:429,retry:10}.line();
        assert!(line.contains("area=other"));assert!(!line.contains("secret"));assert!(!line.contains("ABCDE"));
        assert_eq!(area("/v1/relay/start"),"start");
    }
    #[test] fn rotation_keeps_only_two_bounded_files_and_latest_records() {
        let path=std::env::temp_dir().join(format!("visor-log-test-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&path).unwrap();
        {let mut writer=Writer::new(path.clone(),64).unwrap();for n in 0..100 {writer.write(format!("record {n:03}\n").as_bytes()).unwrap();}}
        let files=fs::read_dir(&path).unwrap().collect::<Result<Vec<_>,_>>().unwrap();assert_eq!(files.len(),2);
        let mut text=String::new();for file in &files {assert!(file.metadata().unwrap().len()<=64);text+=&fs::read_to_string(file.path()).unwrap();}
        assert!(text.contains("record 099"));assert!(!text.contains("record 000"));
        for file in files {fs::remove_file(file.path()).unwrap();}fs::remove_dir(path).unwrap();
    }
}
