#pragma once
#include <vector>

namespace visor::companion {
struct DriverObservation {
    bool known = false;
    bool installed = false;
    unsigned problem = 0;
};
// Windows CM problem 1 = not configured; 28 = failed installation.
inline const char* driver_status(const std::vector<DriverObservation>& functions) {
    if (functions.empty()) return "interface_missing";
    bool unknown=false,missing=false,problem=false;
    for (const auto& f:functions) {
        if(!f.known) {unknown=true;continue;}
        missing |= !f.installed || f.problem==1 || f.problem==28;
        problem |= f.problem!=0;
    }
    if(missing)return "driver_missing";
    if(problem)return "driver_problem";
    return unknown ? "unknown" : "driver_ready";
}
}
