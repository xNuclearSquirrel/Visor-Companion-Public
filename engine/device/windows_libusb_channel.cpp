#include "device/windows_libusb_channel.h"
#include "device/transport_cancel.h"
#include "device/dji_upload_progress.h"
#include "device/dji_reply_wait.h"
#include "device/product_serial.h"

#include "device/duml_codec.h"
#include "device/duml_dispatcher.h"
#include "device/duml_log_reassembler.h"
#include "device/dji_file_transfer.h"
#include "device/dji_file_transfer_protocol.h"
#include "device/usb_presence.h"
#include "device/managed_usb_descriptor.h"
#include "device/duml_response_stream.h"
#include "device/usb_target_identity.h"
#include "device/usb_target_binding.h"
#include "device/stock_duml_identity.h"
#include "device/stock_bootstrap.h"

#include <windows.h>
#include <setupapi.h>
#include <bcrypt.h>
#include <lusb0_usb.h>

#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstdint>
#include <deque>
#include <filesystem>
#include <fstream>
#include <future>
#include <limits>
#include <map>
#include <memory>
#include <mutex>
#include <optional>
#include <set>
#include <thread>
#include <tuple>
#include <unordered_set>

namespace visor::device {
namespace {

constexpr unsigned kVendorId = 0x2ca3;
constexpr unsigned kProductId = 0x0020;
constexpr int kReadTimeout = -116;
constexpr std::uint8_t kFileTransferDestination = 0x5d;
constexpr std::uint8_t kCoreEvidenceDestination = 0x97;
constexpr char kCoreEvidencePath[] = "/data/export/exported/visor_evidence.json";
constexpr std::uint8_t kFileTransferCommand = 0x2a;
constexpr auto kUploadTimeout = std::chrono::minutes(10);

// Passive process state. Accessing this never creates a USB worker or handle.
SharedUsbTargetState& target_state() { return shared_usb_target_state(); }

bool valid_upload_name(const std::string& name) {
    static constexpr char prefix[] = "visor-upload-";
    static constexpr char suffix[] = ".visorpart";
    if (name.size() <= sizeof(prefix) - 1 + sizeof(suffix) - 1 || name.size() > 180 ||
        name.compare(0, sizeof(prefix) - 1, prefix) != 0 ||
        name.compare(name.size() - (sizeof(suffix) - 1), sizeof(suffix) - 1, suffix) != 0)
        return false;
    return std::all_of(name.begin(), name.end(), [](unsigned char value) {
        return (value >= 'a' && value <= 'z') || (value >= 'A' && value <= 'Z') ||
            (value >= '0' && value <= '9') || value == '_' || value == '-' || value == '.' ||
            value == '[' || value == ']';
    });
}

bool md5_digest(const std::vector<std::uint8_t>& bytes,
                std::array<std::uint8_t, 16>& digest,
                std::string& error) {
    BCRYPT_ALG_HANDLE algorithm = nullptr;
    BCRYPT_HASH_HANDLE hash = nullptr;
    DWORD object_size = 0;
    DWORD returned = 0;
    std::vector<std::uint8_t> object;
    NTSTATUS status = BCryptOpenAlgorithmProvider(&algorithm, BCRYPT_MD5_ALGORITHM,
                                                   nullptr, 0);
    if (status >= 0)
        status = BCryptGetProperty(algorithm, BCRYPT_OBJECT_LENGTH,
                                   reinterpret_cast<PUCHAR>(&object_size),
                                   sizeof(object_size), &returned, 0);
    if (status >= 0) {
        object.resize(object_size);
        status = BCryptCreateHash(algorithm, &hash, object.data(), object_size,
                                  nullptr, 0, 0);
    }
    if (status >= 0 && !bytes.empty())
        status = BCryptHashData(hash,
            const_cast<PUCHAR>(reinterpret_cast<const UCHAR*>(bytes.data())),
            static_cast<ULONG>(bytes.size()), 0);
    if (status >= 0)
        status = BCryptFinishHash(hash, digest.data(),
                                  static_cast<ULONG>(digest.size()), 0);
    if (hash) BCryptDestroyHash(hash);
    if (algorithm) BCryptCloseAlgorithmProvider(algorithm, 0);
    if (status < 0) {
        error = "Windows could not calculate the DJI transfer MD5.";
        return false;
    }
    return true;
}

std::uint16_t next_duml_sequence() {
    static std::atomic<std::uint32_t> sequence{
        static_cast<std::uint32_t>(
            std::chrono::steady_clock::now().time_since_epoch().count())};
    return static_cast<std::uint16_t>(sequence.fetch_add(1, std::memory_order_relaxed) + 1);
}

bool has_duss_function_descriptor(const struct usb_device* device) {
    if (!device || !device->config || device->descriptor.bNumConfigurations > USB_MAXCONFIG)
        return false;
    for (int config = 0; config < device->descriptor.bNumConfigurations; ++config) {
        const auto& configuration = device->config[config];
        if (!configuration.interface || configuration.bNumInterfaces > USB_MAXINTERFACES) continue;
        for (int index = 0; index < configuration.bNumInterfaces; ++index) {
            const auto& interface = configuration.interface[index];
            if (!interface.altsetting || interface.num_altsetting < 0 ||
                interface.num_altsetting > USB_MAXALTSETTING) continue;
            for (int alt = 0; alt < interface.num_altsetting; ++alt) {
                const auto& descriptor = interface.altsetting[alt];
                if (descriptor.bInterfaceClass == 0xff && descriptor.bInterfaceSubClass == 0x43 &&
                    descriptor.bInterfaceProtocol == 1 && descriptor.bAlternateSetting == 0)
                    return true;
            }
        }
    }
    return false;
}

ManagedUsbDescriptor read_managed_usb_descriptor(
    usb_dev_handle* handle, const struct usb_device* device, int required_interface = -1) {
    const auto reject = [](const char* message) {
        ManagedUsbDescriptor result;
        result.error = message;
        return result;
    };
    if (!handle || !device || !device->config ||
        device->descriptor.bNumConfigurations == 0 ||
        device->descriptor.bNumConfigurations > USB_MAXCONFIG)
        return reject("USB configuration descriptors are unavailable or out of bounds.");
    unsigned char active = 0;
    if (usb_control_msg(handle, 0x80, USB_REQ_GET_CONFIGURATION, 0, 0,
            reinterpret_cast<char*>(&active), 1, 1000) != 1 || !active)
        return reject("Active USB configuration could not be read.");
    std::vector<UsbInterfaceDescriptorView> interfaces;
    for (int config_index = 0; config_index < device->descriptor.bNumConfigurations;
         ++config_index) {
        const auto& configuration = device->config[config_index];
        if (configuration.bConfigurationValue != active) continue;
        if (configuration.bNumInterfaces > USB_MAXINTERFACES)
            return reject("USB interface descriptors exceed supported bounds.");
        if (!configuration.interface) continue;
        for (int index = 0; index < configuration.bNumInterfaces; ++index) {
            const auto& interface = configuration.interface[index];
            if (interface.num_altsetting < 0 || interface.num_altsetting > USB_MAXALTSETTING)
                return reject("USB alternate settings exceed supported bounds.");
            if (!interface.altsetting) continue;
            for (int alternate = 0; alternate < interface.num_altsetting; ++alternate) {
                const auto& descriptor = interface.altsetting[alternate];
                // Do not read strings or attempt claims on ADB, ACM, RNDIS,
                // storage, or an arbitrary vendor function.
                if (descriptor.bInterfaceClass != 0xff ||
                    descriptor.bInterfaceSubClass != 0x43 ||
                    descriptor.bInterfaceProtocol != 1 ||
                    descriptor.bAlternateSetting != 0) continue;
                if (descriptor.bNumEndpoints != 2 || !descriptor.endpoint || !descriptor.iInterface)
                    return reject("DUSS function descriptor is incomplete.");
                std::array<char, 128> name{};
                const int count = usb_get_string_simple(handle, descriptor.iInterface,
                    name.data(), static_cast<int>(name.size()));
                if (count <= 0 || count >= static_cast<int>(name.size()))
                    return reject("DUSS function identity string could not be read.");
                UsbInterfaceDescriptorView view{active, descriptor.bInterfaceNumber,
                    descriptor.bAlternateSetting, descriptor.bInterfaceClass,
                    descriptor.bInterfaceSubClass, descriptor.bInterfaceProtocol,
                    std::string(name.data(), static_cast<std::size_t>(count)), {}};
                for (int endpoint = 0; endpoint < descriptor.bNumEndpoints; ++endpoint) {
                    const auto& ep = descriptor.endpoint[endpoint];
                    view.endpoints.push_back({ep.bEndpointAddress, ep.bmAttributes, ep.wMaxPacketSize});
                }
                if (interfaces.size() == 256)
                    return reject("DUSS function count exceeds supported bounds.");
                interfaces.push_back(std::move(view));
            }
        }
    }
    return select_managed_usb_descriptor(device->descriptor.idVendor,
        device->descriptor.idProduct, active, interfaces, required_interface);
}

std::mutex& enumeration_mutex() {
    static std::mutex mutex;
    return mutex;
}

bool refresh_usb_devices() {
    usb_init();
    return usb_find_busses() >= 0 && usb_find_devices() >= 0;
}

struct PhysicalUsbParent {
    unsigned count = 0;
    std::wstring instance;
    std::string serial;
    std::string error;
};

PhysicalUsbParent physical_usb_parent() {
    PhysicalUsbParent result;
    const auto devices = SetupDiGetClassDevsW(nullptr, L"USB", nullptr,
        DIGCF_PRESENT | DIGCF_ALLCLASSES);
    if (devices == INVALID_HANDLE_VALUE) {
        result.error = "Windows USB parent enumeration failed.";
        return result;
    }
    std::set<std::wstring> parents;
    SP_DEVINFO_DATA entry{};
    entry.cbSize = sizeof(entry);
    for (DWORD index = 0;; ++index) {
        if (!SetupDiEnumDeviceInfo(devices, index, &entry)) {
            if (GetLastError() != ERROR_NO_MORE_ITEMS)
                result.error = "Windows USB parent enumeration was incomplete.";
            break;
        }
        wchar_t value[512]{};
        if (!SetupDiGetDeviceInstanceIdW(devices, &entry, value, 512, nullptr)) {
            result.error = "Windows USB parent identity could not be read.";
            break;
        }
        std::wstring normalized(value);
        for (auto& character : normalized)
            if (character >= L'a' && character <= L'z') character -= L'a' - L'A';
        // The separator immediately after PID excludes every &MI_XX child.
        if (normalized.rfind(L"USB\\VID_2CA3&PID_0020\\", 0) != 0) continue;
        if (!parents.insert(normalized).second) continue;
        result.instance = normalized;
        const std::wstring original(value);
        const auto serial = original.substr(original.find_last_of(L'\\') + 1);
        result.serial.clear();
        for (const auto character : serial) {
            if (character > 127) { result.serial.clear(); break; }
            result.serial.push_back(static_cast<char>(character));
        }
    }
    SetupDiDestroyDeviceInfoList(devices);
    result.count = static_cast<unsigned>(parents.size());
    if (result.error.empty() && result.count > 1)
        result.error = "Multiple physical DJI devices are ambiguous; disconnect the other device.";
    if (result.error.empty() && result.count == 1 && !UsbTargetIdentity::valid(result.serial))
        result.error = "Windows USB parent serial is missing or invalid.";
    return result;
}

std::string handle_serial(usb_dev_handle* handle, const struct usb_device* device) {
    std::array<char, 129> serial{};
    const int length = device->descriptor.iSerialNumber ?
        usb_get_string_simple(handle, device->descriptor.iSerialNumber,
            serial.data(), static_cast<int>(serial.size())) : -1;
    return length > 0 && length < static_cast<int>(serial.size()) ?
        std::string(serial.data(), static_cast<std::size_t>(length)) : std::string{};
}

struct DussRoleDiscovery {
    usb_dev_handle* handle = nullptr;
    ManagedUsbDescriptor descriptor;
    std::string error;
    struct usb_device* candidate = nullptr;
};

bool claimed_target_matches(usb_dev_handle* handle, const struct usb_device* candidate,
                            const ManagedUsbDescriptor& descriptor,
                            const PhysicalUsbParent& parent, const std::string& expected) {
    unsigned char active = 0, alternate = 0xff;
    const auto read = usb_control_msg(handle, 0x81, USB_REQ_GET_INTERFACE,
        0, descriptor.interface_number, reinterpret_cast<char*>(&alternate), 1, 300);
    const auto configured = usb_control_msg(handle, 0x80, USB_REQ_GET_CONFIGURATION,
        0, 0, reinterpret_cast<char*>(&active), 1, 300);
    const auto current = physical_usb_parent();
    return read == 1 && alternate == descriptor.alternate && configured == 1 &&
        active == descriptor.configuration && current.error.empty() &&
        current.instance == parent.instance &&
        usb_alias_matches_parent(current.count, current.serial,
            handle_serial(handle, candidate), expected);
}

// Query only descriptor-proven stock Bulk functions, once each. This mandatory
// Common/Version Inquiry is read-only protocol identity, not authorization.
// Keep a unique matched channel only for this handle's connection lifetime.
DussRoleDiscovery discover_duss_role(const PhysicalUsbParent& parent,
                                    const std::string& expected) {
    DussRoleDiscovery selected;
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(4);
    std::set<std::tuple<int, int, int, int, int>> functions;
    unsigned matches = 0;
    const auto reject = [&](const std::string& error) {
        if (selected.handle) {
            usb_release_interface(selected.handle, selected.descriptor.interface_number);
            usb_close(selected.handle);
        }
        return DussRoleDiscovery{nullptr, {}, error};
    };
    for (auto* bus = usb_get_busses(); bus; bus = bus->next) {
        for (auto* candidate = bus->devices; candidate; candidate = candidate->next) {
            if (candidate->descriptor.idVendor != kVendorId ||
                candidate->descriptor.idProduct != kProductId ||
                !has_duss_function_descriptor(candidate)) continue;
            if (std::chrono::steady_clock::now() >= deadline)
                return reject("DUSS command-role discovery exceeded its bounded deadline.");
            auto* handle = usb_open(candidate);
            if (!handle) return reject("A DJI composite alias could not be inspected; command role is unresolved.");
            const auto serial = handle_serial(handle, candidate);
            if (!usb_alias_matches_parent(parent.count, parent.serial, serial, expected)) {
                usb_close(handle);
                return reject("Composite alias does not match the physical parent and pinned target.");
            }
            const auto descriptor = read_managed_usb_descriptor(handle, candidate);
            if (!descriptor.valid) {
                usb_close(handle);
                return reject(descriptor.error);
            }
            const auto function = std::make_tuple(descriptor.configuration, descriptor.interface_number,
                descriptor.alternate, descriptor.endpoint_in, descriptor.endpoint_out);
            if (!functions.insert(function).second) { usb_close(handle); continue; }
            if (usb_claim_interface(handle, descriptor.interface_number) != 0) {
                usb_close(handle);
                return reject("A distinct DUSS function could not be claimed; unique command role is unverified.");
            }
            if (!claimed_target_matches(handle, candidate, descriptor, parent, expected)) {
                usb_release_interface(handle, descriptor.interface_number);
                usb_close(handle);
                return reject("Physical USB identity, configuration or alternate changed during role discovery.");
            }
            const DumlCommand inquiry{0x0a, 0x3c, next_duml_sequence(), 0, 1, {}};
            const auto bytes = encode_duml_command(inquiry);
            const auto write_timeout = duml_remaining_timeout_ms(deadline,
                std::chrono::steady_clock::now(), 200);
            bool valid = false;
            if (write_timeout && usb_bulk_write(handle, descriptor.endpoint_out,
                    reinterpret_cast<char*>(const_cast<std::uint8_t*>(bytes.data())),
                    static_cast<int>(bytes.size()), write_timeout) == static_cast<int>(bytes.size())) {
                DumlResponseStream response(inquiry);
                const auto reply_deadline = (std::min)(deadline,
                    std::chrono::steady_clock::now() + std::chrono::milliseconds(400));
                for (;;) {
                    const int timeout = duml_remaining_timeout_ms(reply_deadline,
                        std::chrono::steady_clock::now(), 100);
                    if (!timeout) break;
                    std::array<char, 4096> input{};
                    const int count = usb_bulk_read(handle, descriptor.endpoint_in,
                        input.data(), static_cast<int>(input.size()), timeout);
                    if (std::chrono::steady_clock::now() >= reply_deadline) break;
                    if (count == kReadTimeout || count == 0) continue;
                    if (count < 0) break;
                    const auto reply = response.feed(reinterpret_cast<const std::uint8_t*>(input.data()),
                        static_cast<std::size_t>(count));
                    if (response.failed()) break;
                    if (reply) { valid = stock_version_reply(*reply); break; }
                }
            }
            if (valid && !claimed_target_matches(handle, candidate, descriptor, parent, expected)) {
                usb_release_interface(handle, descriptor.interface_number);
                usb_close(handle);
                return reject("Physical USB target changed after command-role identity inquiry.");
            }
            if (valid && ++matches == 1) {
                selected.handle = handle;
                selected.descriptor = descriptor;
                selected.candidate = candidate;
            } else {
                usb_release_interface(handle, descriptor.interface_number);
                usb_close(handle);
                if (valid) return reject("Multiple DUSS functions answered the stock identity inquiry; command role is ambiguous.");
            }
        }
    }
    if (std::chrono::steady_clock::now() >= deadline)
        return reject("DUSS command-role discovery exceeded its bounded deadline.");
    const auto current = physical_usb_parent();
    if (!current.error.empty() || current.instance != parent.instance || current.count != 1)
        return reject("Physical USB parent changed during command-role discovery.");
    if (!selected.handle) return reject("No DUSS function returned a valid matched ZV902 stock identity.");
    if (!claimed_target_matches(selected.handle, selected.candidate, selected.descriptor, parent, expected))
        return reject("Selected command-role handle identity changed before admission.");
    if (std::chrono::steady_clock::now() >= deadline)
        return reject("DUSS command-role discovery exceeded its bounded deadline.");
    return selected;
}

std::string usb_error(const char* prefix, int code) {
    const char* detail = usb_strerror();
    return std::string(prefix) + ": " + (detail ? detail : "unknown libusb error") +
        " (" + std::to_string(code) + ")";
}

struct PendingRequest {
    DumlCommand command;
    bool disconnect_expected = false;
    int required_interface = -1;
    bool wait_reply = true;
    std::chrono::steady_clock::time_point deadline;
    std::promise<DumlDispatchResult> completion;
    std::atomic<bool> cancelled{false};
    std::atomic<bool> write_started{false};
    std::atomic<DumlWriteState> write{DumlWriteState::NotAttempted};
};

struct PendingUpload {
    std::shared_ptr<std::vector<std::uint8_t>> memory;
    std::filesystem::path local_path;
    std::string remote_name;
    DjiFileProgress progress;
    bool discard_after_md5 = false;
    std::chrono::steady_clock::time_point deadline;
    std::promise<DjiFileUploadResult> completion;
    std::atomic<bool> cancelled{false};
};

struct PendingStockRead {
    std::string remote_path;
    std::vector<std::uint8_t> route_packet;
    std::chrono::steady_clock::time_point deadline;
    std::promise<DjiFileReadResult> completion;
    std::atomic<bool> cancelled{false};
    bool bootstrap_proxy = false;
};

class WindowsDumlDispatcher {
public:
    WindowsDumlDispatcher() : worker_([this] { run(); }) {}
    ~WindowsDumlDispatcher() {
        stopping_.store(true);
        queue_cv_.notify_all();
        connection_cv_.notify_all();
        log_cv_.notify_all();
        if (worker_.joinable()) worker_.join();
    }

