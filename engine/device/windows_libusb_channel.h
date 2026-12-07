#pragma once

#include "device/bulk_channel.h"

#include <memory>
#include <string>

namespace visor::device {

struct ChannelOpenResult {
    std::unique_ptr<BulkChannel> channel;
    std::string error;
};

// Pin before any stock/managed transfer. Immutable until process exit; close
// or USB reconnect does not clear it. USB serial is transport identity, not
// a replacement for the server's independently validated device identity.
bool pin_windows_usb_target(const std::string& expected_serial);

// interface_number=-1 discovers the unique approved DUSS function from its
// active descriptors. A nonnegative value remains an explicit restriction.
// Per-exchange deadline. A large RPC response (plugin inventory, controls) is
// delivered in several bulk chunks that the client must fetch while draining
// the goggles' ambient DUML bus traffic, which can take a few seconds; 3s was
// too tight and made those reads time out. A present device still answers
// small requests immediately -- this only bounds the slow/absent case.
ChannelOpenResult open_windows_libusb_channel(unsigned vendor_id = 0x2ca3,
                                              unsigned product_id = 0x0020,
                                              int interface_number = -1,
                                              int timeout_ms = 12000,
                                              const std::string& expected_serial = {});

}  // namespace visor::device
