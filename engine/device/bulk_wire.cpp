#include "device/bulk_wire.h"

#include <stdexcept>

namespace visor::device {
namespace {
void append16(std::vector<std::uint8_t>& out, std::uint16_t value) {
    out.push_back(static_cast<std::uint8_t>(value));
    out.push_back(static_cast<std::uint8_t>(value >> 8));
}
void append32(std::vector<std::uint8_t>& out, std::uint32_t value) {
    append16(out, static_cast<std::uint16_t>(value));
    append16(out, static_cast<std::uint16_t>(value >> 16));
}
std::uint16_t read16(const std::vector<std::uint8_t>& data, std::size_t offset) {
    return static_cast<std::uint16_t>(data[offset] | (data[offset + 1] << 8));
}
std::uint32_t read32(const std::vector<std::uint8_t>& data, std::size_t offset) {
    return read16(data, offset) | (static_cast<std::uint32_t>(read16(data, offset + 2)) << 16);
}
}

std::vector<std::uint8_t> encode_bulk_frame(const BulkFrame& frame) {
    if (frame.payload.size() > kBulkChunkMaximum) throw std::invalid_argument("bulk payload exceeds maximum");
    std::vector<std::uint8_t> encoded;
    encoded.reserve(kBulkHeaderSize + frame.payload.size());
    append32(encoded, kBulkMagic);
    encoded.push_back(kBulkVersion);
    encoded.push_back(static_cast<std::uint8_t>(frame.operation));
    append16(encoded, frame.flags);
    append32(encoded, frame.request_id);
    append32(encoded, frame.total_length);
    append32(encoded, frame.offset);
    append16(encoded, static_cast<std::uint16_t>(frame.payload.size()));
    append16(encoded, frame.status);
    encoded.insert(encoded.end(), frame.payload.begin(), frame.payload.end());
    return encoded;
}

FrameDecodeResult decode_bulk_frame(const std::vector<std::uint8_t>& bytes) {
    if (bytes.size() < kBulkHeaderSize) return {false, {}, "short bulk frame"};
    if (read32(bytes, 0) != kBulkMagic || bytes[4] != kBulkVersion) {
        return {false, {}, "unsupported bulk frame"};
    }
    const auto chunk_length = read16(bytes, 20);
    if (bytes.size() != kBulkHeaderSize + chunk_length || chunk_length > kBulkChunkMaximum) {
        return {false, {}, "bulk frame length mismatch"};
    }
    BulkFrame frame;
    frame.operation = static_cast<BulkOperation>(bytes[5]);
    frame.flags = read16(bytes, 6);
    frame.request_id = read32(bytes, 8);
    frame.total_length = read32(bytes, 12);
    frame.offset = read32(bytes, 16);
    frame.status = read16(bytes, 22);
    frame.payload.assign(bytes.begin() + static_cast<std::ptrdiff_t>(kBulkHeaderSize), bytes.end());
    return {true, std::move(frame), {}};
}

}  // namespace visor::device