    WindowsDumlDispatcher(const WindowsDumlDispatcher&) = delete;
    WindowsDumlDispatcher& operator=(const WindowsDumlDispatcher&) = delete;

    std::timed_mutex& session_mutex() { return session_mutex_; }

    bool wait_connected(std::chrono::steady_clock::time_point deadline) {
        std::unique_lock lock(state_mutex_);
        while (!state_.connected && !stopping_.load() && !transport_cancelled() && std::chrono::steady_clock::now()<deadline)
            connection_cv_.wait_for(lock,std::chrono::milliseconds(50));
        return state_.connected && !transport_cancelled();
    }

    DumlDispatchResult submit(DumlCommand command, bool disconnect_expected,
                              std::chrono::milliseconds timeout,
                              int required_interface = -1, bool wait_reply = true) {
        DumlDispatchResult invalid;
        if (timeout <= std::chrono::milliseconds(0) || timeout > std::chrono::seconds(30) ||
            command.destination == 0 || command.payload.size() > kBulkMessageMaximum) {
            invalid.error = "DUML request is out of bounds.";
            return invalid;
        }
        command.sequence = next_duml_sequence();
        auto pending = std::make_shared<PendingRequest>();
        pending->command = std::move(command);
        pending->disconnect_expected = disconnect_expected;
        pending->required_interface = required_interface;
        pending->wait_reply = wait_reply;
        pending->deadline = std::chrono::steady_clock::now() + timeout;
        auto future = pending->completion.get_future();
        {
            std::lock_guard lock(queue_mutex_);
            if (queue_.size() >= 32) {
                invalid.error = "DUML dispatcher queue is full.";
                return invalid;
            }
            queue_.push_back(pending);
        }
        queue_cv_.notify_one();
        while (!transport_cancelled() && std::chrono::steady_clock::now()<pending->deadline) {
            if(future.wait_for(std::chrono::milliseconds(50))==std::future_status::ready)return future.get();
        }

        pending->cancelled.store(true);
        DumlDispatchResult timed_out;
        timed_out.accepted = true;
        timed_out.write = pending->write.load();
        timed_out.reply = DumlReplyState::TimedOut;
        timed_out.error = "DUML operation timed out.";
        return timed_out;
    }

