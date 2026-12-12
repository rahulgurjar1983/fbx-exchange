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

WILDCARD_DENY = "#![cfg_attr(not(test), deny(clippy::wildcard_enum_match_arm))]"
WILDCARD_HOSTS = ["crates/fbx-core/src/lib.rs", "crates/fbx-journal/src/lib.rs", "crates/fbx-server/src/lib.rs"]
WILDCARD_CRATES = ["fbx-core", "fbx-journal", "fbx-server"]
WILDCARD_MACROS = {("crates/fbx-core/src/types.rs", "newtype")}
RESTRICTION = re.compile(r"clippy\s*::\s*restriction")
CFG = re.compile(r"^\s*#\s*!?\s*\[\s*cfg\s*\(")
MOD = re.compile(r"^\s*(pub(\([^)]*\))?\s+)?mod\s")
MACRO = re.compile(r"macro_rules!\s*(\w+)?")
PATH_ATTR = re.compile(r"#\s*!?\s*\[\s*path\b")
INCLUDE = re.compile(r"\binclude!\s*\(")
RUSTFMT_SKIP = re.compile(r"rustfmt\s*::\s*skip")
WILDCARD_MAP = {"fbx-core": "crates/fbx-core/src/lib.rs", "fbx-journal": "crates/fbx-journal/src/lib.rs", "fbx-server": "crates/fbx-server/src/lib.rs"}
WILDCARD_EXAMPLES = {("fbx-core", "seal_speed"), ("fbx-server", "outcome_commit"), ("fbx-server", "snapshot_speed")}

if not WILDCARD_HOSTS:
    fails.append("WILDCARD_HOSTS is empty, so no file is checked for the wildcard lint")
if WILDCARD_CRATES != list(WILDCARD_MAP) or WILDCARD_HOSTS != list(WILDCARD_MAP.values()):
    fails.append(f"rule 11, the crates and hosts are not exactly {WILDCARD_MAP}: crates {WILDCARD_CRATES}, hosts {WILDCARD_HOSTS}")
packages = {p["name"]: p for p in meta["packages"] if p["id"] in meta["workspace_members"]}
for crate in WILDCARD_MAP:
    if crate not in packages:
        fails.append(f"{crate}: rule 10, cargo metadata lists no such workspace package")
        continue
    for target in packages[crate]["targets"]:
        kinds = target["kind"]
        if not (set(kinds) <= {"lib", "test"} or (kinds == ["example"] and (crate, target["name"]) in WILDCARD_EXAMPLES)):
            fails.append(f"{crate}: rule 10, a {'/'.join(kinds)} target {target['name']} at {target['src_path']} that the wildcard lint does not cover")
scanned = set()
for crate in WILDCARD_CRATES:
    base = ROOT / "crates" / crate
    for extra in ["build.rs", "src/main.rs", "src/bin"]:
        if (base / extra).exists():
            fails.append(f"crates/{crate}/{extra}: rule 8, a build script or bin the wildcard lint does not cover")
    for path in sorted((base / "src").rglob("*.rs")):
        rel = path.relative_to(ROOT).as_posix()
        scanned.add(rel)
        lines = path.read_text().split("\n")
        denies = 0
        for n, line in enumerate(lines, 1):
            s = line.strip()
            where = f"{rel}:{n}"
            if "wildcard_enum_match_arm" in line:
                if rel in WILDCARD_HOSTS and s == WILDCARD_DENY:
                    denies += 1
                else:
                    fails.append(f"{where}: rule 1, names wildcard_enum_match_arm outside its one deny line: {s}")
            if RESTRICTION.search(line):
                fails.append(f"{where}: rule 3, names clippy::restriction: {s}")
            if "cfg_attr" in line and s != WILDCARD_DENY:
                fails.append(f"{where}: rule 4, a cfg_attr that is not the deny line: {s}")
            if not s.startswith("//") and CFG.match(line) and not (s == "#[cfg(test)]" and MOD.match(lines[n] if n < len(lines) else "")):
                fails.append(f"{where}: rule 5, a #[cfg] that is not #[cfg(test)] above a mod: {s}")
            for m in MACRO.finditer(line):
                if (rel, m.group(1)) not in WILDCARD_MACROS:
                    fails.append(f"{where}: rule 6, a macro_rules! not on the allow-list: {s}")
            if PATH_ATTR.search(line):
                fails.append(f"{where}: rule 7, a #[path] attribute: {s}")
            if INCLUDE.search(line):
                fails.append(f"{where}: rule 7, an include!: {s}")
            if RUSTFMT_SKIP.search(line):
                fails.append(f"{where}: rule 9, a rustfmt::skip, which lets an attribute share a line: {s}")
        if rel in WILDCARD_HOSTS and denies != 1:
            fails.append(f"{rel}: rule 2, a host holds its deny line {denies} times, not once")
