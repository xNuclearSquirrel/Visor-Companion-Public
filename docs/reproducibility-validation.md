# Windows 0.2.1 validation

Unit, integration, native and clean-build comparison checks passed for the
binary below. Current checks are available in [GitHub Actions](https://github.com/xNuclearSquirrel/Visor-Companion-Public/actions/workflows/windows.yml).
The 85 unit and 78 integration executions include some shared test cases.

The GitHub-built EXE and an independent local build matched byte for byte:

- Size: 2,790,400 bytes
- SHA-256: `150a0b0b1c1f4679b539ad08c01be3df8ce96bd50ebdb9f71ba001b9881cd8c1`

A packaged-runtime connection regression also passed locally. The preceding
0.2.0 application passed lab installation, removal and reboot tests; a full
hardware cycle was not repeated for the exact 0.2.1 binary.

The EXE is unsigned. No antivirus scan result is claimed for this hash.
Follow [the build instructions](reproducible-builds.md) and check out the matching
release tag when reproducing a published binary.
