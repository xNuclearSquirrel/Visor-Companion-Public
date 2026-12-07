//! Small native status window. All device workflow remains on the server.
use crate::{events::{self,Event},ui_state::Status,VERSION,WEBSITE};
use std::{collections::VecDeque,io,mem::zeroed,ptr::{null,null_mut},
    sync::{Arc,Mutex},thread,time::Instant};

use windows_sys::Win32::{Foundation::*,Graphics::Gdi::*,System::{LibraryLoader::*,Threading::*,DataExchange::*,Memory::*,SystemServices::{SS_RIGHT,SS_NOPREFIX,SS_OWNERDRAW}},
    UI::{Controls::{DRAWITEMSTRUCT,ODS_DISABLED,ODS_SELECTED,ODS_FOCUS,ODT_BUTTON},WindowsAndMessaging::*,Input::KeyboardAndMouse::EnableWindow,Shell::*,HiDpi::*}};

fn wide(text:&str)->Vec<u16>{text.encode_utf16().chain(Some(0)).collect()}
enum Update { Event(Event), Exited }
type Queue=Arc<Mutex<VecDeque<(u64,Update)>>>;
fn push(queue:&Queue,generation:u64,update:Update) {
    if let Ok(mut queue)=queue.lock(){if queue.len()>=32 {queue.pop_front();}queue.push_back((generation,update));}
}

struct Window {
    status:Status, queue:Queue, worker:Option<thread::JoinHandle<()>>, stopping:bool, quitting:bool, restart:bool,
    title:HWND,detail:HWND,code:HWND,expiry:HWND,copy:HWND,driver:HWND,reconnect:HWND,indicator:HWND,fonts:Vec<HFONT>,scale:i32,
}
impl Window {
    fn start(&mut self){
        if self.worker.is_some(){return}
        crate::cancellation::reset();self.stopping=false;self.restart=false;
        self.status.start();let queue=Arc::clone(&self.queue);let generation=self.status.generation;
        self.worker=Some(thread::spawn(move||{
            let sink_queue=Arc::clone(&queue);
            events::enable();events::set_sink(Some(Arc::new(move|event|push(&sink_queue,generation,Update::Event(event)))));
            let result=crate::relay::connect(WEBSITE);
            crate::cancellation::request();crate::cancellation::shutdown_native();
            if result.is_err(){push(&queue,generation,Update::Event(Event::RuntimeUnavailable));}
            events::set_sink(None);push(&queue,generation,Update::Exited);
        }));
    }
    fn stop(&mut self){self.stopping=true;crate::cancellation::request();}
    unsafe fn update(&mut self){
        self.status.tick(Instant::now());
        if let Ok(mut queue)=self.queue.lock(){while let Some((generation,event))=queue.pop_front(){
            match event {Update::Event(event)=>self.status.event(generation,event),Update::Exited=>self.status.exited(generation)}
        }}
        if self.worker.as_ref().is_some_and(|worker|worker.is_finished()){
            if let Some(worker)=self.worker.take(){let _=worker.join();}
        }
        self.status.tick(Instant::now());
        if self.stopping {
            self.status.title="Disconnecting...".into();
            self.status.detail="Finishing the current connection safely.".into();
            self.status.website_connected=false;self.status.code.clear();self.status.paused=false;
        }
        SetWindowTextW(self.title,wide(&self.status.title).as_ptr());
        SetWindowTextW(self.detail,wide(&self.status.detail).as_ptr());
        ShowWindow(self.driver,if self.status.driver_help&&!self.status.paused{SW_SHOW}else{SW_HIDE});
        ShowWindow(self.reconnect,if self.status.paused||self.status.pausing{SW_SHOW}else{SW_HIDE});
        EnableWindow(self.reconnect,self.status.paused as i32);
        ShowWindow(self.code,if self.status.driver_help||self.status.paused||self.status.pausing{SW_HIDE}else{SW_SHOW});
        ShowWindow(self.copy,if self.status.driver_help||self.status.paused||self.status.pausing{SW_HIDE}else{SW_SHOW});
        SetWindowTextW(self.code,wide(if self.status.code.is_empty(){"—"}else{&self.status.code}).as_ptr());
        let remaining=self.status.remaining(Instant::now());
        let expiry=if self.status.phase=="usb_problem"{"Checking again automatically.".into()}else if self.status.code.is_empty(){String::new()}else{format!("Pairing code · expires in {}:{:02}",remaining/60,remaining%60)};
        SetWindowTextW(self.expiry,wide(&expiry).as_ptr());EnableWindow(self.copy,(!self.status.code.is_empty()) as i32);
        let (title,style)=self.status.indicator();
        SetWindowTextW(self.indicator,wide(title).as_ptr());
        SetWindowLongPtrW(self.indicator,GWLP_USERDATA,style as isize);
        InvalidateRect(self.indicator,null(),0);
    }
}
unsafe fn copy_code(owner:HWND,code:&str){
    if !events::valid_code(code)||OpenClipboard(owner)==0{return}
    let text=wide(code);let memory=GlobalAlloc(GMEM_MOVEABLE,text.len()*2);
    if !memory.is_null(){let target=GlobalLock(memory);if !target.is_null(){
        std::ptr::copy_nonoverlapping(text.as_ptr(),target as *mut u16,text.len());GlobalUnlock(memory);
        if EmptyClipboard()==0 || SetClipboardData(13,memory).is_null(){GlobalFree(memory);}
    }else{GlobalFree(memory);}}
    CloseClipboard();
}

