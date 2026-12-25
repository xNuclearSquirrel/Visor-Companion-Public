#include "device/stock_bootstrap.h"
#include "device/product_serial.h"

#include <algorithm>
#include <cstdio>
#include <map>
#include <regex>
#include <stdexcept>
#include <set>
#include <sstream>

namespace visor::device {
namespace {
using Bytes = std::vector<std::uint8_t>;
constexpr const char* imported = "/data/export/imported/";
constexpr const char* exported = "/data/export/exported/";
constexpr const char* sys_perf = "/blackbox/system/sys_perf/";
constexpr const char* owner = "/tmp/visor-stock-bootstrap.owner";

bool hex(const std::string& value, std::size_t size) {
    return value.size() == size && value.find_first_not_of("0123456789abcdef") == std::string::npos;
}
bool supported_build(const std::string& hardware, const std::string& firmware) {
    return (hardware == "e3t_zv902" &&
        (firmware == "29020" || firmware == "35808" || firmware == "38460" ||
         firmware == "41562")) ||
        (hardware == "e3t_zv300" && firmware == "35808");
}
void need(bool condition, const char* error) {
    if (!condition) throw std::runtime_error(error);
}
std::string trim(std::string text) {
    const auto begin = text.find_first_not_of(" \r\n\t");
    if (begin == std::string::npos) return {};
    return text.substr(begin, text.find_last_not_of(" \r\n\t") - begin + 1);
}
std::string property(const std::string& text, const std::string& key) {
    need(text.find('\0') == std::string::npos, "Invalid stock configuration text.");
    std::istringstream lines(text);
    std::string line, result;
    bool found = false;
    while (std::getline(lines, line)) {
        line = trim(line);
        if (line.empty() || line[0] == '#') continue;
        const auto equal = line.find('=');
        if (equal == std::string::npos || trim(line.substr(0, equal)) != key) continue;
        need(!found, "Ambiguous stock configuration property.");
        found = true; result = trim(line.substr(equal + 1));
    }
    need(found, "Required stock configuration property is missing.");
    return result;
}
std::string quote(const std::string& value) {
    need(value.find('\0') == std::string::npos, "Invalid bootstrap shell text.");
    std::string out = "'";
    for (const auto c : value) out += c == '\'' ? "'\\''" : std::string(1, c);
    return out + "'";
}
void le16(Bytes& data, std::size_t value) {
    need(value <= 65535, "DCS path exceeds wire bound.");
    data.push_back(static_cast<std::uint8_t>(value));
    data.push_back(static_cast<std::uint8_t>(value >> 8));
}
void le32(Bytes& data, std::size_t value) {
    for (unsigned shift = 0; shift < 32; shift += 8)
        data.push_back(static_cast<std::uint8_t>(value >> shift));
}
void path(Bytes& data, const std::string& value) {
    need(value.size() < 200 && value.find('\0') == std::string::npos, "DCS path exceeds bound.");
    le16(data, value.size() + 1);
    data.insert(data.end(), value.begin(), value.end()); data.push_back(0);
}

struct Member { std::string name, content, target; };
Bytes archive(const std::vector<Member>& members) {
    Bytes tar;
    auto number = [](char* out, std::size_t size, std::size_t value) {
        const auto written = std::snprintf(out, size, "%0*llo", static_cast<int>(size - 1),
            static_cast<unsigned long long>(value));
        need(written > 0 && static_cast<std::size_t>(written) < size, "USTAR numeric overflow.");
    };
    for (const auto& item : members) {
        const auto archive_name = "./" + item.name;
        need(!item.name.empty() && archive_name.size() < 100 && item.target.size() <= 100,
            "Bootstrap USTAR name or link exceeds its bound.");
        need(item.name.find_first_not_of("abcdefghijklmnopqrstuvwxyz0123456789_.-") == std::string::npos,
            "Invalid bootstrap archive member.");
        std::array<char, 512> header{};
        // Preserve the required archive member prefix.

        std::copy(archive_name.begin(), archive_name.end(), header.begin());
        number(header.data() + 100, 8, 0600); number(header.data() + 108, 8, 0);
        number(header.data() + 116, 8, 0);
        number(header.data() + 124, 12, item.target.empty() ? item.content.size() : 0);
        number(header.data() + 136, 12, 0);
        std::fill(header.begin() + 148, header.begin() + 156, ' ');
        header[156] = item.target.empty() ? '0' : '2';
        std::copy(item.target.begin(), item.target.end(), header.begin() + 157);
        std::copy_n("ustar", 5, header.begin() + 257);
        header[263] = header[264] = '0';
        std::size_t sum = 0;
        for (unsigned char c : header) sum += c;
        number(header.data() + 148, 7, sum); header[155] = ' ';
        tar.insert(tar.end(), header.begin(), header.end());
        if (item.target.empty()) {
            tar.insert(tar.end(), item.content.begin(), item.content.end());
            tar.resize((tar.size() + 511) / 512 * 512, 0);
        }
    }
    tar.resize(tar.size() + 1024, 0);
    need(tar.size() <= 32768, "Bootstrap archive exceeds bound.");
    return tar;
}

class Dcs {
public:
    explicit Dcs(const StockBootstrapIo& io) : io_(io) {}
    DumlDispatchResult send(std::uint8_t set, std::uint8_t id, Bytes payload,
                            std::uint8_t source = 0x0a, std::uint8_t flags = 0x40) {
        return io_.exchange({source, 0x97, 0, set, id, std::move(payload), flags});
    }
    static bool matched(const DumlDispatchResult& result) {
        return result.write == DumlWriteState::Complete && result.reply == DumlReplyState::Matched;
    }
    Bytes command(std::uint8_t operation, const std::string& name,
                  const std::string& destination = {}) {
        Bytes payload{operation}; path(payload, name);
        if (!destination.empty()) path(payload, destination);
        const auto result = send(0x50, 0x10, std::move(payload));
        need(matched(result), "DCS operation was not acknowledged; no replay attempted.");
        return result.response;
    }
    void expect(std::uint8_t operation, const std::string& name,
                Bytes expected, const std::string& destination = {}) {
        need(command(operation, name, destination) == expected, "Unexpected DCS operation status.");
    }
    Bytes listing(const std::string& directory) {
        const auto reply = command(1, directory);
        need(reply.size() >= 4 && reply[0] == 0 && reply[1] == 1 &&
             (reply[2] | (reply[3] << 8)) <= 256, "Invalid or excessive DCS directory listing.");
        return reply;
    }
    // Validate the operation-specific listing.


