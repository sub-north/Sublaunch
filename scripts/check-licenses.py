"""Check source license declarations and list dependency metadata for review."""
import json
from collections import Counter
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]


def run(*args):
    executable = shutil.which(args[0])
    if not executable:
        raise SystemExit(f"Install {args[0]} to run the license check.")
    return subprocess.check_output([executable, *args[1:]], cwd=ROOT, text=True)


def check():
    errors = []
    manifest = json.loads((ROOT / "package.json").read_text(encoding="utf-8"))
    cargo = json.loads(run("cargo", "metadata", "--manifest-path", "src-tauri/Cargo.toml",
                           "--locked", "--format-version", "1"))
    root_id = cargo["resolve"]["root"]
    launcher = next(p for p in cargo["packages"] if p["id"] == root_id)
    if any(p.get("license") != "GPL-3.0-or-later" for p in (manifest, launcher)):
        errors.append("Check the launcher license in both package manifests.")
    if "GNU GENERAL PUBLIC LICENSE" not in (ROOT / "LICENSE").read_text(encoding="utf-8"):
        errors.append("Check the root GPL license text.")

    js = json.loads(run("pnpm", "licenses", "list", "--prod", "--json"))
    if not js:
        errors.append("Empty frontend inventory. Install the locked dependencies first.")
    groups = {
        "Frontend production": [(p["name"], license_id) for license_id, packages in js.items()
                                for p in packages],
        "Rust (all targets and build dependencies)": [(p["name"], p.get("license"))
                                                     for p in cargo["packages"] if p["id"] != root_id],
    }
    for group, packages in groups.items():
        print(f"{group} ({len(packages)})")
        for name, license_id in packages:
            if not license_id or license_id.upper() in {"UNKNOWN", "UNLICENSED", "NONE", "NOASSERTION"} or license_id.upper().startswith("SEE LICENSE"):
                errors.append(f"Review the license file for {name}: {license_id}")
        for license_id, count in Counter(license_id for _, license_id in packages).most_common():
            print(f"  {count:3}  {license_id}")
    for error in errors:
        print(error, file=sys.stderr)
    return bool(errors)


if __name__ == "__main__":
    sys.exit(check())