    DjiFileUploadResult submit_upload(std::filesystem::path local_path,
                                      std::string remote_name,
                                      DjiFileProgress progress,
                                      bool discard_after_md5 = false,
                                      std::shared_ptr<std::vector<std::uint8_t>> memory = {}) {
        DjiFileUploadResult invalid;
        if (!valid_upload_name(remote_name)) {
            invalid.error = "DJI upload basename violates the Visor staging policy.";
            return invalid;
        }
        auto pending = std::make_shared<PendingUpload>();
        pending->local_path = std::move(local_path);
        pending->memory=std::move(memory);
        pending->remote_name = std::move(remote_name);
        pending->progress = std::move(progress);
        pending->discard_after_md5 = discard_after_md5;
        pending->deadline = std::chrono::steady_clock::now() + kUploadTimeout;
        auto future = pending->completion.get_future();
        {
            std::lock_guard lock(queue_mutex_);
            if (!upload_queue_.empty()) {
                invalid.error = "A DJI file transfer is already queued.";
                return invalid;
            }
            upload_queue_.push_back(pending);
        }
        queue_cv_.notify_one();
        while (!transport_cancelled() && std::chrono::steady_clock::now()<pending->deadline) {
            if(future.wait_for(std::chrono::milliseconds(50))==std::future_status::ready)return future.get();
        }
        pending->cancelled.store(true);
        return {false, "DJI file transfer exceeded its safety deadline."};
    }

    DjiFileReadResult submit_stock_read(std::string remote_path,
                                        std::vector<std::uint8_t> route_packet = {},
                                        bool bootstrap_proxy = false,
                                        std::chrono::seconds timeout = std::chrono::seconds(90)) {
        const bool core = dji_core_evidence_path(remote_path);
        if ((!dji_stock_status_path(remote_path) && !core &&
             !(bootstrap_proxy && stock_bootstrap_proxy_path(remote_path))) ||
            timeout <= std::chrono::seconds(0) || timeout > std::chrono::seconds(90))
            return {false, {}, "Stock status path is outside the fixed recovery allowlist."};
        if (core && route_packet.empty())
            return {false, {}, "Core evidence route is unavailable."};
        auto pending = std::make_shared<PendingStockRead>();
        pending->remote_path = std::move(remote_path);
        pending->route_packet = std::move(route_packet);
        pending->bootstrap_proxy = bootstrap_proxy;
        pending->deadline = std::chrono::steady_clock::now() +
            (core ? timeout : bootstrap_proxy ? std::chrono::seconds(10) : std::chrono::seconds(30));
        auto future = pending->completion.get_future();
        {
            std::lock_guard lock(queue_mutex_);
            if (!stock_read_queue_.empty())
                return {false, {}, "A stock status read is already queued."};
            stock_read_queue_.push_back(pending);
        }
        queue_cv_.notify_one();
        while (!transport_cancelled() && std::chrono::steady_clock::now()<pending->deadline) {
            if(future.wait_for(std::chrono::milliseconds(50))==std::future_status::ready)return future.get();
        }
        pending->cancelled.store(true);
        return {false, {}, "Stock status read exceeded its safety deadline."};
    }

    DumlTransportSnapshot snapshot() const {
        std::lock_guard lock(state_mutex_);
        return state_;
    }

    bool wait_log(std::string& output, std::chrono::milliseconds timeout) {
        std::unique_lock lock(log_mutex_);
        if (!log_cv_.wait_for(lock, timeout, [this] {
                return !logs_.empty() || (stopping_.load() || transport_cancelled());
            }))
            return false;
        if (logs_.empty()) return false;
        output = std::move(logs_.front());
        logs_.pop_front();
        return true;
    }

private:
    struct OpenResult {
        usb_dev_handle* handle = nullptr;
        bool present = false;
        bool busy = false;
        std::string error;
        ManagedUsbDescriptor descriptor;
    };

    OpenResult open_device() {
        std::lock_guard lock(enumeration_mutex());
        // Parent enumeration rejects distinct physical devices; same-handle
        // serial verification still binds every alias and claim to the pin.
        auto& target = target_state();
        std::lock_guard target_lock(target.mutex);
        if (!refresh_usb_devices()) return {nullptr, false, false, "USB enumeration failed."};
        const auto parent = physical_usb_parent();
        if (!parent.error.empty()) return {nullptr, parent.count != 0, false, parent.error};
        if (parent.count != 1) return {nullptr, false, false, "DJI physical USB parent was not found."};
        auto role = discover_duss_role(parent, target.identity.expected);
        if (!role.handle) return {nullptr, true, false, role.error};
        target.opened_serial = parent.serial;
        target.opened = true;
        target.opened_interface = role.descriptor.interface_number;
        return {role.handle, true, false, {}, std::move(role.descriptor)};
    }

    void set_connection(bool connected, bool present, bool busy, std::string error = {}) {
        {
            std::lock_guard lock(state_mutex_);
            state_.started = true;
            if (connected && !state_.connected) {
                ++state_.generation;
                if (state_.generation > 1) ++state_.reconnects;
            }
            state_.connected = connected;
            state_.device_present = present;
            state_.interface_busy = busy;
            state_.interface_number = connected ? selected_descriptor_.interface_number : -1;
            state_.endpoint_in = connected ? selected_descriptor_.endpoint_in : -1;
            state_.endpoint_out = connected ? selected_descriptor_.endpoint_out : -1;
            state_.error = std::move(error);
        }
        connection_cv_.notify_all();
    }

    void disconnect() {
        auto& target = target_state();
        std::lock_guard target_lock(target.mutex);
        if (handle_) {
            usb_release_interface(handle_, selected_descriptor_.interface_number);
            usb_close(handle_);
            handle_ = nullptr;
        }
        selected_descriptor_ = {};
        target.opened_serial.clear();
        target.opened = false;
        target.opened_interface = -1;
        reassembler_.reset();
        set_connection(false, false, false);
    }

    void complete(const std::shared_ptr<PendingRequest>& request,
                  DumlDispatchResult result) {
        result.accepted = true;
        request->write.store(result.write);
        try {
            request->completion.set_value(std::move(result));
        } catch (const std::future_error&) {
        }
    }

    void complete(const std::shared_ptr<PendingUpload>& upload,
                  DjiFileUploadResult result) {
        try {
            upload->completion.set_value(std::move(result));
        } catch (const std::future_error&) {
        }
    }

    void complete(const std::shared_ptr<PendingStockRead>& read,
                  DjiFileReadResult result) {
        try {
            read->completion.set_value(std::move(result));
        } catch (const std::future_error&) {
        }
    }

    void note_malformed() {
        std::lock_guard lock(state_mutex_);
        ++state_.malformed_frames;
    }