// Website palette, expressed as Win32 COLORREF (0x00bbggrr).
const BACKGROUND:u32=0x000f0807;
const PANEL:u32=0x002a1714;
const TEXT:u32=0x00fbf1ee;
const MUTED:u32=0x00c0a29a;
const ACCENT:u32=0x00ff8c6c;
unsafe fn fill(dc:HDC,rect:&RECT,color:u32){
    SetDCBrushColor(dc,color);FillRect(dc,rect,GetStockObject(DC_BRUSH) as HBRUSH);
}
unsafe fn paint_background(hwnd:HWND){
    let mut paint:PAINTSTRUCT=zeroed();let dc=BeginPaint(hwnd,&mut paint);
    let scale=GetDpiForSystem().max(96) as i32;
    let mut client:RECT=zeroed();GetClientRect(hwnd,&mut client);fill(dc,&client,BACKGROUND);
    let panel=RECT{left:24*scale/96,top:124*scale/96,right:616*scale/96,bottom:344*scale/96};
    fill(dc,&panel,PANEL);
    let accent=RECT{left:24*scale/96,top:124*scale/96,right:320*scale/96,bottom:127*scale/96};
    fill(dc,&accent,ACCENT);
    let accent=RECT{left:320*scale/96,top:124*scale/96,right:616*scale/96,bottom:127*scale/96};
    fill(dc,&accent,0x00ff6cb1);
    let icon=SendMessageW(hwnd,WM_GETICON,ICON_BIG as usize,0) as HICON;
    if !icon.is_null(){DrawIconEx(dc,24*scale/96,24*scale/96,icon,56*scale/96,56*scale/96,0,null_mut(),DI_NORMAL);}
    EndPaint(hwnd,&paint);
}
unsafe fn paint_button(item:&DRAWITEMSTRUCT){
    let dc=item.hDC;let saved=SaveDC(dc);
    let disabled=item.itemState&ODS_DISABLED!=0;let pressed=item.itemState&ODS_SELECTED!=0;
    let primary=item.CtlID==102||item.CtlID==106;
    let color=if disabled {PANEL}else if pressed {0x00834d43}else if primary {0x00d66b50}else {0x00402c25};
    fill(dc,&item.rcItem,color);
    SetBkMode(dc,TRANSPARENT as i32);SetTextColor(dc,if disabled{MUTED}else{TEXT});
    let font=SendMessageW(item.hwndItem,WM_GETFONT,0,0);if font!=0{SelectObject(dc,font as HGDIOBJ);}
    let mut text=[0u16;80];let len=GetWindowTextW(item.hwndItem,text.as_mut_ptr(),text.len() as i32);
    let mut rect=item.rcItem;DrawTextW(dc,text.as_ptr(),len,&mut rect,DT_CENTER|DT_VCENTER|DT_SINGLELINE);
    if item.itemState&ODS_FOCUS!=0{let mut focus=item.rcItem;InflateRect(&mut focus,-4,-4);DrawFocusRect(dc,&focus);}
    RestoreDC(dc,saved);
}

