import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CARGO = ["cargo", "+1.96.0"]
EXPECTED = {
    "rust": "ambiguous_negative_literals missing_debug_implementations missing_docs redundant_imports redundant_lifetimes trivial_numeric_casts unsafe_code unsafe_op_in_unsafe_fn unused_lifetimes",
    "rustdoc": "bare_urls broken_intra_doc_links missing_crate_level_docs private_intra_doc_links",
    "clippy": "allow_attributes allow_attributes_without_reason as_conversions as_pointer_underscore assertions_on_result_states cargo clone_on_ref_ptr complexity correctness deref_by_slicing disallowed_script_idents empty_drop empty_enum_variants_with_brackets empty_structs_with_brackets float_arithmetic fn_to_numeric_cast_any if_then_some_else_none map_err_ignore pedantic perf redundant_type_annotations renamed_function_params semicolon_outside_block style suspicious too_long_first_doc_paragraph undocumented_unsafe_blocks unnecessary_safety_comment unnecessary_safety_doc unneeded_field_pattern unused_result_ok",
}
ALLOWED = {"clippy::literal_string_with_formatting_args", "clippy::multiple_crate_versions"}
FORBIDDEN = {"rust::unsafe_code"}


def level(cfg):
    return cfg if isinstance(cfg, str) else cfg["level"]


lints = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["lints"]
found = {f"{tool}::{name}": level(cfg) for tool, table in lints.items() for name, cfg in table.items()}
fails = [f"{lint} missing" for tool, names in EXPECTED.items() for lint in (f"{tool}::{n}" for n in names.split()) if lint not in found]
fails += [f"{lint} = {lvl}" for lint, lvl in found.items() if lvl not in {"deny", "forbid"} and not (lvl == "allow" and lint in ALLOWED)]
fails += [f"{lint} = {found[lint]}, expected allow" for lint in ALLOWED if found.get(lint) != "allow"]
fails += [f"{lint} = {found[lint]}, expected forbid" for lint in FORBIDDEN if found.get(lint) != "forbid"]
meta = json.loads(subprocess.run([*CARGO, "metadata", "--no-deps", "--format-version", "1", "--locked"], cwd=ROOT, capture_output=True, text=True, check=True).stdout)
members = [Path(p["manifest_path"]) for p in meta["packages"] if p["id"] in meta["workspace_members"]]
if not members:
    fails.append("cargo metadata lists no workspace members")
for manifest in sorted(members):
    if tomllib.loads(manifest.read_text()).get("lints", {}).get("workspace") is not True:
        fails.append(f"{manifest.relative_to(ROOT)} does not set [lints] workspace = true")
deny = tomllib.loads((ROOT / "deny.toml").read_text())
if deny.get("bans", {}).get("multiple-versions") != "deny":
    fails.append('deny.toml [bans] multiple-versions is not "deny", so allowing clippy::multiple_crate_versions leaves duplicates unchecked')
if any(not s.get("reason") for s in deny.get("bans", {}).get("skip", [])):
    fails.append("a deny.toml [bans] skip has no reason")
if fails:
    sys.exit("FAIL lint table: " + ", ".join(fails))

PROBES = [
    ("build", "pub fn probe() -> u8 {\n    3u8 as u8\n}\n", "trivial numeric cast"),
    ("clippy", "/// Probe.\npub fn probe() -> u8 {\n    3\n}\n", "this function could have a `#[must_use]` attribute"),
    ("doc", "/// See https://example.com\n#[must_use]\npub fn probe() -> u8 {\n    3\n}\n", "this URL is not a hyperlink"),
]

env = {k: v for k, v in os.environ.items() if not (k.startswith("CARGO_") and k != "CARGO_HOME") and k not in {"RUSTFLAGS", "RUSTDOCFLAGS"}}
with tempfile.TemporaryDirectory() as tmp:
    work = Path(tmp) / "ws"
    shutil.copytree(ROOT, work, ignore=shutil.ignore_patterns("target", ".git"))
    env["CARGO_TARGET_DIR"] = str(Path(tmp) / "target")
    manifest = work / "Cargo.toml"
    lib = work / "crates" / "fbx-core" / "src" / "lib.rs"
    deny, clean = manifest.read_text(), lib.read_text()
    warn = re.sub(r'"(deny|forbid)"', '"warn"', deny)

    def run(cmd):
        return subprocess.run([*CARGO, cmd, "-p", "fbx-core", "--locked", "--color", "never"], cwd=work, env=env, capture_output=True, text=True)

    for cmd, _, _ in PROBES:
        r = run(cmd)
        if r.returncode != 0:
            sys.exit(f"FAIL clean tree: cargo {cmd} exit {r.returncode}\n{r.stderr}")
    for cmd, probe, message in PROBES:
        lib.write_text(clean + "\n" + probe)
        manifest.write_text(warn)
        r = run(cmd)
        if r.returncode != 0 or f"warning: {message}" not in r.stderr:
            sys.exit(f"FAIL control: with the levels at warn, a plain cargo {cmd} must pass and warn: {message} (exit {r.returncode}); something outside Cargo.toml sets lint levels\n{r.stderr}")
        manifest.write_text(deny)
        r = run(cmd)
        if r.returncode == 0 or f"error: {message}" not in r.stderr:
            sys.exit(f"FAIL planted lint did not stop a plain cargo {cmd} (exit {r.returncode}): expected error: {message}\n{r.stderr}")
        print(f"cargo {cmd} with no flags: warn levels exit 0, Cargo.toml levels exit {r.returncode}, error: {message}")
print("PASS the lint table is pinned at deny, and a planted lint stops a plain build, clippy and doc run only because of Cargo.toml")