    void route_log(const DumlFrame& frame) {
        const auto rejected_before = reassembler_.rejected();
        auto complete_log = reassembler_.accept(frame);
        if (reassembler_.rejected() != rejected_before) note_malformed();
        if (!complete_log) return;
        {
            std::lock_guard lock(log_mutex_);
            if (logs_.size() >= 128) {
                logs_.pop_front();
                std::lock_guard state_lock(state_mutex_);
                ++state_.logs_dropped;
            }
            logs_.push_back(std::move(*complete_log));
        }
        {
            std::lock_guard lock(state_mutex_);
            ++state_.logs_received;
        }
        log_cv_.notify_one();
    }

    std::optional<DumlFrame> process_packet(const std::vector<std::uint8_t>& bytes,
                                            const DumlCommand* expected) {
        const auto frames = decode_duml_frames(bytes);
        if (!bytes.empty() && frames.empty()) note_malformed();
        std::optional<DumlFrame> matched;
        for (const auto& frame : frames) {
            route_log(frame);
            if (expected && frame.source == expected->destination &&
                frame.destination == expected->source &&
                frame.sequence == expected->sequence &&
                frame.command_set == expected->command_set &&
                frame.command_id == expected->command_id)
                matched = frame;
        }
        return matched;
    }

    int read_packet(std::vector<std::uint8_t>& bytes, int timeout_ms) {
        std::array<std::uint8_t, 4096> packet{};
        const int received = usb_bulk_read(handle_, selected_descriptor_.endpoint_in,
            reinterpret_cast<char*>(packet.data()), static_cast<int>(packet.size()), timeout_ms);
        if (received > 0) bytes.assign(packet.begin(), packet.begin() + received);
        return received;
    }

    void process_request(const std::shared_ptr<PendingRequest>& request) {
        DumlDispatchResult result;
        {
            std::lock_guard lock(state_mutex_);
            result.generation_before = state_.generation;
        }
        if (request->cancelled.load() || std::chrono::steady_clock::now() >= request->deadline) {
            result.reply = DumlReplyState::TimedOut;
            result.error = "DUML request expired before it was written.";
            complete(request, std::move(result));
            return;
        }
        if (request->required_interface >= 0 &&
            request->required_interface != selected_descriptor_.interface_number) {
            result.error = "Discovered USB interface does not match the explicitly requested interface.";
            complete(request, std::move(result));
            return;
        }

        const auto encoded = encode_duml_command(request->command);
        const int write_timeout = duml_remaining_timeout_ms(
            request->deadline, std::chrono::steady_clock::now(), 1000);
        if (!write_timeout || request->cancelled.load()) {
            result.reply = DumlReplyState::TimedOut;
            result.error = "DUML request expired before it was written.";
            complete(request, std::move(result));
            return;
        }
        request->write_started.store(true);
        const int written = usb_bulk_write(handle_, selected_descriptor_.endpoint_out,
            reinterpret_cast<char*>(const_cast<std::uint8_t*>(encoded.data())),
            static_cast<int>(encoded.size()), write_timeout);
        if (written != static_cast<int>(encoded.size())) {
            result.write = written > 0 ? DumlWriteState::Partial : DumlWriteState::Failed;
            result.error = usb_error("USB write failed", written);
            if (request->disconnect_expected && written < 0) {
                result.write = DumlWriteState::AmbiguousDisconnect;
                result.disconnected = true;
            }
            disconnect();
            {
                std::lock_guard lock(state_mutex_);
                result.generation_after = state_.generation;
            }
            complete(request, std::move(result));
            return;
        }
        request->write.store(DumlWriteState::Complete);
        result.write = DumlWriteState::Complete;
        if (!request->wait_reply) {
            result.reply = DumlReplyState::NotRequested;
            complete(request, std::move(result));
            return;
        }

        // A single DUML response can exceed the USB bulk max packet size (512
        // bytes on this device), so it arrives across more than one bulk read.
        // Accumulate reads and decode the running buffer; decode_duml_frames
        // stops on a trailing partial frame and resumes once the rest arrives.
        // Resetting the buffer per read (the previous behaviour) discarded the
        // leading packet and left large responses forever unmatched.
        DumlResponseStream response(request->command);
        while (!(stopping_.load() || transport_cancelled()) && std::chrono::steady_clock::now() < request->deadline) {
            const int timeout = duml_remaining_timeout_ms(
                request->deadline, std::chrono::steady_clock::now(), 100);
            if (!timeout) break;
            std::vector<std::uint8_t> chunk;
            const int received = read_packet(chunk, timeout);
            if (received == kReadTimeout) continue;
            if (received < 0) {
                result.disconnected = true;
                if (request->disconnect_expected) result.error.clear();
                else result.error = usb_error("USB read failed", received);
                disconnect();
                break;
            }
            // A blocking read may return after its timeout. Never accept a
            // late reply after submit() has already reported an expired request.
            if (std::chrono::steady_clock::now() >= request->deadline ||
                request->cancelled.load()) break;
            if (received == 0) continue;
            auto matched = response.feed(chunk.data(), chunk.size());
            if (response.failed()) {
                result.error = "DUML response exceeded its bounded stream budget.";
                break;
            }
            if (!matched) continue;
            result.reply = DumlReplyState::Matched;
            result.response = std::move(matched->payload);
            result.error.clear();
            break;
        }
        if (result.reply != DumlReplyState::Matched && !result.disconnected) {
            result.reply = DumlReplyState::TimedOut;
            if (!request->disconnect_expected && result.error.empty()) result.error = "DUML response timed out.";
            // The reply boundary is no longer trustworthy after an expired request.
            disconnect();
        }
        {
            std::lock_guard lock(state_mutex_);
            result.generation_after = state_.generation;
        }
        complete(request, std::move(result));
    }

    void process_stock_read(const std::shared_ptr<PendingStockRead>& read) {
        DjiFileReadResult result;
        DjiInboundDecoder decoder;
        const bool core = dji_core_evidence_path(read->remote_path);
        const auto destination = core || read->bootstrap_proxy ? kCoreEvidenceDestination : kFileTransferDestination;
        auto fail = [&](std::string error) {
            result.error = std::move(error);
            disconnect();
            complete(read, std::move(result));
        };
        if (read->cancelled.load() || std::chrono::steady_clock::now() >= read->deadline) {
            fail("Stock status read expired before it started.");
            return;
        }
        const auto slash = read->remote_path.find_last_of('/');
        const auto basename = read->remote_path.substr(slash + 1);
        DumlCommand request;
        request.source = 0x0a;
        request.destination = destination;
        request.sequence = next_duml_sequence();
        request.attributes = core || read->bootstrap_proxy ? 0x40 : 0x20;
        request.command_set = 0;
        request.command_id = kFileTransferCommand;
        request.payload = {8, static_cast<std::uint8_t>(read->remote_path.size())};
        request.payload.insert(request.payload.end(), read->remote_path.begin(),
                               read->remote_path.end());
        auto write_command = [&](const DumlCommand& command) {
            const auto encoded = encode_duml_command(command);
            const int written = usb_bulk_write(handle_, 0x04,
                reinterpret_cast<char*>(const_cast<std::uint8_t*>(encoded.data())),
                static_cast<int>(encoded.size()), 1500);
            return written == static_cast<int>(encoded.size());
        };
        auto reply = [&](std::uint16_t sequence,
                         const std::vector<std::uint8_t>& payload) {
            DumlCommand command;
            command.source = 0x0a;
            command.destination = destination;
            command.sequence = sequence;
            command.attributes = 0xa0;
            command.command_set = 0;
            command.command_id = kFileTransferCommand;
            command.payload = payload;
            return write_command(command);
        };
        if (core) {
            const int written = usb_bulk_write(handle_, 0x04,
                reinterpret_cast<char*>(read->route_packet.data()),
                static_cast<int>(read->route_packet.size()), 1500);
            if (written != static_cast<int>(read->route_packet.size())) {
                fail("Could not enable the approved Core evidence route.");
                return;
            }
            std::this_thread::sleep_for(std::chrono::milliseconds(200));
        }
        if (!write_command(request)) {
            fail("Could not request the stock recovery status file.");
            return;
        }
        constexpr std::uint16_t pack_size = 980;
        bool accepted = false;
        std::uint32_t expected_size = 0;
        std::map<std::uint32_t, std::vector<std::uint8_t>> fragments;
        auto append32 = [](std::vector<std::uint8_t>& bytes, std::uint32_t value) {
            for (unsigned shift = 0; shift < 32; shift += 8)
                bytes.push_back(static_cast<std::uint8_t>(value >> shift));
        };
        while (!(stopping_.load() || transport_cancelled()) && !read->cancelled.load() &&
               std::chrono::steady_clock::now() < read->deadline) {
            std::vector<std::uint8_t> bytes;
            const int received = read_packet(bytes, 100);
            if (received == kReadTimeout || received == 0) continue;
            if (received < 0) {
                fail("USB disconnected during the stock status read.");
                return;
            }
            const auto malformed_before = decoder.malformed();
            for (const auto& frame : decoder.feed(bytes.data(), bytes.size())) {
                if (const auto* duml = std::get_if<DumlFrame>(&frame)) route_log(*duml);
                DjiInboundFrame stock_frame = frame;
                if (auto embedded = dji_stock_embedded_request(
                        frame, 0x0a, destination))
                    stock_frame = std::move(*embedded);
                if (dji_stock_file_reply(stock_frame, 0x0a, destination) &&
                    dji_file_sequence(stock_frame) == request.sequence) {
                    const auto& payload = dji_file_payload(stock_frame);
                    if (payload == std::vector<std::uint8_t>{1}) continue;
                    if (payload == std::vector<std::uint8_t>{0}) {
                        accepted = true;
                        continue;
                    }
                    if (core && payload == std::vector<std::uint8_t>{0xdf}) {
                        std::this_thread::sleep_for(std::chrono::seconds(2));
                        request.sequence = next_duml_sequence();
                        if (!write_command(request)) {
                            fail("Could not retry the Core evidence read.");
                            return;
                        }
                        continue;
                    }
                    fail("Stock Blackbox rejected the status file request.");
                    return;
                }
                if (!dji_stock_file_request(stock_frame, 0x0a, destination))
                    continue;
                const auto sequence = dji_file_sequence(stock_frame);
                const auto& payload = dji_file_payload(stock_frame);
                if (payload.empty()) continue;
                if (payload[0] == 1) {
                    const auto begin = parse_dji_stock_send_begin(payload, basename);
                    if (expected_size != 0 || !begin.ok) {
                        reply(sequence, {0xe3});
                        fail("Stock sender requested an unexpected file or transfer mode.");
                        return;
                    }
                    expected_size = begin.size;
                    // The live stock route sends a transport ACK (0x01) and
                    // then this validated begin, without a separate 0x00.
                    accepted = true;
                    if (!reply(sequence, {0,
                            static_cast<std::uint8_t>(pack_size),
                            static_cast<std::uint8_t>(pack_size >> 8),
                            1, 0, 1, 1})) {
                        fail("Could not acknowledge the stock file-send request.");
                        return;
                    }
                    continue;
                }
                if (payload[0] == 4) {
                    const auto fragment = parse_dji_stock_send_fragment(
                        payload, expected_size, pack_size);
                    if (!fragment.ok) {
                        fail(fragment.error);
                        return;
                    }
                    const auto existing = fragments.find(fragment.index);
                    if (existing != fragments.end() && existing->second != fragment.bytes) {
                        fail("Stock sender changed an already received fragment.");
                        return;
                    }
                    fragments[fragment.index] = fragment.bytes;
                    const auto high = fragments.rbegin()->first;
                    std::vector<std::uint8_t> ack{0};
                    append32(ack, high);
                    for (std::uint32_t index = 0; index <= high; ++index) {
                        if (fragments.find(index) == fragments.end()) {
                            append32(ack, index);
                            append32(ack, 1);
                        }
                    }
                    if (!reply(sequence, ack)) {
                        fail("Could not acknowledge the stock file fragment.");
                        return;
                    }
                    continue;
                }
                if (payload[0] == 3) {
                    std::array<std::uint8_t, 16> expected_md5{};
                    std::array<std::uint8_t, 16> actual_md5{};
                    std::string hash_error;
                    std::vector<std::uint8_t> content;
                    const auto count = (expected_size + pack_size - 1) / pack_size;
                    if (expected_size != 0 && count == fragments.size()) {
                        content.reserve(expected_size);
                        for (std::uint32_t index = 0; index < count; ++index) {
                            const auto found = fragments.find(index);
                            if (found == fragments.end()) break;
                            content.insert(content.end(), found->second.begin(), found->second.end());
                        }
                    }
                    if (!accepted || !parse_dji_stock_send_checksum(payload, expected_md5) ||
                        content.size() != expected_size ||
                        !md5_digest(content, actual_md5, hash_error) ||
                        actual_md5 != expected_md5) {
                        reply(sequence, {0xf2});
                        fail("Stock status file checksum or request did not verify.");
                        return;
                    }
                    if (!reply(sequence, {0})) {
                        fail("Could not acknowledge the verified stock status file.");
                        return;
                    }
                    result.ok = true;
                    result.bytes = std::move(content);
                    complete(read, std::move(result));
                    return;
                }
                fail("Stock sender used an unsupported file-transfer operation.");
                return;
            }
            if (decoder.malformed() != malformed_before) note_malformed();
        }
        fail("Stock sender did not finish the status transfer in time.");
    }

