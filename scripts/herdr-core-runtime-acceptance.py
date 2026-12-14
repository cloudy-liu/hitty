"""Test the reviewed hc distribution and public lifecycle with a private core.

Run from a checkout after building the ordinary workspace tests. No installed
hc or user core is used. The output directory retains logs and source metadata.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import platform
import re
import shutil
import subprocess
import tarfile
import tempfile
import urllib.request
import uuid
import zipfile


VERSION = "0.1.21"
DIGESTS = {
    "windows-x86_64": "a8984634c35b58ba82d0aec078d5a5e6004da01d5a25b3daf822ab5e31c7312b",
    "linux-x86_64": "78424755c10a40dde38a0bdb55c20ac19706e9ae05ed68fc2acf1fcff0d941c1",
    "macos-aarch64": "1ab38dd9270f63a8f794d6d60e8702eb0d1c85a72bda85d735e5eea43f05ffed",
    "macos-x86_64": "e377e1d342cddce0346da5b2f3c281b9701e4731c00024c7c5028265e77a217f",
}
REPO = Path(__file__).resolve().parents[1]


def extract(archive, destination):
    def output(name):
        relative = PurePosixPath(name)
        if relative.is_absolute() or ".." in relative.parts or ":" in name or "\\" in name:
            raise ValueError(f"Unsafe release entry: {name}")
        path = destination.joinpath(*relative.parts)
        path.parent.mkdir(parents=True, exist_ok=True)
        return path

    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as entries:
            for entry in entries.infolist():
                if not entry.is_dir():
                    output(entry.filename).write_bytes(entries.read(entry))
    else:
        with tarfile.open(archive) as entries:
            for entry in entries:
                if entry.isdir():
                    continue
                if not entry.isfile():
                    raise ValueError(f"Non-file release entry: {entry.name}")
                path = output(entry.name)
                with entries.extractfile(entry) as source, path.open("wb") as target:
                    shutil.copyfileobj(source, target)
                path.chmod(0o755 if entry.mode & 0o111 else 0o644)


def rust_string(value):
    value = str(value)
    hashes = "#"
    while '"' + hashes in value:
        hashes += "#"
    return "r" + hashes + '"' + value + '"' + hashes


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--target", help="Cargo target triple, when CI uses a target directory")
    parser.add_argument("--archive", type=Path, help="Use a local copy; its reviewed hash is still required")
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=False)
    evidence = args.output.resolve()
    system = {"Windows": "windows", "Linux": "linux", "Darwin": "macos"}[platform.system()]
    arch = {"AMD64": "x86_64", "x86_64": "x86_64", "arm64": "aarch64", "aarch64": "aarch64"}[platform.machine()]
    release = f"{system}-{arch}"
    digest = DIGESTS[release]
    suffix = ".zip" if system == "windows" else ".tar.gz"
    url = f"https://releases.herdr.dev/core/{VERSION}/herdr-core-{release}{suffix}"
    # macOS CI's default temporary directory can already be too long for a
    # Unix socket. hc adds the session, holder suffix and holder ID. Keep the
    # runtime private and short; the caller's full evidence path is unchanged.
    owned = Path(tempfile.mkdtemp(prefix="hitty-hc-contract-")) if system == "windows" else Path(
        tempfile.mkdtemp(prefix="hc-", dir="/tmp"))
    (owned / ".hitty-test-owned").write_text("private runtime acceptance\n", encoding="utf-8")
    temporary = owned / "tmp"
    endpoints = owned / "run"
    temporary.mkdir(mode=0o700)
    endpoints.mkdir(mode=0o700)
    core_config = owned / "core-config" / "herdr-core"
    core_config.mkdir(parents=True)
    # Keep sender notes enabled: the peer fixture verifies their source address.
    # Only shorten the held-draft interval needed by the screen-block regression.
    (core_config / "config.toml").write_text("draft_wait = 10\n", encoding="utf-8")
    archive = owned / ("release" + suffix)
    if args.archive:
        shutil.copyfile(args.archive, archive)
    else:
        request = urllib.request.Request(url, headers={"User-Agent": "hitty-runtime-acceptance/1"})
        with urllib.request.urlopen(request, timeout=90) as source, archive.open("wb") as target:
            shutil.copyfileobj(source, target)
    actual = hashlib.sha256(archive.read_bytes()).hexdigest()
    if actual != digest:
        raise ValueError(f"Release checksum mismatch: {release}")
    runtime = owned / "runtime"
    runtime.mkdir()
    extract(archive, runtime)
    program = runtime / ("herdr-core.exe" if system == "windows" else "herdr-core")
    if system == "macos":
        program = runtime / "Herdr Core.app/Contents/MacOS/herdr-core"
    session = "hitty-ci-" + uuid.uuid4().hex[:16]
    shim = owned / ("hc-isolated.exe" if system == "windows" else "hc-isolated")
    source = owned / "hc-isolated.rs"
    constants = "\n".join(f"const {name}: &str = {rust_string(value)};" for name, value in (
        ("PROGRAM", program), ("SESSION", session),
        ("CONFIG", owned / "core-config"), ("STATE", owned / "core-state"),
        ("TEMPORARY", temporary), ("ENDPOINTS", endpoints)))
    source.write_text(constants + "\n" + """