unsafe fn paint_indicator(item:&DRAWITEMSTRUCT){
    let dc=item.hDC;let saved=SaveDC(dc);let rect=item.rcItem;
    let scale=(rect.bottom-rect.top) as f32/40.0;
    fill(dc,&rect,0x00281a15);
    let border=CreatePen(PS_SOLID,1,0x00533e36);let old=SelectObject(dc,border as _);
    SelectObject(dc,GetStockObject(NULL_BRUSH));RoundRect(dc,rect.left,rect.top,rect.right,rect.bottom,(6.0*scale) as i32,(6.0*scale) as i32);
    SelectObject(dc,old);DeleteObject(border as _);
    let style=GetWindowLongPtrW(item.hwndItem,GWLP_USERDATA);
    let dot=if style&4!=0 {0x008dc34f}else{0x005bb8e9};
    let cx=rect.left+(18.0*scale) as i32;let cy=(rect.top+rect.bottom)/2;
    if style&1!=0 {
        let radius=(7.0*scale) as i32;let pen=CreatePen(PS_SOLID,(2.0*scale).max(1.0) as i32,0x008dc34f);
        SelectObject(dc,pen as _);Ellipse(dc,cx-radius,cy-radius,cx+radius,cy+radius);SelectObject(dc,old);DeleteObject(pen as _);
    }
    if style&2!=0 {
        let brush=CreateSolidBrush(dot);let before=SelectObject(dc,brush as _);SelectObject(dc,GetStockObject(NULL_PEN));
        let radius=(2.7*scale) as i32;Ellipse(dc,cx-radius,cy-radius,cx+radius+1,cy+radius+1);SelectObject(dc,before);DeleteObject(brush as _);
    }
    let mut text=[0u16;80];let len=GetWindowTextW(item.hwndItem,text.as_mut_ptr(),80);
    let mut label=rect;label.left+=(33.0*scale) as i32;label.right-=(8.0*scale) as i32;
    SetBkMode(dc,TRANSPARENT as i32);SetTextColor(dc,TEXT);
    let font=SendMessageW(item.hwndItem,WM_GETFONT,0,0);SelectObject(dc,font as _);
    DrawTextW(dc,text.as_ptr(),len,&mut label,DT_RIGHT|DT_VCENTER|DT_SINGLELINE|DT_END_ELLIPSIS);
    RestoreDC(dc,saved);
}

unsafe extern "system" fn procedure(hwnd:HWND,message:u32,wparam:WPARAM,lparam:LPARAM)->LRESULT{
    // Notifications can be reentrant. Keep all Rust state in the outer message
    // loop; this callback paints controls or posts actions and never borrows Window.
    match message {
        WM_PAINT=>{paint_background(hwnd);0},
        WM_CTLCOLORSTATIC|WM_CTLCOLOREDIT=>{
            let dc=wparam as HDC;let id=GetDlgCtrlID(lparam as HWND);
            let background=if (201..=204).contains(&id){PANEL}else{BACKGROUND};
            SetBkColor(dc,background);SetTextColor(dc,if id==203{ACCENT}else if id==201||id==210{TEXT}else{MUTED});
            SetDCBrushColor(dc,background);GetStockObject(DC_BRUSH) as LRESULT
        },
        WM_DRAWITEM=>{let item=&*(lparam as *const DRAWITEMSTRUCT);if item.CtlID==212 {paint_indicator(item);1}
            else if item.CtlType==ODT_BUTTON{paint_button(item);1}else{DefWindowProcW(hwnd,message,wparam,lparam)}},
        WM_CLOSE=>{PostMessageW(hwnd,WM_APP+1,0,0);0},
        WM_COMMAND=>{if (wparam>>16)==0 {PostMessageW(hwnd,WM_APP+2,wparam,0);}0},
        WM_TIMER=>{PostMessageW(hwnd,WM_APP+3,0,0);0},
        WM_DESTROY=>{KillTimer(hwnd,1);PostQuitMessage(0);0},
        _=>DefWindowProcW(hwnd,message,wparam,lparam)
    }
}
unsafe fn action(window:&mut Window,hwnd:HWND,message:u32,wparam:WPARAM){
    match message {
        value if value==WM_APP+3=>{
            window.update();
            if window.stopping && window.worker.is_none(){
                if window.quitting {DestroyWindow(hwnd);}
                else if window.restart {window.start();}
            }
        },
        value if value==WM_APP+2=>{match wparam & 0xffff {
            101=>{window.status.tick(Instant::now());copy_code(hwnd,&window.status.code);},
            102=>{ShellExecuteW(hwnd,wide("open").as_ptr(),wide(WEBSITE).as_ptr(),null(),null(),SW_SHOWNORMAL);},
            105=>{if window.status.driver_help {ShellExecuteW(hwnd,wide("open").as_ptr(),wide("https://www.dji.com/downloads/softwares/dji-assistant-2-consumer-drones-series").as_ptr(),null(),null(),SW_SHOWNORMAL);}},
            106=>{if window.status.paused && !window.stopping {window.restart=true;window.stop();window.update();}},
            104=>{PostMessageW(hwnd,WM_CLOSE,0,0);},_=>{}
        }},
        value if value==WM_APP+1=>{
            if window.status.needs_interruption_warning() && MessageBoxW(hwnd,
                wide("Closing disconnects the website. If an installation is running, keep USB and power connected and wait for its result.\n\nClose the companion now?").as_ptr(),
                wide("Close companion").as_ptr(),MB_YESNO|MB_ICONWARNING|MB_DEFBUTTON2)!=IDYES{return}
            window.quitting=true;window.stop();window.update();
        },
        _=>{}
    }
}