    void process_upload(const std::shared_ptr<PendingUpload>& upload) {
        DjiFileUploadResult result;
        DjiInboundDecoder decoder;
        auto fail = [&](std::string error) {
            result.error = std::move(error);
            decoder.reset();
            disconnect();
            complete(upload, std::move(result));
        };
        if (transport_cancelled() || upload->cancelled.load() || std::chrono::steady_clock::now() >= upload->deadline) {
            fail("DJI file transfer expired before it was started.");
            return;
        }

        std::vector<std::uint8_t> data;
        if (upload->discard_after_md5) {
            data = {0x58};
        } else if(upload->memory){
            data=std::move(*upload->memory);
        } else {
            std::ifstream input(upload->local_path, std::ios::binary | std::ios::ate);
            if (!input) {
                fail("Could not open the verified bundle for DJI transfer.");
                return;
            }
            const auto end = input.tellg();
            if (end <= 0 || static_cast<std::uint64_t>(end) >
                    (std::numeric_limits<std::uint32_t>::max)()) {
                fail("Bundle size is outside the DJI transfer limit.");
                return;
            }
            data.resize(static_cast<std::size_t>(end));
            input.seekg(0);
            input.read(reinterpret_cast<char*>(data.data()),
                       static_cast<std::streamsize>(data.size()));
            if (!input || input.gcount() != static_cast<std::streamsize>(data.size())) {
                fail("Bundle changed or ended while preparing the DJI transfer.");
                return;
            }
        }
        std::array<std::uint8_t, 16> digest{};
        std::string hash_error;
        if (!md5_digest(data, digest, hash_error)) {
            fail(std::move(hash_error));
            return;
        }

        struct FileReply {
            std::uint16_t sequence = 0;
            std::vector<std::uint8_t> payload;
        };
        auto collect = [&](std::chrono::steady_clock::time_point deadline,
                           std::vector<FileReply>& replies, std::string& error,
                           const auto& ready) {
            return wait_for_dji_reply([]{return std::chrono::steady_clock::now();}, deadline, [&] {
                if(transport_cancelled())return false;
                const auto left = std::chrono::duration_cast<std::chrono::milliseconds>(
                    deadline - std::chrono::steady_clock::now());
                std::vector<std::uint8_t> bytes;
                const int received = read_packet(bytes, static_cast<int>(
                    (std::max<std::int64_t>)(1, (std::min<std::int64_t>)(100, left.count()))));
                if (received == kReadTimeout) return true;
                if (received < 0) {
                    error = usb_error("USB read failed during DJI file transfer", received);
                    return false;
                }
                if (received == 0) return true;
                const auto malformed_before = decoder.malformed();
                for (auto& inbound : decoder.feed(bytes.data(), bytes.size())) {
                    if (auto* duml = std::get_if<DumlFrame>(&inbound)) {
                        route_log(*duml);
                        if (duml->source == kFileTransferDestination &&
                            duml->destination == 0x0a && (duml->attributes & 0x80) != 0 &&
                            duml->command_set == 0 && duml->command_id == kFileTransferCommand)
                            replies.push_back({duml->sequence, std::move(duml->payload)});
                    } else if (auto* logic = std::get_if<DjiLogicFrame>(&inbound)) {
                        if (logic->peer_host == dji_wire_host_id(0x0a) &&
                            logic->service_host == dji_wire_host_id(kFileTransferDestination) &&
                            (logic->attributes & 0x80) != 0 &&
                            logic->message_id == kFileTransferCommand)
                            replies.push_back({logic->sequence, std::move(logic->payload)});
                    }
                }
                if (decoder.malformed() != malformed_before) note_malformed();
                return true;
            }, [&]{return ready(replies);});
        };
        auto write_encoded = [&](const std::vector<std::uint8_t>& encoded,
                                 std::string& error) {
            const int written = usb_bulk_write(handle_, selected_descriptor_.endpoint_out,
                reinterpret_cast<char*>(const_cast<std::uint8_t*>(encoded.data())),
                static_cast<int>(encoded.size()), 1500);
            if (written == static_cast<int>(encoded.size())) return true;
            error = usb_error("USB write failed during DJI file transfer", written);
            return false;
        };
        auto send_and_wait = [&](const std::vector<std::uint8_t>& payload,
                                 std::chrono::milliseconds timeout,
                                 std::vector<std::uint8_t>& response,
                                 std::string& error,
                                 std::uint8_t attributes) {
            DumlCommand command;
            command.source = 0x0a;
            command.destination = kFileTransferDestination;
            command.sequence = next_duml_sequence();
            command.attributes = attributes;
            command.command_set = 0;
            command.command_id = kFileTransferCommand;
            command.payload = payload;
            if (!write_encoded(encode_duml_command(command), error)) return false;
            const auto deadline = std::chrono::steady_clock::now() + timeout;
            while (!transport_cancelled() && std::chrono::steady_clock::now() < deadline) {
                std::vector<FileReply> replies;
                const auto slice = (std::min)(deadline,
                    std::chrono::steady_clock::now() + std::chrono::milliseconds(120));
                if (!collect(slice, replies, error, [&](const auto& received) {
                    return std::any_of(received.begin(), received.end(), [&](const auto& reply) {
                        return reply.sequence == command.sequence &&
                            !(attributes == 0x20 && reply.payload == std::vector<std::uint8_t>{1});
                    });
                })) return false;
                for (auto& reply : replies) {
                    if (reply.sequence != command.sequence) continue;
                    // Begin with 0x20 first receives a transport ACK (01),
                    // followed by the file-transfer handler's result.
                    if (attributes == 0x20 &&
                        reply.payload == std::vector<std::uint8_t>{1}) continue;
                    response = std::move(reply.payload);
                    return true;
                }
            }
            error = "Timed out waiting for the DJI file-transfer response.";
            return false;
        };
        auto append32 = [](std::vector<std::uint8_t>& bytes, std::uint32_t value) {
            bytes.push_back(static_cast<std::uint8_t>(value));
            bytes.push_back(static_cast<std::uint8_t>(value >> 8));
            bytes.push_back(static_cast<std::uint8_t>(value >> 16));
            bytes.push_back(static_cast<std::uint8_t>(value >> 24));
        };
        auto report = [&](std::uint64_t completed) {
            if (!upload->progress) return;
            try {
                upload->progress(completed, data.size());
            } catch (...) {
                // UI progress is advisory and must never affect device transfer state.
            }
        };

        std::vector<std::uint8_t> begin{1};
        append32(begin, static_cast<std::uint32_t>(data.size()));
        begin.push_back(static_cast<std::uint8_t>(upload->remote_name.size()));
        begin.insert(begin.end(), upload->remote_name.begin(), upload->remote_name.end());
        begin.insert(begin.end(), {0, 1, 1});
        std::vector<std::uint8_t> response;
        std::string transfer_error;
        if (!send_and_wait(begin, std::chrono::seconds(3), response, transfer_error, 0x20) ||
            response.size() != 7 || response[0] != 0) {
            fail(transfer_error.empty() ? "DJI receiver rejected the upload request."
                                        : std::move(transfer_error));
            return;
        }
        const std::uint16_t pack_size = static_cast<std::uint16_t>(
            response[1] | (response[2] << 8));
        const std::uint16_t receiver_window = static_cast<std::uint16_t>(
            response[3] | (response[4] << 8));
        if (pack_size == 0 || pack_size > 980 || receiver_window == 0 ||
            response[5] != 1 || response[6] != 1) {
            fail("DJI receiver negotiated unsafe file-transfer parameters.");
            return;
        }
        const std::size_t sender_window = dji_upload_sender_window(receiver_window);
        const std::uint32_t fragment_count = static_cast<std::uint32_t>(
            (data.size() + pack_size - 1) / pack_size);
        const std::uint32_t final_fragment = fragment_count - 1;
        std::vector<bool> acknowledged(fragment_count, false);
        std::vector<bool> retransmit_queued(fragment_count, false);
        std::vector<unsigned> sends(fragment_count, 0);
        std::map<std::uint32_t, std::chrono::steady_clock::time_point> inflight;
        std::deque<std::uint32_t> retransmit;
        std::uint32_t next_unsent = 0;
        std::uint32_t acknowledged_count = 0;
        auto last_ack = std::chrono::steady_clock::now();
        std::uint64_t acknowledged_bytes = 0;
        report(0);

        auto queue_fragment = [&](std::uint32_t fragment) {
            if (!acknowledged[fragment] && !retransmit_queued[fragment]) {
                retransmit.push_back(fragment);
                retransmit_queued[fragment] = true;
            }
        };
        while (acknowledged_count < fragment_count) {
            if(transport_cancelled()){fail("Transfer cancelled; result requires checking.");return;}
            if (transport_cancelled() || upload->cancelled.load() || std::chrono::steady_clock::now() >= upload->deadline) {
                fail("DJI file transfer was cancelled or exceeded its safety deadline.");
                return;
            }
            while (!retransmit.empty() ||
                   (inflight.size() < sender_window && next_unsent < fragment_count)) {
                std::uint32_t fragment = 0;
                if (!retransmit.empty()) {
                    fragment = retransmit.front();
                    retransmit.pop_front();
                    retransmit_queued[fragment] = false;
                } else {
                    fragment = next_unsent++;
                }
                if (acknowledged[fragment]) continue;
                if (++sends[fragment] > 6) {
                    fail("DJI file-transfer fragment exceeded the retransmission limit.");
                    return;
                }
                const auto start = static_cast<std::size_t>(fragment) * pack_size;
                const auto count = (std::min<std::size_t>)(pack_size, data.size() - start);
                std::vector<std::uint8_t> payload{4};
                append32(payload, fragment);
                payload.insert(payload.end(), data.begin() + static_cast<std::ptrdiff_t>(start),
                               data.begin() + static_cast<std::ptrdiff_t>(start + count));
                DumlCommand command;
                command.source = 0x0a;
                command.destination = kFileTransferDestination;
                command.sequence = next_duml_sequence();
                command.command_set = 0;
                command.command_id = kFileTransferCommand;
                command.payload = std::move(payload);
                if (!write_encoded(encode_duml_command(command), transfer_error)) {
                    fail(std::move(transfer_error));
                    return;
                }
                inflight[fragment] = std::chrono::steady_clock::now();
            }

            std::vector<FileReply> replies;
            if (!collect(std::chrono::steady_clock::now() + std::chrono::milliseconds(120),
                         replies, transfer_error, [&](const auto& received) {
                             return std::any_of(received.begin(), received.end(), [&](const auto& reply) {
                                 return parse_dji_lost_list_ack(reply.payload, final_fragment).ok;
                             });
                         })) {
                fail(std::move(transfer_error));
                return;
            }
            bool received_ack = false;
            for (const auto& reply : replies) {
                const auto ack = parse_dji_lost_list_ack(reply.payload, final_fragment);
                if (!ack.ok || ack.high_water >= next_unsent) continue;
                received_ack = true;
                last_ack = std::chrono::steady_clock::now();
                std::unordered_set<std::uint32_t> missing;
                for (const auto& [start, count] : ack.missing_ranges)
                    for (std::uint32_t index = 0; index < count; ++index)
                        missing.insert(start + index);
                acknowledge_upload_window(inflight, ack.high_water, missing,
                    [&](std::uint32_t fragment) {
                    if (!acknowledged[fragment]) {
                        acknowledged[fragment] = true;
                        ++acknowledged_count;
                        acknowledged_bytes += acknowledged_fragment_bytes(fragment,pack_size,data.size());
                    }
                    retransmit_queued[fragment] = false;
                });
                for (const auto fragment : missing) queue_fragment(fragment);
                report(acknowledged_bytes);
            }
            const auto now = std::chrono::steady_clock::now();
            if (!received_ack && now - last_ack >= std::chrono::seconds(1)) {
                if (inflight.empty()) {
                    fail("DJI receiver made no progress and no fragments remain in flight.");
                    return;
                }
                for (const auto& [fragment, _] : inflight) queue_fragment(fragment);
                last_ack = now;
            }
        }

        std::vector<std::uint8_t> finish{3};
        if (upload->discard_after_md5) digest[0] ^= 1;
        finish.insert(finish.end(), digest.begin(), digest.end());
        response.clear();
        // The receiver returns the final MD5 status for 0x40; with 0x20 it
        // only returned the preliminary transport ACK on live ZV902 hardware.
        if (!send_and_wait(finish, std::chrono::seconds(7), response, transfer_error,
                           0x40) ||
            response != std::vector<std::uint8_t>{
                static_cast<std::uint8_t>(upload->discard_after_md5 ? 0xf2 : 0)}) {
            fail(transfer_error.empty() ? "DJI receiver rejected the final MD5."
                                        : std::move(transfer_error));
            return;
        }
        report(data.size());
        result.ok = true;
        decoder.reset();
        complete(upload, std::move(result));
    }

