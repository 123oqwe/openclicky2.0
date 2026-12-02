#!/usr/bin/env bash
# Make the crate and the bundle disagree about the version, whatever it is.
#
# The case used to name the literal version in the break, so bumping the release
# broke the case instead of the case proving the check works. This reads the
# version the crate declares and writes a different one into the bundle.
set -eu

crate_version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)"
[ -n "$crate_version" ] || { echo "no version in Cargo.toml"; exit 1; }

python3 - "$crate_version" <<'PY'
import json, sys, pathlib
path = pathlib.Path("apps/desktop/tauri.conf.json")
config = json.loads(path.read_text(encoding="utf-8"))
config["version"] = sys.argv[1] + ".0"
path.write_text(json.dumps(config, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
print(f"bundle version set to {config['version']}, crate says {sys.argv[1]}")
PY