fn main() {
    let mut command = std::process::Command::new(PROGRAM);
    command.args(std::env::args_os().skip(1))
        .env("HC_SESSION", SESSION).env_remove("HC_SOCKET")
        .env("XDG_CONFIG_HOME", CONFIG).env("XDG_STATE_HOME", STATE)
        .env("TMPDIR", TEMPORARY).env("XDG_RUNTIME_DIR", ENDPOINTS);
    if std::env::args().nth(1).as_deref() == Some("connect") {
        command.env_remove("HC_TERMINAL_ID");
    }
    #[cfg(windows)] {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    match command.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => { eprintln!("isolated hc: {error}"); std::process::exit(1); }
    }
}
""", encoding="utf-8")
    flags = {"creationflags": subprocess.CREATE_NO_WINDOW} if os.name == "nt" else {}
    subprocess.run(["rustc", "--edition=2024", str(source), "-o", str(shim)], check=True, **flags)
    env = {key: value for key, value in os.environ.items()
           if key != "HITTY" and not key.startswith("HITTY_") and key not in ("HC_SESSION", "HC_SOCKET", "HC_TERMINAL_ID")}
    env.update(HITTY_TEST_HC_ARCHIVE=str(archive), HITTY_TEST_ISOLATED_HC_BIN=str(shim),
               HITTY_HC_BIN=str(shim), CARGO_INCREMENTAL="0")
    env.update(TMPDIR=str(temporary), XDG_RUNTIME_DIR=str(endpoints))
    if os.name == "nt":
        git = shutil.which("git")
        if git:
            git_usr_bin = Path(git).resolve().parent.parent / "usr/bin"
            if git_usr_bin.is_dir():
                env["PATH"] = str(git_usr_bin) + os.pathsep + env.get("PATH", "")
    target = ["--target", args.target] if args.target else []
    checks = [
        ("official-distribution", 8, ["-p", "hitty-core", "--test", "hc_runtime", *target,
                                   "--", "--include-ignored", "--test-threads=1", "--nocapture"]),
        ("real-core-protocol", 1, ["-p", "hitty-core", "--lib", *target,
                                "daemon::hc::tests::real_core_roundtrip_when_installed", "--", "--exact", "--test-threads=1", "--nocapture"]),
        ("real-core-lifecycle", 5 if system == "windows" else 1, ["-p", "hitty-server", "--test", "herdr_engine", *target, "real_hc_", "--",
                                 "--skip", "real_hc_starts_cmder_with_isolated_history", "--test-threads=1", "--nocapture"]),
    ]
    cli_cases = {
        "real-core-collaboration": ("ask_reaches", ["ask_reaches_the_agent_on_the_right_and_returns_its_answer"]),
        "real-core-status": ("core_status_without_hooks", ["core_status_without_hooks"]),
        "real-core-split-prompt": ("prompt_reaches", ["prompt_reaches_the_agent_cleanly_and_settles_from_done"]),
        "real-core-screen-permission": ("screen_only_permission", [
            "screen_only_permission_cancels_a_queued_ask",
            "screen_only_permission_preserves_completed_delivery",
        ]),
    }
    checks.extend((name, len(cases), ["-p", "hitty-cli", "--test", "cli_e2e", *target])
                  for name, (_, cases) in cli_cases.items())
    report = {"version": VERSION, "platform": release, "sha256": actual, "session": session,
              "owned_runtime": str(owned), "temporary": str(temporary), "endpoints": str(endpoints),
              "scope": "private core, official distribution, lifecycle and controlled Agent collaboration; GUI/Cmder/genuine providers tested separately",
              "result": "failed", "checks": []}
    try:
        for name, minimum_passes, options in checks:
            command = ["cargo", "test", "--locked", *options]
            check_env = env.copy()
            if name in cli_cases:
                # The CLI harness routes its own adapter through this outer shim,
                # keeping its daemon and terminals on the same private core that
                # this script stops. It uses controlled Agent events, not providers.
                case, _ = cli_cases[name]
                check_env.update(HITTY_CLI_E2E_HC=str(shim), HITTY_TEST_FILTER=case)
            print(name, flush=True)
            with (evidence / (name + ".log")).open("wb") as log:
                result = subprocess.run(command, cwd=REPO, env=check_env, stdout=log, stderr=subprocess.STDOUT,
                                        timeout=900, **flags)
            output = (evidence / (name + ".log")).read_text(encoding="utf-8", errors="replace")
            counts = re.findall(r"test result: ok\. (\d+) passed; 0 failed; 0 ignored;", output)
            passed = sum(map(int, counts))
            if name in cli_cases:
                # cli_e2e uses harness=false. Each expected case must finish.
                completed = set(re.findall(r"^test (\w+) \.\.\. ok$", output, re.MULTILINE))
                passed = len(completed.intersection(cli_cases[name][1]))
            report["checks"].append({"name": name, "command": command,
                                     "exit_code": result.returncode, "passed": passed})
            if result.returncode:
                raise RuntimeError(f"{name} failed; see {evidence / (name + '.log')}")
            if passed < minimum_passes or re.search(r"skipping|acceptance not run", output, re.IGNORECASE):
                raise RuntimeError(f"{name} did not execute its required real checks; see {evidence / (name + '.log')}")
        report["result"] = "passed"
    except Exception as error:
        report["error"] = str(error)
        raise
    finally:
        try:
            with (evidence / "private-core-stop.log").open("wb") as log:
                stopped = subprocess.run([str(shim), "server", "stop", "--json"], env=env,
                                         stdout=log, stderr=subprocess.STDOUT, timeout=30, **flags)
            report["core_stop_exit_code"] = stopped.returncode
        except Exception as error:
            report["core_stop_error"] = str(error)
        if report.get("core_stop_exit_code") != 0:
            report["result"] = "failed"
        (evidence / "result.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    if report.get("core_stop_exit_code") != 0:
        raise RuntimeError(f"Private core cleanup failed; see {evidence}")
    print(json.dumps(report), flush=True)


if __name__ == "__main__":
    main()
