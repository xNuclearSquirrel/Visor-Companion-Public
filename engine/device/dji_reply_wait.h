#pragma once

namespace visor::device {
// A deadline is a maximum wait, not a minimum collection period. Process every
// frame from the current USB read, then return as soon as a usable reply exists.
template<class Clock, class Time, class Read, class Ready>
bool wait_for_dji_reply(Clock now, Time deadline, Read read, Ready ready) {
    while (now() < deadline) {
        if (!read()) return false;
        if (ready()) return true;
    }
    return true;
}
} // namespace visor::device