    std::shared_ptr<PendingUpload> pop_upload() {
        std::lock_guard lock(queue_mutex_);
        if (upload_queue_.empty()) return {};
        auto upload = std::move(upload_queue_.front());
        upload_queue_.pop_front();
        return upload;
    }

    std::shared_ptr<PendingStockRead> pop_stock_read() {
        std::lock_guard lock(queue_mutex_);
        if (stock_read_queue_.empty()) return {};
        auto read = std::move(stock_read_queue_.front());
        stock_read_queue_.pop_front();
        return read;
    }

    std::shared_ptr<PendingRequest> pop_request() {
        std::lock_guard lock(queue_mutex_);
        if (queue_.empty()) return {};
        auto request = std::move(queue_.front());
        queue_.pop_front();
        return request;
    }

    void expire_queued_requests() {
        std::deque<std::shared_ptr<PendingRequest>> expired;
        std::deque<std::shared_ptr<PendingUpload>> expired_uploads;
        std::deque<std::shared_ptr<PendingStockRead>> expired_reads;
        {
            std::lock_guard lock(queue_mutex_);
            const auto now = std::chrono::steady_clock::now();
            for (auto it = queue_.begin(); it != queue_.end();) {
                if ((*it)->cancelled.load() || now >= (*it)->deadline) {
                    expired.push_back(std::move(*it));
                    it = queue_.erase(it);
                } else {
                    ++it;
                }
            }
            for (auto it = upload_queue_.begin(); it != upload_queue_.end();) {
                if ((*it)->cancelled.load() || now >= (*it)->deadline) {
                    expired_uploads.push_back(std::move(*it));
                    it = upload_queue_.erase(it);
                } else {
                    ++it;
                }
            }
            for (auto it = stock_read_queue_.begin(); it != stock_read_queue_.end();) {
                if ((*it)->cancelled.load() || now >= (*it)->deadline) {
                    expired_reads.push_back(std::move(*it));
                    it = stock_read_queue_.erase(it);
                } else {
                    ++it;
                }
            }
        }
        for (auto& request : expired) {
            DumlDispatchResult result;
            result.reply = DumlReplyState::TimedOut;
            result.error = "DUML request expired before a device connection was available.";
            complete(request, std::move(result));
        }
        for (auto& upload : expired_uploads)
            complete(upload, {false,
                "DJI file transfer expired before a device connection was available."});
        for (auto& read : expired_reads)
            complete(read, {false, {},
                "Stock status read expired before a device connection was available."});
    }

