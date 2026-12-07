#pragma once
#include <string>

namespace visor::device {
// Composite driver aliases are not physical-device identities. The independent
// parent count must remain exact even when two physical parents share a serial.
inline bool usb_alias_matches_parent(unsigned parent_count,
                                     const std::string& parent_serial,
                                     const std::string& actual,
                                     const std::string& expected) {
    return parent_count == 1 && !parent_serial.empty() && actual == parent_serial &&
        (expected.empty() || actual == expected);
}
// Process-lifetime pin: reconnects cannot choose another serial or clear it.
struct UsbTargetIdentity {
    std::string expected;
    static bool valid(const std::string& serial) {
        return !serial.empty() && serial.size() <= 128 &&
            serial.find_first_not_of("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789._:-") == std::string::npos;
    }
    bool bind(const std::string& serial, const std::string& opened, bool has_opened = false) {
        if (!valid(serial) || (!expected.empty() && expected != serial) ||
            (has_opened && !valid(opened)) ||
            (!opened.empty() && opened != serial)) return false;
        expected = serial;
        return true;
    }
    bool accepts(const std::string& serial) const {
        return expected.empty() || (valid(serial) && serial == expected);
    }
};
}
