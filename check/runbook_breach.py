import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RUNBOOK = ROOT / "docs" / "pilot-runbook.md"
NAME = "the_archive_breach_clear_runs_as_written_with_closed_stdin_and_clock_evidence"
BREACH = "### A recorded archive breach"
MARKER = "Clear a local archive breach marker before R13"
RESUME = "**R13. Resume the rails"
STDIN = re.compile(r"<\s*/dev/null\b")
SUDO_COMPOSE = re.compile(r"\bsudo\b[^\n]*\bdocker compose\b")
WINDOW = "from the segment's last-record time to the walk's time"
OLD_WINDOW = "day before and the day of"
AWS_CLI_IMAGE = "public.ecr.aws/aws-cli/aws-cli"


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
    flat = re.sub(r"\s+", " ", breach)
    problems = []
    if "sudo -i" not in breach:
        problems.append(f"{RUNBOOK.name} does not say to run the archive breach procedure from a root shell (`sudo -i`); `/opt/fbx/host.env` is root-only")
    if ". /opt/fbx/host.env" not in breach:
        problems.append(f"{RUNBOOK.name} does not load /opt/fbx/host.env in the archive breach section")
    if SUDO_COMPOSE.search(breach):
        problems.append(f"{RUNBOOK.name} prefixes a compose command with sudo in the archive breach section, which drops the settings loaded in the root shell")
    if "instance role" not in breach:
        problems.append(f"{RUNBOOK.name} does not say the pilot host's instance role supplies the AWS credentials for the evidence step")
    if "chronyc tracking" not in breach:
        problems.append(f"{RUNBOOK.name} does not prove the clock now with `chronyc tracking`")
    if "journalctl -u chrony" not in breach:
        problems.append(f"{RUNBOOK.name} does not keep the chrony journal for the time of the delete marker")
    if not any("<start>" in line and "<end>" in line
               for line in lines(breach) if "journalctl -u chrony" in line):
        problems.append(f"{RUNBOOK.name} runs the chrony journal with literal dates; use <start> and <end> like the section's other placeholders")
    if "slew" not in breach:
        problems.append(f"{RUNBOOK.name} does not say that chrony also corrects by slewing, so a step-free journal does not prove the offset at the marker's instant")
    if OLD_WINDOW in flat:
        problems.append(f"{RUNBOOK.name} runs the chrony journal over only the day before and the day of the marker, but the clock mattered when the segment was written; start the window at the segment's last-record time")
    if WINDOW not in flat:
        problems.append(f"{RUNBOOK.name} does not run the chrony journal from the segment's last-record time to the walk ({WINDOW})")
    if not any("list-object-versions" in line and AWS_CLI_IMAGE in line
               for line in lines(breach)):
        problems.append(f"{RUNBOOK.name} lists the key's versions with a host `aws` command; the host's package lists do not install it, so run it from the {AWS_CLI_IMAGE} container its own scripts use")
    for where, region in (("the archive breach section", breach), ("the marker step before R13", marker)):
        for command in compose_commands(region):
            if not STDIN.search(unquoted(command)):
                problems.append(f"{RUNBOOK.name}'s {where} runs a compose exec or run without closed stdin, so a script over stdin skips every later step: {command}")
    if problems:
        print(f"FAIL S.1 {NAME}: {'; '.join(problems)}")
        sys.exit(1)
    print(f"PASS S.1 {NAME}: the archive breach procedure runs from a root shell that loads /opt/fbx/host.env, lists versions through the host's AWS CLI container with its instance role, never prefixes compose with sudo, every compose exec and run closes stdin, and the clock evidence is `chronyc tracking` plus the chrony journal from the segment's last-record time to the walk with the slewing limit stated")


if __name__ == "__main__":
    main()
