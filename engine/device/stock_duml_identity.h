#pragma once

#include <algorithm>
#include <cstdint>
#include <optional>
#include <string>
#include <vector>
#include "device/duml_codec.h"

namespace visor::device {

// Payload check for the existing read-only Common/Version Inquiry. Framing,
// CRCs and request/reply correlation remain DumlResponseStream's responsibility.
// Never turn arbitrary binary data into an identity by discarding bad bytes.
inline std::optional<std::string> stock_version_text(
    const std::vector<std::uint8_t>& payload) {
    if (payload.size() < 17 || payload.size() > 160 || payload.front() != 0 || payload[1] != 0x12)
        return std::nullopt;
    const auto begin = payload.begin() + 2;
    const auto end = std::find(begin, payload.end(), 0);
    if (end == begin || end == payload.end() || end - begin > 128 ||
        payload.end() - end - 1 != 13)
        return std::nullopt;
    if (!std::all_of(begin, end, [](std::uint8_t byte) {
            return byte >= 0x20 && byte < 0x7f;
        })) return std::nullopt;
    const std::string text(begin, end);
    static const std::string family = "zv902 gl Ver.";
    if (text.compare(0, family.size(), family) != 0 || text.size() == family.size())
        return std::nullopt;
    return text;
}

inline bool stock_version_reply(const DumlFrame& frame) {
    return frame.attributes == 0xc0 && stock_version_text(frame.payload).has_value();
}

} // namespace visor::device
