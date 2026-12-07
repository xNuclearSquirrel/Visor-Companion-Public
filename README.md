# Visor Companion for Windows

Portable Windows application connecting compatible goggles to [Visor](https://visor.technology).
The interface, network relay and USB transport run in one executable. It does not
extract or launch an embedded runtime executable and does not deploy a USB DLL.
Windows system libraries and a compatible installed USB driver are still required.

This repository currently contains the Windows application.

## Build and test

Requirements: Windows x64, pinned Visual Studio 2022 C++ tools and Windows SDK,
and Rust 1.92.0 MSVC x64 installed through rustup. Python 3 is
needed for the dependency integrity check and optional loopback tests.

```powershell
python tools/verify_dependencies.py
./build.ps1 -Tests
./test-native.ps1
./build.ps1
```

Output: `target/release/visor-companion.exe`. Build scripts use the static C/C++
runtime. Dependencies are locked in `Cargo.lock`; USB source is pinned and
vendored with its original notices. Builds are unsigned unless signed separately.

## Downloads

Download the EXE and checksum from [GitHub Releases](https://github.com/xNuclearSquirrel/Visor-Companion-Public/releases).
Companion runs as one process. Transfers use bounded memory and temporary storage;
downloaded device packages are not executed on the PC. Local diagnostic logs are
bounded and omit credentials and command payloads.

## Licensing

Project source is provided under [GPL-3.0](LICENSE). Third-party source retains
its own licences: see `vendor/libusb-win32` and `vendor/nlohmann`. Rust dependency
licences are specified by their respective packages. Branding and service access
are separate from the source-code licence.

## Reproducible releases

See [the build instructions](docs/reproducible-builds.md) for compiler pins and
checksum verification, and [the validation record](docs/reproducibility-validation.md)
for the independently verified release hash.