    void run() {
        set_connection(false, false, false);
        while (!(stopping_.load() || transport_cancelled())) {
            if (!handle_) {
                expire_queued_requests();
                const auto opened = open_device();
                handle_ = opened.handle;
                selected_descriptor_ = opened.descriptor;
                set_connection(false, opened.present, opened.busy, opened.error);
                if (!handle_) {
                    std::unique_lock lock(queue_mutex_);
                    queue_cv_.wait_for(lock, std::chrono::milliseconds(250));
                    continue;
                }
                // A successful claim can precede a usable endpoint during USB
                // re-enumeration. Count a generation only after an endpoint read
                // succeeds or reaches the normal idle timeout.
                std::vector<std::uint8_t> probe;
                const int probed = read_packet(probe, 100);
                if (probed < 0 && probed != kReadTimeout) {
                    disconnect();
                    std::unique_lock lock(queue_mutex_);
                    queue_cv_.wait_for(lock, std::chrono::milliseconds(100));
                    continue;
                }
                set_connection(true, true, false);
                if (probed > 0) process_packet(probe, nullptr);
            }

            if (auto upload = pop_upload()) {
                process_upload(upload);
                continue;
            }
            if (auto read = pop_stock_read()) {
                process_stock_read(read);
                continue;
            }
            if (auto request = pop_request()) {
                process_request(request);
                continue;
            }

            std::vector<std::uint8_t> bytes;
            const int received = read_packet(bytes, 100);
            if (received > 0) process_packet(bytes, nullptr);
            else if (received < 0 && received != kReadTimeout) disconnect();
        }
        disconnect();
        while (auto request = pop_request()) {
            DumlDispatchResult result;
            result.error = "DUML dispatcher stopped.";
            complete(request, std::move(result));
        }
        while (auto upload = pop_upload())
            complete(upload, {false, "DUML dispatcher stopped."});
        while (auto read = pop_stock_read())
            complete(read, {false, {}, "DUML dispatcher stopped."});
    }

    mutable std::mutex state_mutex_;
    std::condition_variable connection_cv_;
    DumlTransportSnapshot state_;
    std::timed_mutex session_mutex_;
    std::mutex queue_mutex_;
    std::condition_variable queue_cv_;
    std::deque<std::shared_ptr<PendingRequest>> queue_;
    std::deque<std::shared_ptr<PendingUpload>> upload_queue_;
    std::deque<std::shared_ptr<PendingStockRead>> stock_read_queue_;
    std::mutex log_mutex_;
    std::condition_variable log_cv_;
    std::deque<std::string> logs_;
    DumlLogReassembler reassembler_;
    usb_dev_handle* handle_ = nullptr;
    ManagedUsbDescriptor selected_descriptor_;
    std::atomic<bool> stopping_{false};
    std::thread worker_;
};

std::unique_ptr<WindowsDumlDispatcher>& dispatcher_owner(){
    static std::unique_ptr<WindowsDumlDispatcher> instance;return instance;
}
WindowsDumlDispatcher& dispatcher() {
    (void)target_state();(void)enumeration_mutex();
    auto& instance=dispatcher_owner();if(!instance)instance=std::make_unique<WindowsDumlDispatcher>();return *instance;
}

class DispatcherBulkChannel final : public BulkChannel {
public:
    DispatcherBulkChannel(WindowsDumlDispatcher& owner,
                          std::unique_lock<std::timed_mutex> session,
                          int timeout_ms, int required_interface)
        : owner_(owner), session_(std::move(session)), timeout_ms_(timeout_ms),
          required_interface_(required_interface) {}

