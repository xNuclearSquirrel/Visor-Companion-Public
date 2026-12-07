#pragma once

#include <cstddef>
#include <cstdint>
#include <string>
#include <vector>

namespace visor::device {

inline constexpr std::uint32_t kBulkMagic = 0x31424c50;
inline constexpr std::uint8_t kBulkVersion = 1;
inline constexpr std::size_t kBulkHeaderSize = 24;
inline constexpr std::size_t kBulkChunkMaximum = 768;
inline constexpr std::size_t kBulkMessageMaximum = 16 * 1024;

enum class BulkOperation : std::uint8_t {
    Hello = 1,
    RequestChunk = 2,
    ResponseChunk = 3,
    GetResponseChunk = 4,
    EventChunk = 5,
    Error = 255,
};

enum BulkFlag : std::uint16_t { First = 1, Last = 2 };

struct BulkFrame {
    BulkOperation operation = BulkOperation::Hello;
    std::uint16_t flags = 0;
    std::uint32_t request_id = 0;
    std::uint32_t total_length = 0;
    std::uint32_t offset = 0;
    std::uint16_t status = 0;
    std::vector<std::uint8_t> payload;
};

struct FrameDecodeResult {
    bool ok = false;
    BulkFrame frame;
    std::string error;
};

std::vector<std::uint8_t> encode_bulk_frame(const BulkFrame& frame);
FrameDecodeResult decode_bulk_frame(const std::vector<std::uint8_t>& bytes);

}  // namespace visor::device