unsafe fn control(window:&mut Window,parent:HWND,class:&str,text:&str,style:u32,id:u16,rect:(i32,i32,i32,i32),font:HFONT)->HWND {
    let scale=window.scale;let (x,y,w,h)=rect;
    let style=style|if class=="STATIC"{SS_NOPREFIX}else{0};
    let hwnd=CreateWindowExW(0,wide(class).as_ptr(),wide(text).as_ptr(),WS_CHILD|WS_VISIBLE|style,
        x*scale/96,y*scale/96,w*scale/96,h*scale/96,parent,id as usize as _,GetModuleHandleW(null()),null());
    SendMessageW(hwnd,WM_SETFONT,font as usize,1);hwnd
}
unsafe fn font(window:&mut Window,size:i32,weight:i32)->HFONT {
    let handle=CreateFontW(-size*window.scale/96,0,0,0,weight as i32,0,0,0,DEFAULT_CHARSET as u32,OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,CLEARTYPE_QUALITY as u32,DEFAULT_PITCH as u32,wide("Segoe UI").as_ptr());
    window.fonts.push(handle);handle
}

pub fn fatal(){unsafe{MessageBoxW(null_mut(),wide("The companion could not open its window. Please download a fresh copy and try again.").as_ptr(),
    wide("Visor Companion").as_ptr(),MB_OK|MB_ICONERROR);}}