    ChannelResult exchange(const BulkFrame& request) override {
        DumlCommand command;
        command.source = 0x0a;
        command.destination = 0x1e;
        command.command_set = 0x3f;
        command.command_id = 0x7f;
        command.payload = encode_bulk_frame(request);
        const auto result = owner_.submit(std::move(command), false,
                                          std::chrono::milliseconds(timeout_ms_), required_interface_);
        if (result.write != DumlWriteState::Complete ||
            result.reply != DumlReplyState::Matched)
            return {false, {}, result.error.empty() ? "Visor bulk response timed out"
                                                    : result.error};
        const auto decoded = decode_bulk_frame(result.response);
        if (!decoded.ok) return {false, {}, decoded.error};
        if (decoded.frame.request_id != request.request_id)
            return {false, {}, "Visor bulk response ID did not match"};
        if (decoded.frame.operation == BulkOperation::Error || decoded.frame.status != 0)
            return {false, {}, "device returned bulk status " +
                std::to_string(decoded.frame.status)};
        return {true, decoded.frame, {}};
    }

private:
    WindowsDumlDispatcher& owner_;
    std::unique_lock<std::timed_mutex> session_;
    int timeout_ms_;
    int required_interface_;
};

}  // namespace

UsbPresenceResult probe_usb_device(unsigned vendor_id, unsigned product_id,
                                   int interface_number) {
    if (vendor_id != kVendorId || product_id != kProductId ||
        interface_number < -1 || interface_number > 255)
        return {false, {}, "Unsupported DJI USB family or interface restriction."};
    // Presence observation must not reopen/claim the dispatcher's role handle
    // or refresh libusb's structures while that handle is active. SetupAPI
    // counts physical parents independently; role admission stays in open_device.
    const auto parent = physical_usb_parent();
    if (!parent.error.empty()) return {false, {}, parent.error};
    if (parent.count != 1) return {};
    auto& target = target_state();
    std::lock_guard target_lock(target.mutex);
    if (!target.identity.accepts(parent.serial) ||
        (target.opened && target.opened_serial != parent.serial))
        return {false, {}, "Physical USB parent does not match the pinned or opened target."};
    if (interface_number >= 0 && (!target.opened || target.opened_interface != interface_number))
        return {false, {}, "Requested interface has no currently validated command-role handle."};
    return {true, parent.serial, {}};
}

bool pin_windows_usb_target(const std::string& expected_serial) {
    auto& target = target_state();
    std::lock_guard lock(target.mutex);
    return target.identity.bind(expected_serial, target.opened_serial, target.opened);
}

ChannelOpenResult open_windows_libusb_channel(unsigned vendor_id, unsigned product_id,
                                              int interface_number, int timeout_ms,
                                              const std::string& expected_serial) {
    if (vendor_id != kVendorId || product_id != kProductId ||
        interface_number < -1 || interface_number > 255 || timeout_ms <= 0)
        return {{}, "unsupported managed USB interface"};
    if (!expected_serial.empty() && !UsbTargetIdentity::valid(expected_serial))
        return {{}, "USB target serial is invalid."};
    if (!expected_serial.empty() && !pin_windows_usb_target(expected_serial))
        return {{}, "USB target pin is invalid or conflicts with the opened target."};
    auto& owner = dispatcher();
    const auto deadline = std::chrono::steady_clock::now() +
        std::chrono::milliseconds((std::max)(timeout_ms, 250));
    std::unique_lock<std::timed_mutex> session(owner.session_mutex(), std::defer_lock);
    if (!session.try_lock_until(deadline))
        return {{}, "managed USB bulk interface is busy"};
    if (!owner.wait_connected(deadline)) {
        const auto state = owner.snapshot();
        return {{}, !state.error.empty() ? state.error : state.interface_busy ? "managed USB bulk interface is busy"
                                         : "managed USB bulk interface was not found"};
    }
    if (interface_number >= 0 && owner.snapshot().interface_number != interface_number)
        return {{}, "Discovered DUSS function does not match the requested USB interface."};
    return {std::make_unique<DispatcherBulkChannel>(owner, std::move(session), timeout_ms,
                                                   interface_number), {}};
}

DumlDispatchResult dispatch_duml_command(const DumlCommand& command,
                                         bool disconnect_expected,
                                         std::chrono::milliseconds timeout) {
    auto& owner = dispatcher();
    const auto deadline = std::chrono::steady_clock::now() + timeout;
    std::unique_lock<std::timed_mutex> session(owner.session_mutex(), std::defer_lock);
    if (!session.try_lock_until(deadline)) {
        DumlDispatchResult result;
        result.error = "DUML dispatcher is busy.";
        return result;
    }
    const auto remaining = std::chrono::duration_cast<std::chrono::milliseconds>(
        deadline - std::chrono::steady_clock::now());
    return owner.submit(command, disconnect_expected,
                        (std::max)(std::chrono::milliseconds(1), remaining));
}

DjiFileUploadResult upload_dji_file(const std::filesystem::path& local_path,
                                    const std::string& remote_name,
                                    DjiFileProgress progress) {
    auto& owner = dispatcher();
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(5);
    std::unique_lock<std::timed_mutex> session(owner.session_mutex(), std::defer_lock);
    if (!session.try_lock_until(deadline))
        return {false, "DUML dispatcher is busy."};
    if (!owner.wait_connected(deadline)) {
        const auto state = owner.snapshot();
        return {false, state.interface_busy ? "Managed USB bulk interface is busy."
                                            : "Managed USB bulk interface was not found."};
    }
    return owner.submit_upload(local_path, remote_name, std::move(progress));
}

DjiFileUploadResult upload_dji_bytes(std::vector<std::uint8_t> data,
                                    const std::string& remote_name,
                                    DjiFileProgress progress) {
    if(data.empty()||data.size()>8ULL*1024*1024)return {false,"Memory upload exceeds bound."};
    auto& owner = dispatcher();
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(5);
    std::unique_lock<std::timed_mutex> session(owner.session_mutex(), std::defer_lock);
    if (!session.try_lock_until(deadline))
        return {false, "DUML dispatcher is busy."};
    if (!owner.wait_connected(deadline)) {
        const auto state = owner.snapshot();
        return {false, state.interface_busy ? "Managed USB bulk interface is busy."
                                            : "Managed USB bulk interface was not found."};
    }
    return owner.submit_upload({}, remote_name, std::move(progress),false,
        std::make_shared<std::vector<std::uint8_t>>(std::move(data)));
}

DjiFileUploadResult discard_dji_staged_file(const std::string& remote_name) {
    auto& owner = dispatcher();
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(5);
    std::unique_lock<std::timed_mutex> session(owner.session_mutex(), std::defer_lock);
    if (!session.try_lock_until(deadline))
        return {false, "DUML dispatcher is busy."};
    if (!owner.wait_connected(deadline)) {
        const auto state = owner.snapshot();
        return {false, state.interface_busy ? "Managed USB bulk interface is busy."
                                            : "Managed USB bulk interface was not found."};
    }
    return owner.submit_upload({}, remote_name, {}, true);
}

DjiFileReadResult read_dji_stock_status(const std::string& remote_path) {
    if (!dji_stock_status_path(remote_path))
        return {false, {}, "Stock status path is outside the fixed recovery allowlist."};
    auto& owner = dispatcher();
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(5);
    std::unique_lock<std::timed_mutex> session(owner.session_mutex(), std::defer_lock);
    if (!session.try_lock_until(deadline))
        return {false, {}, "DUML dispatcher is busy."};
    if (!owner.wait_connected(deadline)) {
        const auto state = owner.snapshot();
        return {false, {}, state.interface_busy ? "Managed USB bulk interface is busy."
                                                  : "Managed USB bulk interface was not found."};
    }
    return owner.submit_stock_read(remote_path);
}

DjiFileReadResult read_dji_core_evidence(const std::string& route_hex, std::chrono::seconds timeout) {
    auto nibble = [](char value) -> int {
        if (value >= '0' && value <= '9') return value - '0';
        if (value >= 'a' && value <= 'f') return value - 'a' + 10;
        if (value >= 'A' && value <= 'F') return value - 'A' + 10;
        return -1;
    };
    if (route_hex.size() != 128)
        return {false, {}, "Core evidence route packet has an invalid length."};
    std::vector<std::uint8_t> route;
    route.reserve(64);
    for (std::size_t at = 0; at < route_hex.size(); at += 2) {
        const int high = nibble(route_hex[at]);
        const int low = nibble(route_hex[at + 1]);
        if (high < 0 || low < 0)
            return {false, {}, "Core evidence route packet is not hex."};
        route.push_back(static_cast<std::uint8_t>((high << 4) | low));
    }
    const auto frames = decode_duml_frames(route);
    if (frames.size() != 1 || route[1] != route.size() ||
        frames[0].source != 0x59 || frames[0].destination != kCoreEvidenceDestination ||
        frames[0].attributes != 0x80 || frames[0].command_set != 0 ||
        frames[0].command_id != 0xaa)
        return {false, {}, "Core evidence route packet is not the approved command."};
    auto& owner = dispatcher();
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(5);
    std::unique_lock<std::timed_mutex> session(owner.session_mutex(), std::defer_lock);
    if (!session.try_lock_until(deadline))
        return {false, {}, "DUML dispatcher is busy."};
    if (!owner.wait_connected(deadline)) {
        const auto state = owner.snapshot();
        return {false, {}, state.interface_busy ? "Managed USB bulk interface is busy."
                                           : "Managed USB bulk interface was not found."};
    }
    return owner.submit_stock_read(kCoreEvidencePath, std::move(route), false, timeout);
}

StockBootstrapResult launch_dji_stock_bootstrap(const StockBootstrapRequest& request) {
    if (!valid_stock_bootstrap_request(request))
        return {StockBootstrapDispatch::NotDispatched, "Unsupported stock bootstrap request."};
    auto& owner = dispatcher();
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(180);
    std::unique_lock<std::timed_mutex> session(owner.session_mutex(), std::defer_lock);
    if (!session.try_lock_for(std::chrono::seconds(3)) || !owner.wait_connected(deadline))
        return {StockBootstrapDispatch::NotDispatched, "Stock USB is busy or unavailable."};
    // Confirm the current generation before starting the operation.


    const auto settled = owner.submit({0x2a,0x5c,0,0,0x51,{4},0x40}, false,
                                      std::chrono::seconds(3), 4);
    const auto serial = parse_production_serial_payload(settled.response);
    if (settled.write != DumlWriteState::Complete || settled.reply != DumlReplyState::Matched ||
        !serial.success || serial.production_sn != request.production_sn)
        return {StockBootstrapDispatch::NotDispatched, "Stock USB identity did not settle."};
    const auto generation = settled.generation_after;
    StockBootstrapIo io;
    std::string failed_exchange;
    io.same_target = [&] {
        const auto physical = physical_usb_parent();
        const auto state = owner.snapshot();
        std::lock_guard lock(target_state().mutex);
        return std::chrono::steady_clock::now() < deadline && physical.error.empty() && physical.count == 1 &&
            !target_state().identity.expected.empty() && physical.serial == target_state().identity.expected &&
            state.connected && state.generation == generation && state.interface_number == 4 &&
            state.endpoint_out == 0x04 && state.endpoint_in == 0x85;
    };
    io.exchange = [&](const DumlCommand& command) {
        const auto state = owner.snapshot();
        if (!state.connected || state.generation != generation || std::chrono::steady_clock::now() >= deadline)
            return DumlDispatchResult{};
        const auto remaining = std::chrono::duration_cast<std::chrono::milliseconds>(deadline - std::chrono::steady_clock::now());
        const bool cap = command.source == 0x59 && command.command_set == 0 && command.command_id == 0xaa;
        auto result = owner.submit(command, false,
            (std::min)(remaining, std::chrono::milliseconds(3000)), 4, !cap);
        if (result.write != DumlWriteState::Complete ||
            (!cap && result.reply != DumlReplyState::Matched)) {
            // Log bounded framing diagnostics without payloads.
            failed_exchange = " DUML source=" + std::to_string(command.source) +
                " destination=" + std::to_string(command.destination) +
                " command=" + std::to_string(command.command_set) + ":" +
                std::to_string(command.command_id) + ": " + result.error;
        }
        return result;
    };
    io.read = [&](const std::string& path) {
        if (owner.snapshot().generation != generation || std::chrono::steady_clock::now() >= deadline)
            return DjiFileReadResult{};
        return owner.submit_stock_read(path, {}, true);
    };
    io.md5 = [](const std::vector<std::uint8_t>& bytes) -> std::optional<std::array<std::uint8_t,16>> {
        std::array<std::uint8_t,16> digest{}; std::string error;
        if (!md5_digest(bytes,digest,error)) return {};
        return digest;
    };
    auto result = run_stock_bootstrap_sequence(request, io);
    if (!result.error.empty()) result.error += failed_exchange;
    return result;
}

StockIdentityResult read_dji_stock_identity(const std::string& production_sn) {
    if (!valid_production_serial(production_sn))
        return {false,{},{},{},"Invalid stock production serial."};
    auto& owner = dispatcher();
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(35);
    std::unique_lock<std::timed_mutex> session(owner.session_mutex(),std::defer_lock);
    if (!session.try_lock_for(std::chrono::seconds(3)) || !owner.wait_connected(deadline))
        return {false,{},{},{},"Stock USB is busy or unavailable."};
    const auto settled = owner.submit({0x2a,0x5c,0,0,0x51,{4},0x40},false,std::chrono::seconds(3),4);
    const auto serial = parse_production_serial_payload(settled.response);
    if (settled.write != DumlWriteState::Complete || settled.reply != DumlReplyState::Matched ||
        !serial.success || serial.production_sn != production_sn)
        return {false,{},{},{},"Stock USB identity did not settle."};
    const auto generation = settled.generation_after;
    StockBootstrapIo io;
    io.same_target = [&] {
        const auto physical = physical_usb_parent();
        const auto state = owner.snapshot();
        std::lock_guard lock(target_state().mutex);
        return std::chrono::steady_clock::now() < deadline && physical.error.empty() && physical.count == 1 &&
            !target_state().identity.expected.empty() && physical.serial == target_state().identity.expected &&
            state.connected && state.generation == generation && state.interface_number == 4 &&
            state.endpoint_out == 0x04 && state.endpoint_in == 0x85;
    };
    io.exchange = [&](const DumlCommand& command) {
        const auto state = owner.snapshot();
        if (!state.connected || state.generation != generation || std::chrono::steady_clock::now() >= deadline)
            return DumlDispatchResult{};
        const auto remaining = std::chrono::duration_cast<std::chrono::milliseconds>(deadline-std::chrono::steady_clock::now());
        const bool cap = command.source == 0x59 && command.command_set == 0 && command.command_id == 0xaa;
        return owner.submit(command,false,(std::min)(remaining,std::chrono::milliseconds(3000)),4,!cap);
    };
    io.read = [&](const std::string& path) {
        const auto state = owner.snapshot();
        if (!state.connected || state.generation != generation ||
            deadline-std::chrono::steady_clock::now() < std::chrono::seconds(10))
            return DjiFileReadResult{false,{},"Stock identity read deadline reached."};
        return owner.submit_stock_read(path,{},true);
    };
    io.md5 = [](const std::vector<std::uint8_t>& bytes) -> std::optional<std::array<std::uint8_t,16>> {
        std::array<std::uint8_t,16> digest{}; std::string error;
        if (!md5_digest(bytes,digest,error)) return {};
        return digest;
    };
    // Deliberately no cache: a new detection must observe its current USB generation.
    return read_stock_identity_sequence(production_sn,io);
}

DumlTransportSnapshot duml_transport_snapshot() { return dispatcher().snapshot(); }

bool wait_for_pushed_duml_log(std::string& output, std::chrono::milliseconds timeout) {
    return dispatcher().wait_log(output, timeout);
}

}  // namespace visor::device

extern "C" void visor_transport_shutdown(){visor::device::dispatcher_owner().reset();}
