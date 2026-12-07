#pragma once

#include <cstdint>
#include <chrono>
#include <filesystem>
#include <functional>
#include <string>
#include <vector>

namespace visor::device {

using DjiFileProgress = std::function<void(std::uint64_t completed,
                                           std::uint64_t total)>;

struct DjiFileUploadResult {
    bool ok = false;
    std::string error;
};

DjiFileUploadResult upload_dji_bytes(std::vector<std::uint8_t> data,
                                    const std::string& remote_name,
                                    DjiFileProgress progress = {});
DjiFileUploadResult upload_dji_file(const std::filesystem::path& local_path,
                                    const std::string& remote_name,
                                    DjiFileProgress progress = {});

// Discard only the named staging file after its operation is abandoned.


DjiFileUploadResult discard_dji_staged_file(const std::string& remote_name);

struct DjiFileReadResult {
    bool ok = false;
    std::vector<std::uint8_t> bytes;
    std::string error;
};

// Read a bounded status response.

DjiFileReadResult read_dji_stock_status(const std::string& remote_path);

// Read a response using the supplied validated route.
DjiFileReadResult read_dji_core_evidence(const std::string& route_hex,
    std::chrono::seconds timeout = std::chrono::seconds(90));

}  // namespace visor::device
