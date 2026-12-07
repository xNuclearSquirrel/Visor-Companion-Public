#include "device/duml_codec.h"

#include <algorithm>
#include <stdexcept>

namespace visor::device {

std::uint8_t duml_crc8(const std::uint8_t* bytes, std::size_t size, std::uint8_t seed) {
    auto value = seed;
    for (std::size_t index = 0; index < size; ++index) {
        value ^= bytes[index];
        for (int bit = 0; bit < 8; ++bit) value = static_cast<std::uint8_t>((value & 1) ? ((value >> 1) ^ 0x8c) : value >> 1);
    }
    return value;
}

std::uint16_t duml_crc16(const std::uint8_t* bytes, std::size_t size, std::uint16_t seed) {
    auto value = seed;
    for (std::size_t index = 0; index < size; ++index) {
        value ^= bytes[index];
        for (int bit = 0; bit < 8; ++bit) value = static_cast<std::uint16_t>((value & 1) ? ((value >> 1) ^ 0x8408) : value >> 1);
    }
    return value;
}

std::vector<std::uint8_t> encode_visor_duml(const std::vector<std::uint8_t>& payload,
                                            std::uint16_t sequence,
                                            std::uint8_t source,
                                            std::uint8_t destination) {
    return encode_duml_command({source, destination, sequence, 0x3f, 0x7f, payload});
}

std::vector<std::uint8_t> encode_duml_command(const DumlCommand& command) {
    const std::size_t length = 13 + command.payload.size();
    if (length > 0x3ff) throw std::invalid_argument("DUML frame exceeds V1 length");
    std::vector<std::uint8_t> frame(length, 0);
    frame[0] = 0x55;
    frame[1] = static_cast<std::uint8_t>(length);
    frame[2] = static_cast<std::uint8_t>(((length >> 8) & 0x03) | 0x04);
    frame[3] = duml_crc8(frame.data(), 3);
    frame[4] = command.source;
    frame[5] = command.destination;
    frame[6] = static_cast<std::uint8_t>(command.sequence);
    frame[7] = static_cast<std::uint8_t>(command.sequence >> 8);
    frame[8] = command.attributes;
    frame[9] = command.command_set;
    frame[10] = command.command_id;
    std::copy(command.payload.begin(), command.payload.end(), frame.begin() + 11);
    const auto crc = duml_crc16(frame.data(), frame.size() - 2);
    frame[frame.size() - 2] = static_cast<std::uint8_t>(crc);
    frame[frame.size() - 1] = static_cast<std::uint8_t>(crc >> 8);
    return frame;
}

std::vector<DumlFrame> decode_duml_frames(const std::vector<std::uint8_t>& bytes) {
    std::vector<DumlFrame> frames;
    std::size_t offset = 0;
    while (offset + 13 <= bytes.size()) {
        const auto found = std::find(bytes.begin() + static_cast<std::ptrdiff_t>(offset),
                                     bytes.end(), static_cast<std::uint8_t>(0x55));
        if (found == bytes.end()) break;
        const auto start = static_cast<std::size_t>(found - bytes.begin());
        if (start + 13 > bytes.size()) break;
        const std::size_t length = bytes[start + 1] | ((bytes[start + 2] & 3) << 8);
        if (length < 13 || start + length > bytes.size()) {
            offset = start + 1;
            continue;
        }
        const auto* frame = bytes.data() + start;
        if (duml_crc8(frame, 3) != frame[3] ||
            duml_crc16(frame, length - 2) !=
                static_cast<std::uint16_t>(frame[length - 2] |
                                           (frame[length - 1] << 8))) {
            offset = start + 1;
            continue;
        }
        frames.push_back({frame[4], frame[5],
            static_cast<std::uint16_t>(frame[6] | (frame[7] << 8)), frame[8],
            frame[9], frame[10],
            std::vector<std::uint8_t>(frame + 11, frame + length - 2)});
        offset = start + length;
    }
    return frames;
}

DumlCommandDecodeResult decode_duml_command(const std::vector<std::uint8_t>& bytes,
                                            std::uint16_t sequence,
                                            std::uint8_t source,
                                            std::uint8_t destination,
                                            std::uint8_t command_set,
                                            std::uint8_t command_id) {
    for (const auto& frame : decode_duml_frames(bytes)) {
        if (frame.source != source || frame.destination != destination ||
            frame.sequence != sequence || frame.command_set != command_set ||
            frame.command_id != command_id) continue;
        return {true, {frame.source, frame.destination, frame.sequence,
            frame.command_set, frame.command_id, frame.payload, frame.attributes}, {}};
    }
    return {false, {}, "matching DUML response not found"};
}

DumlDecodeResult decode_visor_duml(const std::vector<std::uint8_t>& bytes,
                                   std::uint16_t sequence,
                                   std::uint8_t source,
                                   std::uint8_t destination) {
    const auto decoded = decode_duml_command(bytes, sequence, source, destination, 0x3f, 0x7f);
    return decoded.ok ? DumlDecodeResult{true, std::move(decoded.command.payload), {}}
                      : DumlDecodeResult{false, {}, decoded.error};
}

}  // namespace visor::device