fails += [f"{h}: rule 2, a host that is not a .rs file under the src of {', '.join(WILDCARD_CRATES)}" for h in WILDCARD_HOSTS if h not in scanned]
if fails:
    sys.exit("FAIL wildcard scan:\n  " + "\n  ".join(fails))
print(f"wildcard scan: no file names wildcard_enum_match_arm but its one deny line in each of {len(WILDCARD_HOSTS)} hosts, and nothing hides an arm from it")

PROBES = [
    ("build", "pub fn probe() -> u8 {\n    3u8 as u8\n}\n", "trivial numeric cast"),
    ("clippy", "/// Probe.\npub fn probe() -> u8 {\n    3\n}\n", "this function could have a `#[must_use]` attribute"),
    ("doc", "/// See https://example.com\n#[must_use]\npub fn probe() -> u8 {\n    3\n}\n", "this URL is not a hyperlink"),
]

WILDCARD_PROBE = """//! A probe: a wildcard arm the lint must catch.

/// Three variants.
#[derive(Debug, Clone, Copy)]
#[expect(dead_code, reason = "a probe no caller uses")]
pub(crate) enum Probe {
    /// One.
    A,
    /// Two.
    B,
    /// Three.
    C,
}

/// Matches one variant and a wildcard.
#[must_use]
#[expect(dead_code, reason = "a probe no caller uses")]
pub(crate) fn probe(p: Probe) -> u8 {
    match p {
        Probe::A => 1,
        _ => 2,
    }
}
"""
WILDCARD_ERROR = "error: wildcard match will also match any future added variants"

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
    lib.write_text(clean)

    def wildcard(file, source, child):
        text = file.read_text()
        made = child is not None and not child.parent.exists()
        file.write_text(source)
        if child is not None:
            child.parent.mkdir(exist_ok=True)
            child.write_text(WILDCARD_PROBE)
        r = subprocess.run([*CARGO, "clippy", "-p", file.relative_to(work).parts[1], "--lib", "--locked", "--color", "never", "--", "-D", "warnings"], cwd=work, env=env, capture_output=True, text=True)
        file.write_text(text)
        if child is not None:
            child.unlink()
            if made:
                child.parent.rmdir()
        return r

    for host in WILDCARD_HOSTS:
        file = work / host
        crate = host.split("/")[1]
        text = file.read_text()
        child = file.parent / "wildcard_probe.rs" if file.name == "lib.rs" else file.parent / file.stem / "wildcard_probe.rs"
        child_rel = child.relative_to(work).as_posix()
        if child.exists() or text.count(WILDCARD_DENY + "\n") != 1:
            sys.exit(f"FAIL wildcard probe: {child_rel} exists, or {host} does not hold its deny line once")
        lines = text.split("\n")
        top = 0
        while top < len(lines) and lines[top].lstrip().startswith(("#![", "//!")):
            top += 1
        planted = "\n".join([*lines[:top], "mod wildcard_probe;", *lines[top:]])
        r = wildcard(file, planted, child)
        errors = [line for line in r.stderr.splitlines() if line.startswith("error") and not line.startswith("error: could not compile")]
        if r.returncode == 0 or errors != [WILDCARD_ERROR] or f"--> {child_rel}:" not in r.stderr:
            sys.exit(f"FAIL wildcard probe bare: a planted wildcard arm under {host} must fail clippy with the wildcard lint as its one error (exit {r.returncode}, errors {errors})\n{r.stderr}")
        c = wildcard(file, planted.replace(WILDCARD_DENY + "\n", "", 1), child)
        if c.returncode != 0:
            sys.exit(f"FAIL wildcard probe control: with the deny line of {host} removed, the planted arm must pass clippy (exit {c.returncode}); something else denies the wildcard lint\n{c.stderr}")
        k = wildcard(file, text, None)
        if k.returncode != 0:
            sys.exit(f"FAIL wildcard probe clean: with no probe, clippy -p {crate} must pass (exit {k.returncode})\n{k.stderr}")
        print(f"wildcard {host}: planted arm exit {r.returncode} with its one error at {child_rel}, deny line removed exit 0, no probe exit 0")
print(f"PASS the lint table is pinned at deny, a planted lint stops a plain build, clippy and doc run only because of Cargo.toml, and a planted wildcard arm stops clippy in each of the {len(WILDCARD_HOSTS)} wildcard hosts")
