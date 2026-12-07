#pragma once

#include "nlohmann/json.hpp"
#include <stdexcept>

namespace visor::device {

constexpr int kBulkDefaultExchangeTimeoutMs = 12000;
constexpr int kBulkProbeExchangeTimeoutMs = 3000;

// Optional for older workers. The courier accepts only a shorter, finite
// transport wait; fractions, booleans and overflowing integers are invalid.
inline int bulk_exchange_timeout_ms(const nlohmann::json& request) {
    if (!request.contains("timeout_ms")) return kBulkDefaultExchangeTimeoutMs;
    const auto& value = request.at("timeout_ms");
    if (!value.is_number_integer() || value < 1 || value > kBulkDefaultExchangeTimeoutMs)
        throw std::invalid_argument("invalid bulk exchange timeout");
    return value.get<int>();
}

}  // namespace visor::device
