#include "usb_diagnostics.h"
#include <cassert>
#include <string>
int main(){
    using visor::companion::driver_status;
    assert(std::string(driver_status({}))=="interface_missing");
    assert(std::string(driver_status({{true,false,28}}))=="driver_missing");
    assert(std::string(driver_status({{true,true,10}}))=="driver_problem");
    assert(std::string(driver_status({{false,false,0}}))=="unknown");
    assert(std::string(driver_status({{true,true,0}}))=="driver_ready");
    assert(std::string(driver_status({{true,true,0},{true,false,28}}))=="driver_missing");
    assert(std::string(driver_status({{true,true,0},{false,false,0}}))=="unknown");
}
