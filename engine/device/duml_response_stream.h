#pragma once

#include "device/duml_codec.h"

#include <algorithm>
#include <chrono>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <vector>

namespace visor::device {

// A response may span USB reads or share one read with unrelated traffic.
// Retain only a bounded V1 partial frame; never restart the caller's deadline.
class DumlResponseStream {
public:
    static constexpr std::size_t maximum_frame = 0x3ff;
    static constexpr std::size_t maximum_read = 4096;
    static constexpr std::size_t maximum_exchange_bytes = 2 * 1024 * 1024;

    explicit DumlResponseStream(const DumlCommand& command)
        : expected_{command.destination, command.source, command.sequence, 0,
                    command.command_set, command.command_id, {}} {}

    std::optional<DumlFrame> feed(const std::uint8_t* bytes, std::size_t size) {
        if (failed_) return std::nullopt;
        if ((!bytes && size) || size > maximum_read ||
            size > maximum_exchange_bytes - received_) {
            failed_ = true;
            buffer_.clear();
            return std::nullopt;
        }
        received_ += size;
        if (size) buffer_.insert(buffer_.end(), bytes, bytes + size);
        std::size_t cursor = 0;
        std::optional<DumlFrame> match;
        while (cursor < buffer_.size()) {
            const auto found = std::find(buffer_.begin() + static_cast<std::ptrdiff_t>(cursor),
                                         buffer_.end(), static_cast<std::uint8_t>(0x55));
            if (found == buffer_.end()) { cursor = buffer_.size(); break; }
            const auto start = static_cast<std::size_t>(found - buffer_.begin());
            if (buffer_.size() - start < 4) { cursor = start; break; }
            const auto* frame = buffer_.data() + start;
            const std::size_t length = frame[1] | ((frame[2] & 3) << 8);
            // Validate the header before waiting for the declared body. A bad
            // header must not hide a complete valid frame later in this read.
            if (length < 13 || length > maximum_frame || (frame[2] & 0xfc) != 0x04 ||
                duml_crc8(frame, 3) != frame[3]) {
                cursor = start + 1;
                continue;
            }
            if (buffer_.size() - start < length) { cursor = start; break; }
            if (duml_crc16(frame, length - 2) != static_cast<std::uint16_t>(
                    frame[length - 2] | (frame[length - 1] << 8))) {
                cursor = start + 1;
                continue;
            }
            cursor = start + length;
            if (frame[4] == expected_.source && frame[5] == expected_.destination &&
                static_cast<std::uint16_t>(frame[6] | (frame[7] << 8)) == expected_.sequence &&
                frame[9] == expected_.command_set && frame[10] == expected_.command_id) {
                match = DumlFrame{frame[4], frame[5], expected_.sequence, frame[8],
                    frame[9], frame[10], std::vector<std::uint8_t>(frame + 11, frame + length - 2)};
                break;
            }
        }
        // This decoder belongs to one exchange. Bytes after its matched reply
        // are ambient traffic, not a reply to a future request.
        if (match) { buffer_.clear(); return match; }
        if (cursor) buffer_.erase(buffer_.begin(),
            buffer_.begin() + static_cast<std::ptrdiff_t>(cursor));
        return match;
    }

    bool failed() const { return failed_; }
    std::size_t buffered() const { return buffer_.size(); }

private:
    DumlFrame expected_;
    std::vector<std::uint8_t> buffer_;
    std::size_t received_ = 0;
    bool failed_ = false;
};

inline int duml_remaining_timeout_ms(std::chrono::steady_clock::time_point deadline,
                                     std::chrono::steady_clock::time_point now,
                                     int maximum) {
    if (now >= deadline || maximum <= 0) return 0;
    const auto left = std::chrono::duration_cast<std::chrono::milliseconds>(deadline - now).count();
    return static_cast<int>((std::min<std::int64_t>)(maximum,
        (std::max<std::int64_t>)(1, left)));
}

}  // namespace visor::device
