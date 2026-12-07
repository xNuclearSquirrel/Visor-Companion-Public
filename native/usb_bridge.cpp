// Native device transport and operation handlers.
#include "device/windows_libusb_channel.h"
#include "device/transport_cancel.h"
#include "device/dji_file_transfer.h"
#include "device/stock_bootstrap.h"
#include "device/bulk_wire.h"
#include "device/bulk_channel_limits.h"
#include "device/authorized_duml.h"
#include "upload_progress.h"
#include "memory_stage.h"
#include "nlohmann/json.hpp"
#include <windows.h>
#include <setupapi.h>
#include <cfgmgr32.h>
#include "usb_diagnostics.h"
#include <filesystem>
#include <fstream>
#include <mutex>
#include <cstring>
#include <cwctype>
#include <optional>

namespace {
using Json=nlohmann::json;
std::mutex lock;
visor::companion::UploadProgress upload_progress;
struct UploadScope {
    std::uint64_t generation;
    explicit UploadScope(std::uint64_t total):generation(upload_progress.begin(total)){}
    ~UploadScope(){upload_progress.end(generation);}
    visor::device::DjiFileProgress callback() const {
        const auto current=generation;
        return [current](std::uint64_t completed,std::uint64_t total){upload_progress.update(current,completed,total);};
    }
};
std::unique_ptr<visor::device::BulkChannel> channel;
std::string pinned,encoded;
struct StockStage {
    std::filesystem::path path;
    std::string name;
    std::uint64_t size=0;
    std::uint64_t written=0;
    std::unique_ptr<visor::companion::MemoryStage> memory;
};
std::optional<StockStage> stock_stage;
void clear_stock_stage(){
    if(stock_stage){std::error_code ignored;if(!stock_stage->path.empty())std::filesystem::remove(stock_stage->path,ignored);stock_stage.reset();}
}
bool stock_name(const std::string& name){
    constexpr const char* prefix="visor-upload-";
    constexpr const char* suffix=".visorpart";
    if(name.size()<strlen(prefix)+1+strlen(suffix)||name.size()>128||name.rfind(prefix,0)!=0||
       name.compare(name.size()-strlen(suffix),strlen(suffix),suffix)!=0)return false;
    for(size_t i=strlen(prefix);i<name.size()-strlen(suffix);++i){
        const auto c=name[i];if(!((c>='a'&&c<='z')||(c>='0'&&c<='9')||c=='-'))return false;
    }
    return true;
}
void need(bool yes,const char* message){if(!yes)throw std::runtime_error(message);}
std::string narrow(const std::wstring& text){
    if(text.empty())return {};
    const int size=WideCharToMultiByte(CP_UTF8,WC_ERR_INVALID_CHARS,text.data(),static_cast<int>(text.size()),nullptr,0,nullptr,nullptr);
    need(size>0,"invalid local text");std::string result(size,'\0');
    WideCharToMultiByte(CP_UTF8,WC_ERR_INVALID_CHARS,text.data(),static_cast<int>(text.size()),result.data(),size,nullptr,nullptr);return result;
}
Json presence(){
    auto devices=SetupDiGetClassDevsW(nullptr,L"USB",nullptr,DIGCF_PRESENT|DIGCF_ALLCLASSES);
    need(devices!=INVALID_HANDLE_VALUE,"USB enumeration failed");int count=0;std::string serial;
    try{
        SP_DEVINFO_DATA entry{};entry.cbSize=sizeof(entry);
        for(DWORD index=0;;++index){
            if(!SetupDiEnumDeviceInfo(devices,index,&entry)){need(GetLastError()==ERROR_NO_MORE_ITEMS,"incomplete USB enumeration");break;}
            wchar_t value[512]{};need(SetupDiGetDeviceInstanceIdW(devices,&entry,value,512,nullptr)!=0,"USB identity unavailable");
            std::wstring id(value);for(auto& c:id)c=static_cast<wchar_t>(std::towupper(c));
            if(id.rfind(L"USB\\VID_2CA3&PID_0020\\",0)==0){++count;std::wstring original(value);serial=narrow(original.substr(original.find_last_of(L'\\')+1));}
        }
    }catch(...){SetupDiDestroyDeviceInfoList(devices);throw;}
    SetupDiDestroyDeviceInfoList(devices);return {{"count",count},{"serial",count==1?serial:""}};
}
Json usb_diagnostics(){
    // PnP observation only: do not claim a USB function or send device commands.
    const auto attached=presence();
    if(attached.at("count")!=1)return {{"status",attached.at("count")==0?"absent":"multiple"}};
    auto devices=SetupDiGetClassDevsW(nullptr,L"USB",nullptr,DIGCF_PRESENT|DIGCF_ALLCLASSES);
    if(devices==INVALID_HANDLE_VALUE)return {{"status","unknown"}};
    std::vector<visor::companion::DriverObservation> functions;
    bool complete=true;
    SP_DEVINFO_DATA entry{};entry.cbSize=sizeof(entry);
    for(DWORD index=0;;++index){
        if(!SetupDiEnumDeviceInfo(devices,index,&entry)){complete=GetLastError()==ERROR_NO_MORE_ITEMS;break;}
        wchar_t instance[512]{};
        if(!SetupDiGetDeviceInstanceIdW(devices,&entry,instance,512,nullptr)){complete=false;break;}
        std::wstring id(instance);for(auto& ch:id)ch=static_cast<wchar_t>(std::towupper(ch));
        if(id.rfind(L"USB\\VID_2CA3&PID_0020&MI_",0)!=0)continue;
        wchar_t compatible[2048]{};DWORD type=0;
        if(!SetupDiGetDeviceRegistryPropertyW(devices,&entry,SPDRP_COMPATIBLEIDS,&type,
                reinterpret_cast<PBYTE>(compatible),sizeof(compatible)-2*sizeof(wchar_t),nullptr)) {complete=false;continue;}
        bool control=false;
        if(type==REG_MULTI_SZ)for(const wchar_t* p=compatible;*p;p+=wcslen(p)+1){
            std::wstring value(p);for(auto& ch:value)ch=static_cast<wchar_t>(std::towupper(ch));
            if(value==L"USB\\CLASS_FF&SUBCLASS_43&PROT_01")control=true;
        }
        if(!control)continue; // Never classify storage, RNDIS, ACM or ADB as control.
        wchar_t service[256]{},driver[512]{};
        const bool installed=SetupDiGetDeviceRegistryPropertyW(devices,&entry,SPDRP_SERVICE,nullptr,
            reinterpret_cast<PBYTE>(service),sizeof(service),nullptr) && service[0] &&
            SetupDiGetDeviceRegistryPropertyW(devices,&entry,SPDRP_DRIVER,nullptr,
            reinterpret_cast<PBYTE>(driver),sizeof(driver),nullptr) && driver[0];
        ULONG state=0,problem=0;
        const bool known=CM_Get_DevNode_Status(&state,&problem,entry.DevInst,0)==CR_SUCCESS;
        functions.push_back({known,installed,known && (state&DN_HAS_PROBLEM)?problem:0});
    }
    SetupDiDestroyDeviceInfoList(devices);
    const auto after=presence();
    if(after!=attached)return {{"status","unknown"}};
    return {{"status",complete?visor::companion::driver_status(functions):"unknown"}};
}
std::string hex(const std::string& bytes){const char* digits="0123456789abcdef";std::string text; text.reserve(bytes.size()*2);for(unsigned char c:bytes){text+=digits[c>>4];text+=digits[c&15];}return text;}
std::string bytes(const std::string& text,size_t maximum){
    need(text.size()%2==0&&text.size()/2<=maximum,"relay bytes exceed bound");std::string result;result.reserve(text.size()/2);
    auto digit=[](char c){if(c>='0'&&c<='9')return c-'0';if(c>='a'&&c<='f')return c-'a'+10;throw std::runtime_error("invalid relay hex");};
    for(size_t i=0;i<text.size();i+=2)result+=static_cast<char>(digit(text[i])*16+digit(text[i+1]));return result;
}
void exact(){auto value=presence();need(value.at("count")==1&&!pinned.empty()&&value.at("serial")==pinned,"USB target changed or ambiguous");}
Json observe(){
    // Report only our own debugger attachment and transport capabilities.
    // Keep the legacy schema explicit about omitted surveys, not falsely clean.
    Json result{{"usb_diagnostics_protocol",1},{"stock_bootstrap_protocol",1},{"stock_identity_protocol",1},{"processes",Json::array()},{"drivers",Json::array()},
        {"notes",Json::array({"System-wide process, driver-service and BIOS surveys are intentionally not collected."})},
        {"host_observation_profile","minimal-v1"},{"debugger_present",IsDebuggerPresent()!=0},
        {"os","windows"},{"arch","x86_64"}};
    return result;
}
Json run(const Json& request){
    const auto op=request.at("op").get<std::string>();
    if(op=="host.observe")return observe();
    if(op=="usb.presence")return presence();
    if(op=="usb.diagnostics")return usb_diagnostics();
    if(op=="close"||op=="usb.release"){channel.reset();clear_stock_stage();pinned.clear();return Json::object();}
    if(op=="stock.stage.abort"){clear_stock_stage();return Json::object();}
    if(op=="bind"||op=="usb.bind"){
        need(pinned.empty(),"relay target is already bound");auto value=presence();
        auto serial=request.at("serial").get<std::string>();need(!serial.empty()&&serial.size()<=128&&serial.find_first_not_of("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789._:-")==std::string::npos,"invalid relay target");
        need(value.at("count")==1&&value.at("serial")==serial,"connect exactly one intended USB device");
        need(visor::device::pin_windows_usb_target(serial),"USB handle target could not be pinned");
        pinned=serial;return Json::object();
    }
    if(op=="bulk.close"){channel.reset();return Json::object();}
    exact();
    if(op=="bulk.open"){
        need(!channel&&!stock_stage,"USB channel is busy");
        const auto timeout=visor::device::bulk_exchange_timeout_ms(request);
        auto opened=visor::device::open_windows_libusb_channel(0x2ca3,0x0020,-1,timeout,pinned);
        if(!opened.channel)throw std::runtime_error(opened.error.empty()?"USB channel unavailable":opened.error);
        exact();
        channel=std::move(opened.channel);return {{"timeout_ms",timeout}};
    }
    if(op=="bulk.exchange"){
        need(bool(channel),"USB channel is closed");auto raw=bytes(request.at("hex"),1024);auto frame=visor::device::decode_bulk_frame({raw.begin(),raw.end()});
        need(frame.ok,"invalid transport frame");auto response=channel->exchange(frame.frame);if(!response.ok)return {{"ok",false},{"error",response.error}};
        auto payload=visor::device::encode_bulk_frame(response.frame);return {{"ok",true},{"hex",hex({payload.begin(),payload.end()})}};
    }
    if(op=="stock.identity"){
        need(!channel&&!stock_stage,"stock identity requires an idle USB channel");
        need(request.size()==2&&request.at("production_sn").is_string(),"invalid stock identity envelope");
        const auto result=visor::device::read_dji_stock_identity(request.at("production_sn").get<std::string>());
        exact();
        return {{"ok",result.ok},{"production_sn",result.production_sn},{"hardware",result.hardware},
            {"firmware",result.firmware},{"error",result.error}};
    }
    if(op=="stock.bootstrap.launch"){
        need(!channel&&!stock_stage,"stock launch requires an idle USB channel");
        const auto& launch=request.at("launch");
        need(launch.is_object()&&launch.size()==5,"invalid stock bootstrap envelope");
        const visor::device::StockBootstrapRequest value{launch.at("session_id"),launch.at("production_sn"),
            launch.at("hardware"),launch.at("firmware"),launch.at("launcher_sha256")};
        need(visor::device::valid_stock_bootstrap_request(value),"unsupported stock bootstrap profile");
        const auto result=visor::device::launch_dji_stock_bootstrap(value);
        const auto state=result.dispatch==visor::device::StockBootstrapDispatch::Dispatched?"dispatched":
            result.dispatch==visor::device::StockBootstrapDispatch::PreparationIncomplete?"preparation-incomplete":
            result.dispatch==visor::device::StockBootstrapDispatch::NotDispatched?"not-dispatched":"unknown";
        return {{"dispatch",state},{"error",result.error}};
    }
    if(op=="stock.stage.small"){
        need(!channel&&!stock_stage,"stock upload requires an idle USB channel");
        const auto name=request.at("name").get<std::string>();
        need(stock_name(name),"invalid stock staging name");
        auto data=bytes(request.at("hex"),256*1024);
        need(!data.empty(),"empty stock staging file");
        UploadScope updates(data.size());
        const auto result=visor::device::upload_dji_bytes({data.begin(),data.end()},name,updates.callback());
        return {{"ok",result.ok},{"error",result.error}};
    }
    if(op=="stock.stage.begin"){
        need(!channel&&!stock_stage,"stock staging requires an idle USB channel");
        const auto name=request.at("name").get<std::string>();
        need(stock_name(name),"invalid stock staging name");
        need(request.at("size").is_number_unsigned(),"invalid stock staging size");
        const auto size=request.at("size").get<std::uint64_t>();
        // Bound the staging allocation.

        constexpr std::uint64_t max_stock_stage = 128ULL * 1024ULL * 1024ULL;
        if (size == 0 || size > max_stock_stage)
            throw std::runtime_error("stock staging size " + std::to_string(size) +
                " exceeds " + std::to_string(max_stock_stage) + " byte bound");
        if(size<=visor::companion::MemoryStage::limit){
            auto memory=std::make_unique<visor::companion::MemoryStage>(size);
            stock_stage=StockStage{{},name,size,0,std::move(memory)};
            return {{"size",size},{"max_chunk_size",4*1024*1024}};
        }
        wchar_t directory[MAX_PATH]{},file[MAX_PATH]{};
        need(GetTempPathW(MAX_PATH,directory)>0&&GetTempFileNameW(directory,L"vsr",0,file)!=0,
             "could not create stock staging file");
        stock_stage=StockStage{file,name,size,0};
        return {{"size",size},{"max_chunk_size",4*1024*1024}};
    }
    if(op=="stock.stage.chunk"){
        need(bool(stock_stage),"stock staging was not started");
        need(request.at("offset").is_number_unsigned()&&
             request.at("offset").get<std::uint64_t>()==stock_stage->written,
             "stock staging offset mismatch");
        const auto data=bytes(request.at("hex").get<std::string>(),4*1024*1024);
        need(!data.empty()&&stock_stage->written+data.size()<=stock_stage->size,
             "stock staging chunk exceeds bound");
        if(stock_stage->memory)stock_stage->memory->append_string(stock_stage->written,data);
        else {
            std::ofstream output(stock_stage->path,std::ios::binary|std::ios::app);
            output.write(data.data(),static_cast<std::streamsize>(data.size()));output.flush();
            need(bool(output),"stock staging write failed");
        }
        stock_stage->written+=data.size();
        return {{"written",stock_stage->written}};
    }
    if(op=="stock.stage.commit"){
        need(!channel&&bool(stock_stage)&&stock_stage->written==stock_stage->size&&
             (stock_stage->memory ? stock_stage->memory->complete() : std::filesystem::file_size(stock_stage->path)==stock_stage->size),
             "stock staging is incomplete");
        if(request.contains("size"))need(request.at("size").is_number_unsigned()&&
            request.at("size").get<std::uint64_t>()==stock_stage->size,"stock commit size changed");
        const auto path=stock_stage->path;
        const auto name=stock_stage->name;
        try{
            UploadScope updates(stock_stage->size);
            const auto result=stock_stage->memory
                ? visor::device::upload_dji_bytes(stock_stage->memory->take(),name,updates.callback())
                : visor::device::upload_dji_file(path,name,updates.callback());
            clear_stock_stage();
            return {{"ok",result.ok},{"error",result.error}};
        }catch(...){clear_stock_stage();throw;}
    }
    if(op=="stock.discard"){
        need(!channel,"close managed USB before stock discard");
        const auto name=request.at("name").get<std::string>();
        need(stock_name(name),"invalid stock discard name");
        const auto result=visor::device::discard_dji_staged_file(name);
        return {{"ok",result.ok},{"error",result.error}};
    }
    if(op=="stock.read"){
        need(!channel,"close managed USB before stock read");
        const auto kind=request.at("kind").get<std::string>();
        const auto value=request.at("value").get<std::string>();
        const auto timeout=request.value("timeout_seconds",90);
        need(timeout>=1&&timeout<=90,"invalid stock read deadline");
        const auto result=kind=="evidence"
            ?visor::device::read_dji_core_evidence(value,std::chrono::seconds(timeout))
            :kind=="receipt"?visor::device::read_dji_stock_status(value)
            :visor::device::DjiFileReadResult{false,{},"unsupported stock read kind"};
        need(result.bytes.size()<=4096,"stock read exceeds response bound");
        return {{"ok",result.ok},{"hex",hex({result.bytes.begin(),result.bytes.end()})},
                {"error",result.error}};
    }
    if(op=="duml.send"){
        need(!channel,"close managed USB before stock transfer");visor::device::AuthorizedDumlOperation operation;
        for(auto field:{"destination","command_set","command_id"})need(request.at(field).is_number_unsigned()&&request.at(field).get<unsigned>()<=255,"invalid transport field");
        operation.destination=request.at("destination");operation.command_set=request.at("command_set");operation.command_id=request.at("command_id");
        need(request.at("payload").is_array()&&request.at("payload").size()<=64,"transport payload exceeds bound");
        for(const auto& value:request.at("payload")){need(value.is_number_unsigned()&&value.get<unsigned>()<=255,"invalid transport byte");operation.payload.push_back(value);}
        operation.disconnect_expected=request.at("disconnect_expected");
        auto response=visor::device::send_authorized_duml(operation,std::chrono::seconds(5));
        return {{"sent",response.sent},{"acknowledged",response.acknowledged},{"response",response.response},{"error",response.error}};
    }
    throw std::runtime_error("unknown transport primitive");
}
}
extern "C" int visor_relay_invoke(const char* input,unsigned length) noexcept {
    std::lock_guard guard(lock);try{
        need(input&&length<=12*1024*1024,"transport request exceeds bound");auto request=Json::parse(input,input+length);
        encoded=Json{{"ok",true},{"result",run(request)}}.dump();
    }catch(const std::exception& error){encoded=Json{{"ok",false},{"error",error.what()}}.dump();}
    catch(...){encoded="{\"ok\":false,\"error\":\"transport failed\"}";}
    if(encoded.size()>36*1024*1024)return -1;return static_cast<int>(encoded.size());
}
extern "C" int visor_relay_read(char* output,unsigned capacity) noexcept {
    std::lock_guard guard(lock);if(!output||capacity<encoded.size())return -1;
    std::memcpy(output,encoded.data(),encoded.size());const auto size=encoded.size();encoded.clear();return static_cast<int>(size);
}
// Host-memory observation only. Never takes the operation mutex, opens USB,
// performs I/O or changes the outstanding operation or its result.
extern "C" int visor_relay_upload_progress(std::uint64_t* output,unsigned capacity) noexcept {
    if(!output||capacity<4)return -1;
    const auto value=upload_progress.snapshot();
    output[0]=value.generation;output[1]=value.completed;output[2]=value.total;output[3]=value.active;
    return 4;
}

extern "C" void visor_transport_cancel(int value){visor::device::transport_cancel_flag.store(value!=0);}
