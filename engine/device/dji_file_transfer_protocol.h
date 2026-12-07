#pragma once

#include "device/duml_codec.h"

#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <string>
#include <utility>
#include <variant>
#include <vector>

namespace visor::device {

struct DjiLogicFrame {
    std::uint16_t machine = 0;
    std::uint16_t peer_host = 0;
    std::uint16_t service_host = 0;
    std::uint16_t reserved = 0;
    std::uint16_t sequence = 0;
    std::uint16_t attributes = 0;
    std::uint32_t message_id = 0;
    std::vector<std::uint8_t> payload;
};

using DjiInboundFrame = std::variant<DumlFrame, DjiLogicFrame>;

class DjiInboundDecoder {
public:
    std::vector<DjiInboundFrame> feed(const std::uint8_t* bytes, std::size_t size);
    void reset();
    std::uint64_t malformed() const { return malformed_; }

private:
    std::vector<std::uint8_t> buffer_;
    std::uint64_t malformed_ = 0;
};

struct DjiLostListAck {
    bool ok = false;
    std::uint32_t high_water = 0;
    std::vector<std::pair<std::uint32_t, std::uint32_t>> missing_ranges;
    std::string error;
};

DjiLostListAck parse_dji_lost_list_ack(const std::vector<std::uint8_t>& payload,
                                       std::uint32_t final_fragment);
std::uint16_t dji_wire_host_id(std::uint8_t compact_host);

// Stock Blackbox can send back one fixed status JSON via file-transfer op 8.
// These parsers accept only the bounded mode observed in the available
// firmware library. The USB dispatcher verifies MD5 before ACKing completion.
bool dji_stock_status_path(const std::string& path);
bool dji_core_evidence_path(const std::string& path);
bool dji_stock_file_request(const DjiInboundFrame& frame,
                            std::uint8_t source, std::uint8_t destination);
std::optional<DumlFrame> dji_stock_embedded_request(
    const DjiInboundFrame& frame, std::uint8_t source,
    std::uint8_t destination);
bool dji_stock_file_reply(const DjiInboundFrame& frame,
                          std::uint8_t source, std::uint8_t destination);
std::uint16_t dji_file_sequence(const DjiInboundFrame& frame);
const std::vector<std::uint8_t>& dji_file_payload(const DjiInboundFrame& frame);

struct DjiStockSendBegin {
    bool ok = false;
    std::uint32_t size = 0;
    std::string error;
};
DjiStockSendBegin parse_dji_stock_send_begin(
    const std::vector<std::uint8_t>& payload, const std::string& basename);

struct DjiStockSendFragment {
    bool ok = false;
    std::uint32_t index = 0;
    std::vector<std::uint8_t> bytes;
    std::string error;
};
DjiStockSendFragment parse_dji_stock_send_fragment(
    const std::vector<std::uint8_t>& payload, std::uint32_t total_size,
    std::uint16_t pack_size);
bool parse_dji_stock_send_checksum(const std::vector<std::uint8_t>& payload,
                                   std::array<std::uint8_t, 16>& digest);

}  // namespace visor::device
