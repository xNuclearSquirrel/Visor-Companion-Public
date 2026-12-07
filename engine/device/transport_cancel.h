#pragma once
#include <atomic>
namespace visor::device {
inline std::atomic<bool> transport_cancel_flag{false};
inline bool transport_cancelled(){return transport_cancel_flag.load();}
}
