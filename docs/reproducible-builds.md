# Reproducible Windows builds

## Releases

Check out the matching release tag and use the pinned toolchain below to
reproduce its unsigned EXE. The original 0.2.0 download predates this recipe.
The release EXE and `SHA256SUMS.txt` are the published download assets.

## Requirements

Use Windows x64 with:

- Rust 1.92.0, exact compiler commit recorded in `build-toolchain.json`.
- Visual Studio 2022 C++ tools **14.44.35207** (install side by side through
  Visual Studio Installer's Individual components if necessary).
- Windows SDK **10.0.26100.0**.
- Git; Python 3 for dependency verification and loopback tests.

Install Rust with rustup:

```powershell
rustup toolchain install 1.92.0 --profile minimal --target x86_64-pc-windows-msvc
```

The build fails if the selected MSVC/SDK or Rust compiler does not match the pins.
The exact tool revisions are also checked: cl.exe 19.44.35226.0,
link.exe 14.44.35226.0 and rc.exe 10.0.26100.7175. Microsoft can update the tools
inside an unchanged SDK/toolset directory version, so directory names alone
are insufficient. The reference environment used Visual Studio 17.14.31.

If your installed Visual Studio has a different compiler patch, install the
[fixed-version Microsoft Build Tools](https://learn.microsoft.com/en-us/visualstudio/releases/2022/release-history)
with the explicit setup helper from an elevated PowerShell:

```powershell
./tools/install-build-tools.ps1
```

The helper downloads the Microsoft 17.14.31 bootstrapper, verifies its pinned
SHA-256 and Authenticode signature, and installs the C++ tools and SDK to a new
directory. This is a build-machine prerequisite installation under Microsoft's
licence terms; it is not part of the portable Companion application. It refuses
to overwrite an existing installation path. In subsequent PowerShell sessions,
select it with `$env:VISOR_VS_PATH = 'C:\VisorBuildTools-17.14.31'`.

A newer system SDK can remain installed even after installing older Build Tools.
Use the isolated SDK helper to obtain the exact headers, libraries and resource
compiler from Microsoft's versioned NuGet packages without downgrading that SDK:

```powershell
./tools/install-sdk.ps1
```

It verifies both package SHA-256 hashes and retains the original package licences.
For subsequent shells set `$env:VISOR_SDK_PATH` to the directory printed by the
helper. Normal compilation uses this directory only when explicitly selected.

Use the checked-in Cargo.lock. Do not run cargo update for a release rebuild.
Do not supply Cargo profile/config overrides or substitute compiler/linker tools.

## Build

After cloning and checking out the desired release tag:

```powershell
python tools/verify_dependencies.py
./build.ps1 -Tests
./test-native.ps1
./build.ps1
Get-FileHash ./target/release/visor-companion.exe -Algorithm SHA256
```

The build also writes `target/release/SHA256SUMS.txt`.

Optional packaged-runtime regression (loopback only; sends no USB commands):

```powershell
python tests/runtime_reconnect_probe.py --runtime target/release/visor-companion.exe --evidence target/probe --pause-route alive --join-race
```

The script selects the pinned compiler and SDK, locks Cargo dependencies,
disables incremental compilation, normalizes Rust source/cache paths, enables
deterministic MSVC object/link output, normalizes native source paths and uses a
static C/C++ runtime.
MSVC's `/experimental:deterministic` switch is required by this pinned compiler
to enable `/pathmap`. Together these normalize native source paths, including
anonymous-namespace symbols. `/Brepro` alone does not remove that path dependency.
No fixed checkout location, drive mapping or administrator access is required.
The pinned USB dependency preserves its original source bytes and has a hash
verification script. No private build service, credentials or signing key is
needed to compile the application.

## Release verification

```powershell
./tools/test-reproducible.ps1
```

This builds the committed source in two new checkouts with different directory
names and compares the complete executable hashes. It refuses an uncommitted
source tree. It retains its temporary directories and reports their location.
This is a same-machine reproducibility check; independent machine builds remain
valuable and should use the pinned toolchain. CI performs the same comparison.

Release tags, checksums and CI results identify the source and build used for
each published EXE. Internal CI verification files are separate from release
attachments.

## Code signing

Authenticode signing and timestamping alter the executable. Independent builders
cannot reproduce our private signature. If signing is introduced, publish the
reproducible unsigned EXE and checksum as well as the signed distribution and its
separate checksum. Do not promise that an unsigned rebuild hashes identically to
a signed download.
