#pragma once

#include <string>

namespace visor::device {

struct UsbPresenceResult {
    bool present = false;
    std::string serial;
    std::string error;
};

// -1 selects by the approved DUSS descriptor contract, never by vendor class alone.
UsbPresenceResult probe_usb_device(unsigned vendor_id = 0x2ca3,
                                   unsigned product_id = 0x0020,
                                   int interface_number = -1);

}  // namespace visor::device