    void empty_imports() { need(listing(imported) == Bytes({0,1,0,0}), "DCS parameter import is occupied."); }
    void clear(const std::string& session) {
        const auto name = "vbx" + session + ".tar";
        expect(2, std::string(exported) + name, {4,2});
        expect(8, name, {9,8}); empty_imports();
    }
    void stage(const std::string& member) { expect(2, std::string(imported) + member, {0,2}); }
    void copy(const std::string& member, const std::string& directory) { expect(5, member, {0,5}, directory); }
    std::string read(const std::string& member) {
        stage(member); copy(member, exported);
        const auto result = io_.read(std::string(exported) + member);
        need(result.ok && !result.bytes.empty() && result.bytes.size() <= 16384, "DCS proxy file did not verify.");
        return {result.bytes.begin(), result.bytes.end()};
    }
    void upload(const std::string& name, const Bytes& tar) {
        const auto digest = io_.md5(tar);
        need(digest.has_value(), "Bootstrap archive checksum unavailable.");
        auto ack = [&](Bytes payload) {
            const auto result = send(0, 0x2a, std::move(payload));
            need(matched(result) && !result.response.empty() && result.response[0] == 0,
                 "DCS archive upload was not acknowledged; transfer abandoned.");
        };
        Bytes begin{1}; le32(begin, tar.size()); begin.push_back(static_cast<std::uint8_t>(name.size()));
        begin.insert(begin.end(), name.begin(), name.end());
        // The field requires a terminator as well as an explicit length.

        begin.insert(begin.end(), {0, 1, 1}); ack(std::move(begin));
        for (std::size_t offset = 0, index = 0; offset < tar.size(); offset += 980, ++index) {
            Bytes fragment{2}; le32(fragment, index);
            const auto end = (std::min)(tar.size(), offset + 980);
            fragment.insert(fragment.end(), tar.begin() + offset, tar.begin() + end); ack(std::move(fragment));
        }
        Bytes end{3}; end.insert(end.end(), digest->begin(), digest->end()); ack(std::move(end));
        expect(2, std::string(exported) + name, {0,2});
        const auto imported_reply = command(8, name);
        need(imported_reply == Bytes({0,8}) || imported_reply == Bytes({7,8}), "DCS archive import failed.");
    }
private:
    const StockBootstrapIo& io_;
};

std::string helper(const StockBootstrapRequest& request, const std::string& tag,
                   const std::string& trigger, const std::vector<std::string>& decoys,
                   const std::vector<std::string>& members,
                   const std::vector<std::string>& archives) {
    const std::string temporary = "/tmp/v" + tag, once = temporary + ".once";
    std::vector<std::string> cleanup{temporary, trigger};
    cleanup.insert(cleanup.end(), decoys.begin(), decoys.end());
    for (const auto& name : members)
        for (const auto& root : {"/data/export/exist/", imported, exported}) cleanup.push_back(std::string(root) + name);
    for (const auto& name : archives)
        for (const auto& root : {"/blackbox/upgrade/", "/data/export/exist/", exported}) cleanup.push_back(std::string(root) + name);
    std::string clean = "rm -f --";
    for (const auto& item : cleanup) clean += " " + quote(item);
    clean += "; rmdir " + quote(once) + " 2>/dev/null || :";
    clean += "; if [ \"$(cat " + quote(owner) + " 2>/dev/null)\" = " +
        quote(request.session_id) + " ]; then rm -f -- " + quote(owner) + "; fi";
    const auto suffix = "-" + request.session_id + ".visorpart";
    const auto launch = "/blackbox/upgrade/visor-upload-launch" + suffix;




    const auto child = "trap " + quote(clean) + " EXIT; echo $$ > /acct/tasks || exit 3; "
        "echo $$ > /dev/cpuctl/tasks || exit 3; "
        "/system/xbin/busybox awk -F: '$2==\"cpu\" && $3==\"/\" {c++} "
        "$2==\"cpuacct\" && $3==\"/\" {a++} END {exit !(c==1 && a==1)}' "
        "/proc/self/cgroup || exit 3; "
        "/system/bin/sh " + quote(launch) + " " + quote(request.session_id) + " " +
        quote("visor-upload-core" + suffix) + " " + quote("visor-upload-capsule" + suffix);
    const auto expected_index = trigger.substr(std::string(sys_perf).size(), 1);
    return "#!/system/bin/sh\nset -eu\numask 077\n"
        "[ \"$(cat " + quote(owner) + ")\" = " + quote(request.session_id) + " ] || exit 3\n"
        "mkdir -m 700 " + quote(once) + " || exit 0\ntrap " + quote(clean) + " EXIT\n"
        "[ \"$(id -u)\" = 0 ] || exit 3\n"
        "[ \"$(getprop ro.product.device)\" = " + quote(request.hardware) + " ] || exit 3\n"
        "[ \"$(getprop ro.build.version.incremental)\" = " + quote(request.firmware) + " ] || exit 3\n"





        "# begin full log guard\n"
        "flight=$(cat /blackbox/system/sys_perf/emmc_index) || exit 3\n"
        "case \"$flight\" in 0|1|2|3) ;; *) exit 3 ;; esac\n"
        "[ \"$flight\" = " + quote(expected_index) + " ] || exit 3\n"
        "[ -e /blackbox/system/sys_perf/cur_flight_is_\"$flight\" ] || exit 3\n"
        "[ ! -e /tmp/latest_flight_system_path ] && [ ! -L /tmp/latest_flight_system_path ] || exit 3\n"
        "count=0\nfor f in \"/blackbox/system/sys_perf/$flight/\"ktop.log.*; do\n"
        " [ -e \"$f\" ] || continue\n"
        " [ -f \"$f\" ] && [ ! -L \"$f\" ] || exit 3\n"
        " count=$((count+1)); [ \"$count\" -le 256 ] || exit 3\n"
        " case \"$f\" in " + quote(trigger) + ") continue ;; esac\n"
        " n=${f##*/}; n=${n#ktop.log.}; archived=0\n"
        " case \"$n\" in *.tar.gz) n=${n%.tar.gz}; archived=1 ;; esac\n"
        " case \"$n\" in ''|*[!0-9]*) exit 3 ;; esac\n"
        " [ \"${#n}\" -le 10 ] || exit 3\n"
        " [ \"$archived\" = 0 ] || continue\n"
        " case \"$n\" in 1000000|1000001|1000002) continue ;; esac\n"
        " [ \"$n\" -lt 999999 ] || exit 3\n"
        "done\n# end full log guard\n"
        "for m in /system /vendor; do\n"
        " /system/xbin/busybox awk -v m=\"$m\" '$2==m {n++; if ($4 ~ /(^|,)ro(,|$)/ && $4 !~ /(^|,)rw(,|$)/) r++} END {exit !(n==1 && r==1)}' /proc/mounts || exit 3\n"
        "done\n"
        "h=$(/system/xbin/busybox sha256sum " + quote(launch) + ") || exit 3\n"
        "[ \"${h%% *}\" = " + quote(request.launcher_sha256) + " ] || exit 3\n"
        "nohup /system/bin/sh -c " + quote(child) + " </dev/null >/dev/null 2>&1 &\ntrap - EXIT\n";
}
}  // namespace

bool valid_stock_bootstrap_request(const StockBootstrapRequest& request) {
    const bool profile = supported_build(request.hardware,request.firmware) ||
        (request.firmware == "all" && (request.hardware == "e3t_zv902" || request.hardware == "e3t_zv300"));
    return profile && valid_production_serial(request.production_sn) &&
        hex(request.session_id, 32) && hex(request.launcher_sha256, 64);
}

bool stock_bootstrap_proxy_path(const std::string& value) {
    const std::string prefix = std::string(exported) + "vb";
    return value.size() == prefix.size() + 1 + 16 + 5 && value.rfind(prefix, 0) == 0 &&
        std::string("bci").find(value[prefix.size()]) != std::string::npos &&
        hex(value.substr(prefix.size() + 1, 16), 16) && value.substr(value.size() - 5) == ".json";
}

StockBootstrapResult run_stock_bootstrap_sequence(const StockBootstrapRequest& request,
                                                   const StockBootstrapIo& io) {
    if (!valid_stock_bootstrap_request(request) || !io.exchange || !io.read || !io.md5 || !io.same_target)
        return {StockBootstrapDispatch::NotDispatched, "Unsupported stock bootstrap profile or metadata."};
    Dcs dcs(io);
    const auto tag = request.session_id.substr(0, 16);
    bool aliases = false, destinations = false, trigger_sent = false;
    auto identity = [&] {
        need(io.same_target(), "Physical USB target changed.");
        const auto serial = io.exchange({0x2a,0x5c,0,0,0x51,{4},0x40});
        need(Dcs::matched(serial), "Production serial inquiry failed.");
        const auto parsed = parse_production_serial_payload(serial.response);
        need(parsed.success && parsed.production_sn == request.production_sn, "Production serial changed.");
    };
    try {
        identity();
        Bytes cap(51, 0); cap[0] = 1; cap[14] = 1; cap[15] = 'p'; cap[16] = 'c'; cap[17] = '0'; cap[50] = 0x0a;
        const auto route = dcs.send(0,0xaa,std::move(cap),0x59,0x80);
        need(route.write == DumlWriteState::Complete, "DCS return route was not written.");
        const auto probe = dcs.send(3,0xf7,{0,0,0,0});
        need(Dcs::matched(probe) && probe.response == Bytes({1}), "DCS route probe failed.");
        dcs.empty_imports();
        const std::string b = "vbb" + tag + ".json", c = "vbc" + tag + ".json", i = "vbi" + tag + ".json";
        const std::string l = "vbl" + tag + ".json", m = "vbm" + tag + ".json", h = "h" + tag + ".sh";
        const std::string o = "n" + tag + ".txt";
        const std::string source_archive = "vbs" + request.session_id + ".tar", link_archive = "vbk" + request.session_id + ".tar";
        // Read and validate metadata before preparing the operation.

        aliases = true;
        dcs.upload(source_archive, archive({{b,{},"/system/build.prop"},
            {c,{},"/system/etc/sys_perf_common.conf"},{i,{},std::string(sys_perf)+"emmc_index"},
            {l,{},"/tmp/latest_flight_system_path"}}));
        const auto build = dcs.read(b), config = dcs.read(c), current_index = trim(dcs.read(i));
        auto observed = request;
        observed.firmware = property(build,"ro.build.version.incremental");
        need(property(build,"ro.product.device") == request.hardware &&
             (request.firmware == "all" || observed.firmware == request.firmware), "Stock build differs from the observed target.");
        need(supported_build(observed.hardware,observed.firmware), "Unsupported stock Android build.");
        for (const auto& entry : std::map<std::string,std::string>{{"enable","1"},{"log_path","/blackbox/system/sys_perf"},
                {"log_flights_num","4"},{"log_slices_num","8"},{"compress_threshold","3"},{"log_rollback_period","60"}})
            need(property(config,entry.first) == entry.second, "Unsupported sys_perf configuration.");
        need(current_index.size() == 1 && current_index[0] >= '0' && current_index[0] <= '3', "Invalid active flight index.");
        dcs.expect(2, std::string(imported)+l, {4,2});
        const auto index = static_cast<unsigned>(current_index[0]-'0');
        const std::string folder = std::string(sys_perf)+current_index+"/";
        const std::string trigger = folder+"ktop.log.999999;x=${PATH:0:1};sh ${x}tmp${x}v"+tag+";# .999999";
        std::vector<std::string> decoys;
        for (unsigned n=0;n<3;++n) decoys.push_back(folder+"ktop.log."+std::to_string(1000000+n));
        std::vector<std::string> members{b,c,i,l,m,h,o};
        for (unsigned n=0;n<4;++n) members.push_back("p"+tag+"_"+std::to_string(n));
        for (unsigned n=0;n<7;++n) members.push_back("q"+tag+"_"+std::to_string(n));
        const std::string regular_archive = "vbr"+request.session_id+".tar";
        const auto script = helper(observed,tag,trigger,decoys,members,{source_archive,regular_archive,link_archive});
        std::vector<Member> sources{{h,script,{}},{o,request.session_id+"\n",{}}};
        for (unsigned n=0;n<4;++n) sources.push_back({"p"+tag+"_"+std::to_string(n),"temporary sys_perf retention source\n",{}});
        dcs.upload(regular_archive,archive(sources));
        for (const auto& member : sources) dcs.stage(member.name);
        std::vector<Member> links{{h,{},"/tmp/v"+tag},{"p"+tag+"_0",{},trigger},
            {o,{},owner},
            {m,{},std::string(sys_perf)+"cur_flight_is_"+current_index},
            {l,{},"/tmp/latest_flight_system_path"},{i,{},std::string(sys_perf)+"emmc_index"}};
        std::vector<std::string> targets{"/tmp/v"+tag,trigger};
        targets.insert(targets.end(),decoys.begin(),decoys.end());
        targets.push_back("/tmp/v"+tag+".once");
        targets.push_back(owner);
        for (unsigned n=0;n<3;++n) links.push_back({"p"+tag+"_"+std::to_string(n+1),{},decoys[n]});
        for (unsigned n=0;n<targets.size();++n) links.push_back({"q"+tag+"_"+std::to_string(n),{},targets[n]});
        dcs.upload(link_archive,archive(links));
        for (unsigned n=0;n<targets.size();++n) dcs.expect(2,std::string(imported)+"q"+tag+"_"+std::to_string(n),{4,2});
        dcs.expect(2,std::string(imported)+m,{0,2});
        dcs.expect(2,std::string(imported)+l,{4,2});
        need(trim(dcs.read(i)) == current_index, "Active flight changed before preparation.");
        identity();
        // Partial writes must retain the recovery context.

        destinations = true;
        dcs.copy(o,imported);
        dcs.copy(h,imported);
        for (unsigned n=1;n<4;++n) dcs.copy("p"+tag+"_"+std::to_string(n),imported);
        dcs.expect(2,std::string(imported)+m,{0,2});
        dcs.expect(2,std::string(imported)+l,{4,2}); identity();
        need(trim(dcs.read(i)) == current_index, "Active flight changed before dispatch.");
        for (unsigned n=0;n<3;++n) dcs.expect(2,std::string(imported)+"q"+tag+"_"+std::to_string(2+n),{0,2});
        trigger_sent = true;
        dcs.copy("p"+tag+"_0",imported); // Keep this operation last.
        dcs.clear(request.session_id); aliases = false;
        return {StockBootstrapDispatch::Dispatched,{}};
    } catch (const std::exception& error) {
        if (aliases) { try { if (io.same_target()) dcs.clear(request.session_id); } catch (...) {} }
        return {trigger_sent ? StockBootstrapDispatch::Unknown : destinations ?
            StockBootstrapDispatch::PreparationIncomplete : StockBootstrapDispatch::NotDispatched, error.what()};
    }
}

StockIdentityResult read_stock_identity_sequence(const std::string& production_sn,
                                                 const StockBootstrapIo& io) {
    if (!valid_production_serial(production_sn) || !io.exchange || !io.read || !io.md5 || !io.same_target)
        return {false,{},{},{},"Invalid stock identity request."};
    // Use fixed names to bound temporary storage.


    const std::string session(32, '0');
    const std::string member = "vbb" + session.substr(0,16) + ".json";
    Dcs dcs(io);
    bool aliases = false;
    auto identity = [&] {
        need(io.same_target(), "Physical USB target changed.");
        const auto reply = io.exchange({0x2a,0x5c,0,0,0x51,{4},0x40});
        need(Dcs::matched(reply), "Production serial inquiry failed.");
        const auto parsed = parse_production_serial_payload(reply.response);
        need(parsed.success && parsed.production_sn == production_sn, "Production serial changed.");
    };
    try {
        identity();
        Bytes cap(51,0); cap[0]=1; cap[14]=1; cap[15]='p'; cap[16]='c'; cap[17]='0'; cap[50]=0x0a;
        need(dcs.send(0,0xaa,std::move(cap),0x59,0x80).write == DumlWriteState::Complete,
             "DCS return route was not written.");
        const auto probe = dcs.send(3,0xf7,{0,0,0,0});
        need(Dcs::matched(probe) && probe.response == Bytes({1}), "DCS route probe failed.");
        dcs.empty_imports();
        aliases = true;
        dcs.upload("vbs"+session+".tar",archive({{member,{},"/system/build.prop"}}));
        const auto build = dcs.read(member);
        const auto hardware = property(build,"ro.product.device");
        const auto firmware = property(build,"ro.build.version.incremental");
        need(!hardware.empty() && hardware.size()<=64 &&
             hardware.find_first_not_of("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_.-")==std::string::npos,
             "Invalid stock hardware property.");
        need(!firmware.empty() && firmware.size()<=10 &&
             firmware.find_first_not_of("0123456789")==std::string::npos,
             "Invalid stock firmware property.");
        identity();
        dcs.clear(session); aliases = false;
        need(io.same_target(), "Physical USB target changed after stock identity read.");
        return {true,production_sn,hardware,firmware,{}};
    } catch (const std::exception& error) {
        if (aliases && io.same_target()) { try { dcs.clear(session); } catch (...) {} }
        return {false,{},{},{},error.what()};
    }
}
}  // namespace visor::device
