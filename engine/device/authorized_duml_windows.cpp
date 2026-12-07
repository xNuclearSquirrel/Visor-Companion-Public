#include "device/authorized_duml.h"

#include "device/duml_dispatcher.h"

namespace visor::device {

AuthorizedDumlResult send_authorized_duml(const AuthorizedDumlOperation& operation,
                                          std::chrono::milliseconds timeout) {
    if (operation.destination == 0 || operation.payload.size() > 64 ||
        timeout <= std::chrono::milliseconds(0) || timeout > std::chrono::seconds(10))
        return {false, false, {}, "Authorized request is out of bounds."};

    const auto dispatched = dispatch_duml_command(
        {0x0a, operation.destination, 0, operation.command_set,
         operation.command_id, operation.payload},
        operation.disconnect_expected, timeout);
    const bool sent = dispatched.write == DumlWriteState::Complete ||
        dispatched.write == DumlWriteState::AmbiguousDisconnect;
    const bool acknowledged = dispatched.reply == DumlReplyState::Matched;
    if (acknowledged && !dispatched.response.empty() && dispatched.response.front() != 0)
        return {sent, true, dispatched.response,
                "The device rejected the authorized request."};
    if (operation.disconnect_expected && sent)
        return {true, acknowledged, dispatched.response, {}};
    if (!sent)
        return {false, acknowledged, dispatched.response,
                dispatched.error.empty() ? "The authorized request could not be sent."
                                         : dispatched.error};
    if (!acknowledged)
        return {true, false, {}, dispatched.error.empty()
            ? "The authorized request timed out." : dispatched.error};
    return {true, true, dispatched.response, {}};
}

}  // namespace visor::device
