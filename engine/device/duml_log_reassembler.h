#pragma once

#include "device/duml_codec.h"

#include <chrono>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <string>
#include <unordered_map>

namespace visor::device {

class DumlLogReassembler {
public:
    std::optional<std::string> accept(
        const DumlFrame& frame,
        std::chrono::steady_clock::time_point now = std::chrono::steady_clock::now());
    void reset();
    std::uint64_t rejected() const { return rejected_; }

private:
    struct Partial {
        std::uint32_t total = 0;
        std::string bytes;
        std::chrono::steady_clock::time_point updated;
    };

    void expire(std::chrono::steady_clock::time_point now);

    std::unordered_map<std::uint32_t, Partial> partials_;
    std::uint64_t rejected_ = 0;
};

}  // namespace visor::device
