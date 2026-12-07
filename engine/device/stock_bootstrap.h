#pragma once

#include "device/dji_file_transfer.h"
#include "device/duml_dispatcher.h"

#include <array>
#include <functional>
#include <optional>

namespace visor::device {

enum class StockBootstrapDispatch { NotDispatched, PreparationIncomplete, Dispatched, Unknown };

// Validated operation parameters.

struct StockBootstrapRequest {
    std::string session_id;
    std::string production_sn;
    std::string hardware;
    std::string firmware;
    std::string launcher_sha256;
};

struct StockBootstrapResult {
    StockBootstrapDispatch dispatch = StockBootstrapDispatch::NotDispatched;
    std::string error;
};

struct StockIdentityResult {
    bool ok = false;
    std::string production_sn;
    std::string hardware;
    std::string firmware;
    std::string error;
};

bool valid_stock_bootstrap_request(const StockBootstrapRequest& request);
bool stock_bootstrap_proxy_path(const std::string& path);

// One exclusive, bounded local USB session. Host tests supply inert callbacks.
struct StockBootstrapIo {
    std::function<DumlDispatchResult(const DumlCommand&)> exchange;
    std::function<DjiFileReadResult(const std::string&)> read;
    std::function<std::optional<std::array<std::uint8_t, 16>>(
        const std::vector<std::uint8_t>&)> md5;
    std::function<bool()> same_target;
};

StockBootstrapResult run_stock_bootstrap_sequence(
    const StockBootstrapRequest& request, const StockBootstrapIo& io);

// Read current device metadata; callers clear snapshots on connection loss.

StockIdentityResult read_stock_identity_sequence(
    const std::string& production_sn, const StockBootstrapIo& io);
StockIdentityResult read_dji_stock_identity(const std::string& production_sn);

// Hold the transport session lock for this operation.

StockBootstrapResult launch_dji_stock_bootstrap(const StockBootstrapRequest& request);

}  // namespace visor::device
