#pragma once

#include <cstdint>
#include <string>
#include <vector>

namespace visor::device {

// Preserve the exact identifier without normalization.

inline bool valid_production_serial(const std::string& value) {
    if (value.empty() || value.size() > 32) return false;
    for (const unsigned char ch : value)
        if (!((ch >= 'A' && ch <= 'Z') || (ch >= '0' && ch <= '9')))
            return false;
    return true;
}

struct ProductionSerialResult {
    bool success = false;
    std::string production_sn;
    std::string error;
};

inline ProductionSerialResult parse_production_serial_payload(
    const std::vector<std::uint8_t>& payload) {
    // Validate the response before extracting the identifier.

    if (payload.size() < 8 || payload.size() > 39 || payload[0] != 0 ||
        (static_cast<std::size_t>(payload[1]) |
         (static_cast<std::size_t>(payload[2]) << 8)) != payload.size() - 3)
        return {false, {}, "The goggles returned an invalid production serial reply."};
    const std::string serial(payload.begin() + 7, payload.end());
    if (!valid_production_serial(serial))
        return {false, {}, "The goggles returned an invalid production serial."};
    return {true, serial, {}};
}

ProductionSerialResult read_production_serial();

// Optional diagnostic identifier.
struct ProductSerialResult {
    bool success = false;
    std::string chip_sn;
    std::string error;
};

ProductSerialResult parse_chip_serial_payload(
    const std::vector<std::uint8_t>& payload);
ProductSerialResult read_chip_serial();

}  // namespace visor::device
