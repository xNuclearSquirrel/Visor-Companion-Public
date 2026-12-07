#pragma once

#include <string>
#include <vector>

namespace visor::device {

struct UsbEndpointDescriptorView {
    unsigned address = 0;
    unsigned attributes = 0;
    unsigned maximum_packet = 0;
};

struct UsbInterfaceDescriptorView {
    unsigned configuration = 0;
    unsigned number = 0;
    unsigned alternate = 0;
    unsigned interface_class = 0;
    unsigned subclass = 0;
    unsigned protocol = 0;
    std::string name;
    std::vector<UsbEndpointDescriptorView> endpoints;
};

struct ManagedUsbDescriptor {
    bool valid = false;
    int configuration = -1;
    int interface_number = -1;
    int alternate = -1;
    int endpoint_in = -1;
    int endpoint_out = -1;
    std::string error;
};

// Stock ZV902 usb_bulk_raw declares ff/43/01 and "BULK Interface". Its
// FunctionFS descriptors have relative endpoint numbers: the composite gadget
// assigns actual interface and endpoint addresses. Never infer DUSS from a
// generic vendor class or probe every vendor endpoint to find it.
inline ManagedUsbDescriptor select_managed_usb_descriptor(
    unsigned vendor, unsigned product, unsigned active_configuration,
    const std::vector<UsbInterfaceDescriptorView>& interfaces,
    int required_interface = -1) {
    ManagedUsbDescriptor result;
    const auto reject = [](const char* error) {
        ManagedUsbDescriptor rejected;
        rejected.error = error;
        return rejected;
    };
    if (vendor != 0x2ca3 || product != 0x0020 ||
        active_configuration == 0 || active_configuration > 255 ||
        required_interface < -1 || required_interface > 255 || interfaces.size() > 256)
        return reject("unsupported or incomplete managed USB identity");
    unsigned matches = 0;
    for (const auto& interface : interfaces) {
        if (interface.configuration != active_configuration ||
            interface.interface_class != 0xff || interface.subclass != 0x43 ||
            interface.protocol != 1) continue;
        // Nonzero alternate settings are never selected or changed implicitly.
        if (interface.alternate != 0) continue;
        if (required_interface >= 0 &&
            interface.number != static_cast<unsigned>(required_interface)) continue;
        if (interface.number > 255 || interface.name != "BULK Interface" ||
            interface.endpoints.size() != 2)
            return reject("DUSS USB descriptor does not match the approved function contract");
        int endpoint_in = -1, endpoint_out = -1;
        for (const auto& endpoint : interface.endpoints) {
            if (endpoint.address > 255 || (endpoint.address & 0x70) != 0 ||
                (endpoint.address & 0x0f) == 0 || endpoint.attributes != 2 ||
                (endpoint.maximum_packet != 8 && endpoint.maximum_packet != 16 &&
                 endpoint.maximum_packet != 32 && endpoint.maximum_packet != 64 &&
                 endpoint.maximum_packet != 512 && endpoint.maximum_packet != 1024))
                return reject("DUSS USB endpoints are not a supported bulk pair");
            auto& selected = (endpoint.address & 0x80) ? endpoint_in : endpoint_out;
            if (selected != -1) return reject("DUSS USB endpoint direction is ambiguous");
            selected = static_cast<int>(endpoint.address);
        }
        if (endpoint_in < 0 || endpoint_out < 0)
            return reject("DUSS USB requires one bulk input and one bulk output");
        if (++matches != 1) return reject("multiple DUSS USB functions are ambiguous");
        result = {true, static_cast<int>(active_configuration),
            static_cast<int>(interface.number), 0, endpoint_in, endpoint_out, {}};
    }
    return matches == 1 ? result : reject("approved DUSS USB function was not found");
}

}  // namespace visor::device
