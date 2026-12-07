#pragma once

#include <chrono>
#include <cstdint>
#include <string>
#include <vector>

namespace visor::device {

struct AuthorizedDumlOperation {
    std::uint8_t destination = 0;
    std::uint8_t command_set = 0;
    std::uint8_t command_id = 0;
    std::vector<std::uint8_t> payload;
    bool disconnect_expected = false;
};

struct AuthorizedDumlResult {
    bool sent = false;
    bool acknowledged = false;
    std::vector<std::uint8_t> response;
    std::string error;
};

AuthorizedDumlResult send_authorized_duml(
    const AuthorizedDumlOperation& operation,
    std::chrono::milliseconds timeout = std::chrono::seconds(3));

}  // namespace visor::device
