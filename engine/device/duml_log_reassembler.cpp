#include "device/duml_log_reassembler.h"

#include "device/bulk_wire.h"

namespace visor::device {

void DumlLogReassembler::expire(std::chrono::steady_clock::time_point now) {
    for (auto it = partials_.begin(); it != partials_.end();) {
        if (now - it->second.updated > std::chrono::seconds(2)) {
            ++rejected_;
            it = partials_.erase(it);
        } else {
            ++it;
        }
    }
}

std::optional<std::string> DumlLogReassembler::accept(
    const DumlFrame& frame, std::chrono::steady_clock::time_point now) {
    if (frame.source != 0x1e || frame.destination != 0x0a ||
        frame.command_set != 0x3f || frame.command_id != 0x7e)
        return std::nullopt;

    expire(now);
    const auto decoded = decode_bulk_frame(frame.payload);
    if (!decoded.ok || decoded.frame.operation != BulkOperation::EventChunk ||
        decoded.frame.status != 0 || decoded.frame.total_length == 0 ||
        decoded.frame.total_length > kBulkMessageMaximum) {
        ++rejected_;
        return std::nullopt;
    }
    const auto& event = decoded.frame;
    if ((event.flags & First) != 0) {
        if (event.offset != 0) {
            ++rejected_;
            return std::nullopt;
        }
        if (partials_.size() >= 4 && partials_.find(event.request_id) == partials_.end()) {
            ++rejected_;
            return std::nullopt;
        }
        partials_[event.request_id] = {event.total_length, {}, now};
        partials_[event.request_id].bytes.reserve(event.total_length);
    }
    const auto found = partials_.find(event.request_id);
    if (found == partials_.end() || found->second.total != event.total_length ||
        event.offset != found->second.bytes.size() ||
        found->second.bytes.size() + event.payload.size() > found->second.total) {
        ++rejected_;
        partials_.erase(event.request_id);
        return std::nullopt;
    }
    found->second.bytes.append(reinterpret_cast<const char*>(event.payload.data()),
                               event.payload.size());
    found->second.updated = now;
    if ((event.flags & Last) == 0) return std::nullopt;
    if (found->second.bytes.size() != found->second.total) {
        ++rejected_;
        partials_.erase(found);
        return std::nullopt;
    }
    auto complete = std::move(found->second.bytes);
    partials_.erase(found);
    return complete;
}

void DumlLogReassembler::reset() { partials_.clear(); }

}  // namespace visor::device
