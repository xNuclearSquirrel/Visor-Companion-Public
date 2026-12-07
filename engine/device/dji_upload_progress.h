#pragma once
#include <algorithm>
#include <cstddef>
#include <cstdint>
namespace visor::device {
inline std::size_t dji_upload_sender_window(std::uint16_t receiver_window) {
    // Stock acknowledges about every 100 ms. A 32-packet cap limits USB to
    // ~0.3 MiB/s. Keep at most 250 KiB in flight and honor smaller receivers.
    return (std::min<std::size_t>)(256, receiver_window);
}
inline std::uint64_t acknowledged_fragment_bytes(std::uint32_t fragment,
    std::uint16_t pack_size,std::uint64_t total) {
    const auto offset=static_cast<std::uint64_t>(fragment)*pack_size;
    return !pack_size||offset>=total ? 0 : (std::min<std::uint64_t>)(pack_size,total-offset);
}

// Cumulative ACKs describe all preceding fragments, but only outstanding sent
// fragments need work. Scanning [0, high_water] on every ACK makes a large-file
// transfer quadratic and repeatedly erases entries that no longer exist.
template<class Inflight, class Missing, class Acknowledge>
std::size_t acknowledge_upload_window(Inflight& inflight,
    std::uint32_t high_water, const Missing& missing, Acknowledge acknowledge) {
    std::size_t visited = 0;
    auto it = inflight.begin();
    while (it != inflight.end() && it->first <= high_water) {
        ++visited;
        if (missing.find(it->first) != missing.end()) { ++it; continue; }
        const auto fragment = it->first;
        it = inflight.erase(it);
        acknowledge(fragment);
    }
    return visited;
}
}
