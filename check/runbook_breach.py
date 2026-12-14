import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RUNBOOK = ROOT / "docs" / "pilot-runbook.md"
NAME = "the_archive_breach_clear_runs_as_written_with_closed_stdin_and_clock_evidence"
BREACH = "### A recorded archive breach"
MARKER = "Clear a local archive breach marker before R13"
RESUME = "**R13. Resume the rails"
STDIN = re.compile(r"(?<!<)<(?![<&])")


def section(text, start, stop):
    at = text.index(start)
    end = text.index(stop, at + len(start))
    return text[at:end]


def lines(text):
    return re.sub(r"\\\n\s*", " ", text).splitlines()


def compose_commands(text):
    return [line.strip() for line in lines(text)
            if re.search(r"\bdocker compose\b.*\b(?:exec|run)\b", line)]


def unquoted(text):
    text = re.sub(r"'[^']*'", "''", text)
    return re.sub(r'"[^"]*"', '""', text)


def main():
    text = RUNBOOK.read_text()
    breach = section(text, BREACH, "### The database backup disk is filling")
    marker = section(text, MARKER, RESUME)
    problems = []
    if "sudo -i" not in breach:
        problems.append(f"{RUNBOOK.name} does not say to run the archive breach procedure from a root shell (`sudo -i`); `/opt/fbx/host.env` is root-only")
    if ". /opt/fbx/host.env" not in breach:
        problems.append(f"{RUNBOOK.name} does not load /opt/fbx/host.env in the archive breach section")
    if "sudo -E docker compose" in breach:
        problems.append(f"{RUNBOOK.name} mixes `sudo -E docker compose` with the settings loaded in a root shell, which loses them")
    if "chronyc tracking" not in breach:
        problems.append(f"{RUNBOOK.name} does not prove the clock now with `chronyc tracking`")
    if "journalctl -u chrony" not in breach:
        problems.append(f"{RUNBOOK.name} does not keep the chrony journal for the time of the delete marker")
    for where, region in (("the archive breach section", breach), ("the marker step before R13", marker)):
        for command in compose_commands(region):
            if not STDIN.search(unquoted(command)):
                problems.append(f"{RUNBOOK.name}'s {where} runs a compose exec or run without closed stdin, so a script over stdin skips every later step: {command}")
    if problems:
        print(f"FAIL S.1 {NAME}: {'; '.join(problems)}")
        sys.exit(1)
    print(f"PASS S.1 {NAME}: the archive breach procedure runs from a root shell that loads /opt/fbx/host.env, every compose exec and run closes stdin, and the clock evidence is `chronyc tracking` plus the chrony journal for the marker's day")


if __name__ == "__main__":
    main()
