/* Static integration of the pinned, unmodified upstream implementation.
 * No driver installer or registry-writing install.c code is linked.
 * The application calls teardown only after all transport threads have stopped.
 */
#define DllMain visor_unused_dll_entry
#include "../vendor/libusb-win32/src/windows.c"
void visor_usb_library_cleanup(void) { _usb_deinit(); }
