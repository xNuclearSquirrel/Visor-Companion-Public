"""Verify pinned libusb-win32 files against the checked-in manifest."""
import hashlib
import json
from pathlib import Path

root = Path(__file__).resolve().parents[1] / "vendor/libusb-win32"
manifest = json.loads((root / "PROVENANCE.json").read_text())
for item in manifest["files"]:
    path = (root / item["path"]).resolve()
    assert path.is_relative_to(root.resolve()), "Invalid dependency path"
    actual = hashlib.sha256(path.read_bytes()).hexdigest()
    assert actual == item["sha256"], "Dependency hash mismatch: " + item["path"]
print("Verified", len(manifest["files"]), "pinned USB dependency files")