pub fn run()->io::Result<()> {unsafe {
    // One desktop instance per Windows login session, across all release caches.
    // Repeated launches focus the existing window instead of competing for USB.
    let mutex_name=wide("Local\\VisorCompanionDesktop");
    let singleton=CreateMutexW(null(),0,mutex_name.as_ptr());let mutex_error=GetLastError();
    if singleton.is_null(){return Err(io::Error::last_os_error())}
    struct Singleton(HANDLE);impl Drop for Singleton {fn drop(&mut self){unsafe{CloseHandle(self.0);}}}
    let already=mutex_error==ERROR_ALREADY_EXISTS;let _singleton=Singleton(singleton);
    if already {
        let existing=FindWindowW(wide("VisorCompanionDesktopV1").as_ptr(),null());
        if !existing.is_null(){ShowWindow(existing,SW_RESTORE);SetForegroundWindow(existing);}
        else {MessageBoxW(null_mut(),wide("Visor Companion is already starting. Check your taskbar for its window.").as_ptr(),wide("Visor Companion").as_ptr(),MB_OK|MB_ICONINFORMATION);}
        return Ok(())
    }
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let scale=GetDpiForSystem().max(96) as i32;
    let mut window=Box::new(Window{status:Status::default(),queue:Arc::new(Mutex::new(VecDeque::new())),worker:None,stopping:false,quitting:false,restart:false,
        title:null_mut(),detail:null_mut(),code:null_mut(),expiry:null_mut(),copy:null_mut(),driver:null_mut(),reconnect:null_mut(),indicator:null_mut(),fonts:Vec::new(),scale});
    let name=wide("VisorCompanionDesktopV1");let instance=GetModuleHandleW(null());
    let class=WNDCLASSW{lpfnWndProc:Some(procedure),hInstance:instance,lpszClassName:name.as_ptr(),
        hCursor:LoadCursorW(null_mut(),IDC_ARROW),hbrBackground:null_mut(),..zeroed()};
    if RegisterClassW(&class)==0{return Err(io::Error::last_os_error())}
    let style=WS_OVERLAPPED|WS_CAPTION|WS_SYSMENU|WS_MINIMIZEBOX|WS_CLIPCHILDREN;
    let mut rect=RECT{left:0,top:0,right:640*scale/96,bottom:440*scale/96};AdjustWindowRectEx(&mut rect,style,0,0);
    let hwnd=CreateWindowExW(0,name.as_ptr(),wide("Visor Companion").as_ptr(),style,CW_USEDEFAULT,CW_USEDEFAULT,
        rect.right-rect.left,rect.bottom-rect.top,null_mut(),null_mut(),instance,null());
    if hwnd.is_null(){return Err(io::Error::last_os_error())}
    // PNG icon bytes are embedded directly; no runtime asset path or resource compiler.
    let icon_bytes=include_bytes!("../assets/visor-icon-256.png");
    let icon=CreateIconFromResourceEx(icon_bytes.as_ptr(),icon_bytes.len() as u32,1,0x00030000,0,0,LR_DEFAULTCOLOR);
    if !icon.is_null(){SendMessageW(hwnd,WM_SETICON,ICON_BIG as usize,icon as isize);SendMessageW(hwnd,WM_SETICON,ICON_SMALL as usize,icon as isize);}
    let normal=font(&mut window,16,400);let small=font(&mut window,13,400);
    let heading=font(&mut window,24,600);let code=font(&mut window,32,600);
    control(&mut window,hwnd,"STATIC","VISOR",0,210,(94,23,300,31),heading);
    control(&mut window,hwnd,"STATIC","COMPANION",0,0,(95,60,300,20),small);
    control(&mut window,hwnd,"STATIC",VERSION,SS_RIGHT as u32,0,(414,93,202,22),small);
    window.indicator=control(&mut window,hwnd,"STATIC","Not connected",SS_OWNERDRAW as u32,212,(460,30,156,40),small);
    control(&mut window,hwnd,"STATIC",WEBSITE,0,0,(24,93,380,22),small);
    window.title=control(&mut window,hwnd,"STATIC","Connecting",0,201,(44,148,552,32),heading);
    window.detail=control(&mut window,hwnd,"STATIC","",0,202,(44,190,552,52),normal);
    window.code=control(&mut window,hwnd,"EDIT","—",ES_CENTER as u32|ES_READONLY as u32,203,(44,252,342,46),code);
    window.copy=control(&mut window,hwnd,"BUTTON","Copy code",WS_TABSTOP|BS_OWNERDRAW as u32,101,(406,252,190,44),normal);
    window.driver=control(&mut window,hwnd,"BUTTON","Download DJI Assistant",WS_TABSTOP|BS_OWNERDRAW as u32,105,(44,252,280,44),normal);
    window.reconnect=control(&mut window,hwnd,"BUTTON","Reconnect",WS_TABSTOP|BS_OWNERDRAW as u32,106,(44,252,190,44),normal);
    window.expiry=control(&mut window,hwnd,"STATIC","",0,204,(44,309,552,22),small);
    control(&mut window,hwnd,"BUTTON","Open website",WS_TABSTOP|BS_OWNERDRAW as u32,102,(24,364,190,44),normal);
    control(&mut window,hwnd,"BUTTON","Quit",WS_TABSTOP|BS_OWNERDRAW as u32,104,(506,364,110,44),normal);
    window.start();window.update();SetTimer(hwnd,1,250,None);ShowWindow(hwnd,SW_SHOW);UpdateWindow(hwnd);
    let mut message:MSG=zeroed();
    loop {
        let result=GetMessageW(&mut message,null_mut(),0,0);if result<=0{break}
        if message.hwnd==hwnd && (WM_APP+1..=WM_APP+3).contains(&message.message){action(&mut window,hwnd,message.message,message.wParam);}
        else if IsDialogMessageW(hwnd,&message)==0{TranslateMessage(&message);DispatchMessageW(&message);}
    }
    window.stop();if let Some(worker)=window.worker.take(){let _=worker.join();}if !icon.is_null(){DestroyIcon(icon);}for handle in &window.fonts{DeleteObject(*handle as _);}Ok(())
}}

