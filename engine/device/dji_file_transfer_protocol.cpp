#include "device/dji_file_transfer_protocol.h"

#include <algorithm>
#include <array>
#include <limits>
#include <string_view>

namespace visor::device {
namespace {

constexpr std::array<std::uint8_t, 4> kLogicMagic{0x21, 0x12, 0xad, 0xde};

std::uint16_t read16(const std::uint8_t* bytes) {
    return static_cast<std::uint16_t>(bytes[0] | (bytes[1] << 8));
}

std::uint32_t read32(const std::uint8_t* bytes) {
    return static_cast<std::uint32_t>(bytes[0]) |
        (static_cast<std::uint32_t>(bytes[1]) << 8) |
        (static_cast<std::uint32_t>(bytes[2]) << 16) |
        (static_cast<std::uint32_t>(bytes[3]) << 24);
}

bool magic_at(const std::vector<std::uint8_t>& bytes, std::size_t offset) {
    return offset + kLogicMagic.size() <= bytes.size() &&
        std::equal(kLogicMagic.begin(), kLogicMagic.end(), bytes.begin() + offset);
}

std::size_t retained_marker_prefix(const std::vector<std::uint8_t>& bytes,
                                   std::size_t offset) {
    const auto remaining = bytes.size() - offset;
    std::size_t keep = remaining > 0 && bytes.back() == 0x55 ? 1 : 0;
    for (std::size_t length = 1; length < kLogicMagic.size() && length <= remaining;
         ++length) {
        if (std::equal(kLogicMagic.begin(), kLogicMagic.begin() + length,
                       bytes.end() - static_cast<std::ptrdiff_t>(length)))
            keep = (std::max)(keep, length);
    }
    return keep;
}

}  // namespace

std::vector<DjiInboundFrame> DjiInboundDecoder::feed(const std::uint8_t* bytes,
                                                     std::size_t size) {
    if (bytes && size) buffer_.insert(buffer_.end(), bytes, bytes + size);
    std::vector<DjiInboundFrame> frames;
    std::size_t offset = 0;
    while (offset < buffer_.size()) {
        auto duml = std::find(buffer_.begin() + static_cast<std::ptrdiff_t>(offset),
                              buffer_.end(), static_cast<std::uint8_t>(0x55));
        std::size_t duml_start = duml == buffer_.end()
            ? buffer_.size() : static_cast<std::size_t>(duml - buffer_.begin());
        std::size_t logic_start = buffer_.size();
        for (std::size_t index = offset; index + kLogicMagic.size() <= buffer_.size(); ++index) {
            if (magic_at(buffer_, index)) {
                logic_start = index;
                break;
            }
        }
        const auto start = (std::min)(duml_start, logic_start);
        if (start == buffer_.size()) {
            const auto keep = retained_marker_prefix(buffer_, offset);
            malformed_ += buffer_.size() - offset - keep;
            if (keep)
                buffer_.erase(buffer_.begin(), buffer_.end() - static_cast<std::ptrdiff_t>(keep));
            else
                buffer_.clear();
            return frames;
        }
        malformed_ += start - offset;
        if (start == logic_start) {
            if (buffer_.size() - start < 24) break;
            const auto payload_size = read32(buffer_.data() + start + 20);
            if (payload_size > 1024 * 1024) {
                ++malformed_;
                offset = start + 1;
                continue;
            }
            const auto length = static_cast<std::size_t>(24) + payload_size;
            if (buffer_.size() - start < length) break;
            DjiLogicFrame frame;
            frame.machine = read16(buffer_.data() + start + 4);
            frame.peer_host = read16(buffer_.data() + start + 6);
            frame.service_host = read16(buffer_.data() + start + 8);
            frame.reserved = read16(buffer_.data() + start + 10);
            frame.sequence = read16(buffer_.data() + start + 12);
            frame.attributes = read16(buffer_.data() + start + 14);
            frame.message_id = read32(buffer_.data() + start + 16);
            frame.payload.assign(buffer_.begin() + static_cast<std::ptrdiff_t>(start + 24),
                                 buffer_.begin() + static_cast<std::ptrdiff_t>(start + length));
            frames.emplace_back(std::move(frame));
            offset = start + length;
            continue;
        }
        if (buffer_.size() - start < 4) break;
        const std::size_t length = buffer_[start + 1] | ((buffer_[start + 2] & 3) << 8);
        if (length < 13 || duml_crc8(buffer_.data() + start, 3) != buffer_[start + 3]) {
            ++malformed_;
            offset = start + 1;
            continue;
        }
        if (buffer_.size() - start < length) break;
        const auto* raw = buffer_.data() + start;
        if (duml_crc16(raw, length - 2) != read16(raw + length - 2)) {
            ++malformed_;
            offset = start + 1;
            continue;
        }
        DumlFrame frame;
        frame.source = raw[4];
        frame.destination = raw[5];
        frame.sequence = read16(raw + 6);
        frame.attributes = raw[8];
        frame.command_set = raw[9];
        frame.command_id = raw[10];
        frame.payload.assign(raw + 11, raw + length - 2);
        frames.emplace_back(std::move(frame));
        offset = start + length;
    }
    if (offset) buffer_.erase(buffer_.begin(), buffer_.begin() + static_cast<std::ptrdiff_t>(offset));
    return frames;
}

void DjiInboundDecoder::reset() {
    buffer_.clear();
    malformed_ = 0;
}

DjiLostListAck parse_dji_lost_list_ack(const std::vector<std::uint8_t>& payload,
                                       std::uint32_t final_fragment) {
    DjiLostListAck result;
    if (payload.size() < 5 || (payload.size() - 5) % 8 != 0) {
        result.error = "Invalid DJI lost-list ACK length.";
        return result;
    }
    if (payload[0] != 0) {
        result.error = "DJI receiver rejected a data fragment.";
        return result;
    }
    result.high_water = read32(payload.data() + 1);
    if (result.high_water > final_fragment) {
        result.error = "DJI receiver ACK exceeded the final fragment.";
        return result;
    }
    for (std::size_t offset = 5; offset < payload.size(); offset += 8) {
        const auto start = read32(payload.data() + offset);
        const auto count = read32(payload.data() + offset + 4);
        if (count == 0 || start > result.high_water ||
            count - 1 > result.high_water - start) {
            result.error = "DJI receiver returned an invalid missing range.";
            result.missing_ranges.clear();
            return result;
        }
        result.missing_ranges.emplace_back(start, count);
    }
    result.ok = true;
    return result;
}

std::uint16_t dji_wire_host_id(std::uint8_t compact_host) {
    return static_cast<std::uint16_t>(((compact_host & 0x1f) << 8) |
                                      (compact_host >> 5));
}

bool dji_stock_status_path(const std::string& path) {
    constexpr std::string_view root = "/blackbox/export_tmp/";
    if (path.compare(0, root.size(), root) != 0) return false;
    const std::string_view name(path.data() + root.size(), path.size() - root.size());
    const auto matches = [&](std::string_view prefix, std::size_t digits,
                             std::string_view suffix) {
        if (name.size() != prefix.size() + digits + suffix.size() ||
            name.substr(0, prefix.size()) != prefix ||
            name.substr(name.size() - suffix.size()) != suffix) return false;
        return std::all_of(name.begin() + static_cast<std::ptrdiff_t>(prefix.size()),
                           name.begin() + static_cast<std::ptrdiff_t>(prefix.size() + digits),
                           [](char digit) {
                               return (digit >= '0' && digit <= '9') ||
                                   (digit >= 'a' && digit <= 'f');
                           });
    };
    return matches("visor-removal-", 64, ".json") ||
           matches("visor-bootstrap-", 32, ".json");
}

bool dji_core_evidence_path(const std::string& path) {
    return path == "/data/export/exported/visor_evidence.json";
}

bool dji_stock_file_request(const DjiInboundFrame& frame,
                            std::uint8_t source, std::uint8_t destination) {
    if (const auto* logic = std::get_if<DjiLogicFrame>(&frame))
        return logic->peer_host == dji_wire_host_id(destination) &&
            logic->service_host == dji_wire_host_id(source) &&
            (logic->attributes & 0x80) == 0 && logic->message_id == 0x2a;
    const auto& duml = std::get<DumlFrame>(frame);
    return duml.source == destination && duml.destination == source &&
        (duml.attributes & 0x80) == 0 && duml.command_set == 0 &&
        duml.command_id == 0x2a;
}

std::optional<DumlFrame> dji_stock_embedded_request(
    const DjiInboundFrame& frame, std::uint8_t source,
    std::uint8_t destination) {
    const auto* logic = std::get_if<DjiLogicFrame>(&frame);
    if (!logic || logic->peer_host != dji_wire_host_id(source) ||
        logic->service_host != dji_wire_host_id(destination) ||
        (logic->attributes & 0x80) != 0 || logic->message_id != 0x2a)
        return std::nullopt;
    // Stock Blackbox wraps an outgoing DUML request in the PC -> Blackbox
    // logic route. Require one complete, CRC-checked inner frame with the
    // device -> PC direction before treating it as a file request.
    const auto& bytes = logic->payload;
    if (bytes.size() < 13 || bytes[0] != 0x55 ||
        static_cast<std::size_t>(bytes[1] | ((bytes[2] & 3) << 8)) != bytes.size())
        return std::nullopt;
    const auto decoded = decode_duml_frames(bytes);
    if (decoded.size() != 1 || decoded[0].source != destination ||
        decoded[0].destination != source ||
        (decoded[0].attributes & 0x80) != 0 ||
        decoded[0].command_set != 0 || decoded[0].command_id != 0x2a)
        return std::nullopt;
    return decoded[0];
}

bool dji_stock_file_reply(const DjiInboundFrame& frame,
                          std::uint8_t source, std::uint8_t destination) {
    if (const auto* logic = std::get_if<DjiLogicFrame>(&frame))
        return logic->peer_host == dji_wire_host_id(source) &&
            logic->service_host == dji_wire_host_id(destination) &&
            (logic->attributes & 0x80) != 0 && logic->message_id == 0x2a;
    const auto& duml = std::get<DumlFrame>(frame);
    return duml.source == destination && duml.destination == source &&
        (duml.attributes & 0x80) != 0 && duml.command_set == 0 &&
        duml.command_id == 0x2a;
}

std::uint16_t dji_file_sequence(const DjiInboundFrame& frame) {
    if (const auto* logic = std::get_if<DjiLogicFrame>(&frame)) return logic->sequence;
    return std::get<DumlFrame>(frame).sequence;
}

const std::vector<std::uint8_t>& dji_file_payload(const DjiInboundFrame& frame) {
    if (const auto* logic = std::get_if<DjiLogicFrame>(&frame)) return logic->payload;
    return std::get<DumlFrame>(frame).payload;
}

DjiStockSendBegin parse_dji_stock_send_begin(
    const std::vector<std::uint8_t>& payload, const std::string& basename) {
    DjiStockSendBegin result;
    if (payload.size() < 9 || payload[0] != 1) {
        result.error = "Invalid stock file-send begin request.";
        return result;
    }
    result.size = read32(payload.data() + 1);
    const auto name_size = payload[5];
    if (result.size == 0 || result.size > 16 * 1024 ||
        name_size != basename.size() || payload.size() != 6 + name_size + 3 ||
        !std::equal(basename.begin(), basename.end(), payload.begin() + 6) ||
        payload[6 + name_size] != 0 || payload[7 + name_size] != 1 ||
        payload[8 + name_size] != 1) {
        result.error = "Stock sender requested an unexpected file or mode.";
        return result;
    }
    result.ok = true;
    return result;
}

DjiStockSendFragment parse_dji_stock_send_fragment(
    const std::vector<std::uint8_t>& payload, std::uint32_t total_size,
    std::uint16_t pack_size) {
    DjiStockSendFragment result;
    if (payload.size() < 6 || payload[0] != 4 || total_size == 0 ||
        total_size > 16 * 1024 || pack_size == 0 || pack_size > 980) {
        result.error = "Invalid stock file-send fragment.";
        return result;
    }
    result.index = read32(payload.data() + 1);
    const auto count = (total_size + pack_size - 1) / pack_size;
    if (result.index >= count) {
        result.error = "Stock sender exceeded the file fragment count.";
        return result;
    }
    const auto offset = result.index * pack_size;
    const auto exact_size = (std::min)(static_cast<std::uint32_t>(pack_size),
                                        total_size - offset);
    if (payload.size() != 5 + exact_size) {
        result.error = "Stock sender changed the fragment length.";
        return result;
    }
    result.bytes.assign(payload.begin() + 5, payload.end());
    result.ok = true;
    return result;
}

bool parse_dji_stock_send_checksum(const std::vector<std::uint8_t>& payload,
                                   std::array<std::uint8_t, 16>& digest) {
    if (payload.size() != 17 || payload[0] != 3) return false;
    std::copy(payload.begin() + 1, payload.end(), digest.begin());
    return true;
}

}  // namespace visor::device
