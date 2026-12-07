#pragma once
#include "device/usb_target_identity.h"
#include <mutex>

namespace visor::device {
// One passive process-lifetime pin shared by stock DUSS and dedicated WinUSB.
// Opening/closing either transport never clears identity.expected.
struct SharedUsbTargetState {
    std::mutex mutex;
    UsbTargetIdentity identity;
    std::string opened_serial;
    bool opened = false;             // Existing DUSS worker observation.
    int opened_interface = -1;
};
inline SharedUsbTargetState& shared_usb_target_state() {
    static SharedUsbTargetState state;
    return state;
}
inline bool bind_shared_usb_target(const std::string& serial) {
    auto& state = shared_usb_target_state();
    std::lock_guard lock(state.mutex);
    return state.identity.bind(serial, state.opened_serial, state.opened);
}
}
