#pragma once

#include "device/duml_codec.h"

#include <chrono>
#include <cstdint>
#include <string>
#include <vector>

namespace visor::device {

enum class DumlWriteState {
    NotAttempted,
    Complete,
    Partial,
    Failed,
    AmbiguousDisconnect,
};

enum class DumlReplyState {
    NotRequested,
    Matched,
    Rejected,
    TimedOut,
    Malformed,
};

struct DumlDispatchResult {
    bool accepted = false;
    DumlWriteState write = DumlWriteState::NotAttempted;
    DumlReplyState reply = DumlReplyState::NotRequested;
    bool disconnected = false;
    std::uint64_t generation_before = 0;
    std::uint64_t generation_after = 0;
    std::vector<std::uint8_t> response;
    std::string error;
};

struct DumlTransportSnapshot {
    bool started = false;
    bool connected = false;
    bool device_present = false;
    bool interface_busy = false;
    int interface_number = -1;
    int endpoint_in = -1;
    int endpoint_out = -1;
    std::uint64_t generation = 0;
    std::uint64_t reconnects = 0;
    std::uint64_t logs_received = 0;
    std::uint64_t logs_dropped = 0;
    std::uint64_t malformed_frames = 0;
    std::string error;
};

// Submit one fixed DUML command. The dispatcher writes it at most once.
DumlDispatchResult dispatch_duml_command(
    const DumlCommand& command,
    bool disconnect_expected,
    std::chrono::milliseconds timeout = std::chrono::seconds(3));

DumlTransportSnapshot duml_transport_snapshot();

// Pops one completed pushed Visor log. Returns false on timeout/shutdown.
bool wait_for_pushed_duml_log(
    std::string& output,
    std::chrono::milliseconds timeout = std::chrono::milliseconds(500));

}  // namespace visor::device
