# Static integration

Source is pinned to upstream commit `104b2a29913f216a480b1170ccd24fa31e0237c8`
(official 1.2.6.0 release), matching the existing application's library version.
`PROVENANCE.json` records upstream hashes. Those upstream files are unmodified.

The build compiles usb.c, descriptors.c, error.c and windows.c. The latter is
included by `../../native/usb_static.c` with its DllMain symbol renamed. Its
PROCESS_ATTACH case has no initialization; usb_init performs normal library
initialization. No DLL loader or extracted executable is used.

The native dispatcher closes its USB handle and joins its worker before another
transport generation starts. Library enumeration structures remain process-owned;
the operating system releases process memory at exit. An explicit library cleanup
wrapper is provided but is not called between generations, because the upstream
deinitializer does not reset its global bus pointer.

The driver installer, install.c and registry.c are not linked. Existing kernel
driver requirements have not been changed. Copyright and license notices remain
in the upstream source and accompanying COPYING files.
