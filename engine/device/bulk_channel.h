#pragma once

#include "device/bulk_wire.h"

#include <string>
#include <stdexcept>

namespace visor::device {

// A matched relay response rejected one transport operation. This does not
// authorize replay; only a caller performing a read-only observation may retry.
class TransportOperationRejected : public std::runtime_error {
public:
    using std::runtime_error::runtime_error;
};

struct ChannelResult {
    bool ok = false;
    BulkFrame frame;
    std::string error;
};

class BulkChannel {
public:
    virtual ~BulkChannel() = default;
    virtual ChannelResult exchange(const BulkFrame& request) = 0;
};

}  // namespace visor::device
