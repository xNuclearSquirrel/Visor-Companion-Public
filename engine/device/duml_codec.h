#pragma once

#include <cstdint>
#include <string>
#include <vector>

namespace visor::device {

struct DumlDecodeResult {
    bool ok = false;
    std::vector<std::uint8_t> payload;
    std::string error;
};

struct DumlCommand {
    std::uint8_t source = 0x0a;
    std::uint8_t destination = 0;
    std::uint16_t sequence = 0;
    std::uint8_t command_set = 0;
    std::uint8_t command_id = 0;
    std::vector<std::uint8_t> payload;
    std::uint8_t attributes = 0x40;
};

struct DumlFrame {
    std::uint8_t source = 0;
    std::uint8_t destination = 0;
    std::uint16_t sequence = 0;
    std::uint8_t attributes = 0;
    std::uint8_t command_set = 0;
    std::uint8_t command_id = 0;
    std::vector<std::uint8_t> payload;
};

struct DumlCommandDecodeResult {
    bool ok = false;
    DumlCommand command;
    std::string error;
};

std::uint8_t duml_crc8(const std::uint8_t* bytes, std::size_t size, std::uint8_t seed = 0x77);
std::uint16_t duml_crc16(const std::uint8_t* bytes, std::size_t size, std::uint16_t seed = 0x3692);
std::vector<std::uint8_t> encode_duml_command(const DumlCommand& command);
std::vector<DumlFrame> decode_duml_frames(const std::vector<std::uint8_t>& bytes);
DumlCommandDecodeResult decode_duml_command(const std::vector<std::uint8_t>& bytes,
                                            std::uint16_t sequence,
                                            std::uint8_t source,
                                            std::uint8_t destination,
                                            std::uint8_t command_set,
                                            std::uint8_t command_id);
std::vector<std::uint8_t> encode_visor_duml(const std::vector<std::uint8_t>& payload,
                                            std::uint16_t sequence,
                                            std::uint8_t source = 0x0a,
                                            std::uint8_t destination = 0x1e);
DumlDecodeResult decode_visor_duml(const std::vector<std::uint8_t>& bytes,
                                   std::uint16_t sequence,
                                   std::uint8_t source = 0x1e,
                                   std::uint8_t destination = 0x0a);

}  // namespace visor::device
