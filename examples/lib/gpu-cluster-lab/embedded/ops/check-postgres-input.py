#!/usr/bin/env python3
"""Check the PostgreSQL input path in a fresh, disposable Compose project.

On the images `./demo up` built, it proves that a transaction writing two
tables reaches the UI queries as one change, during the initial load and
afterwards; that commits made while the runtime is stopped or killed are not
lost; that the replication slot survives restarts and a scenario reset; and
that a runtime whose slot was dropped refuses to continue, instead of starting
again without the history it missed.
"""
import argparse
import json
import os
import re
from pathlib import Path
import subprocess
import time
from urllib.error import HTTPError, URLError
from urllib.request import urlopen
from uuid import UUID, uuid4

ROOT = Path(__file__).resolve().parents[1]
INSTANCE = "/api/v1/instances/gpu-demo"
# A managed slot is named for its graph, its source and its use.
SLOT = re.compile(r"drasi_[0-9a-f]{10}_[0-9a-f]{13}_[0-9a-f]{32}")
# The name a check transaction gives the GPU; the number is also its background load.
MARK = "input-tx-"
POSITION_LOST = "source position is no longer available"


def source_project():
    """The Compose project of `./demo up`, whose images are checked."""
    checksum = subprocess.check_output(["cksum"], input=str(ROOT.parent).encode()).split()[0].decode()
    return f"gpu-cluster-lab-{checksum}{os.environ.get('GPU_LAB_PROJECT_SUFFIX', '')}"


def compose_files(*last):
    """The launcher's Compose files for an isolated run, then `last`."""
    overlay = os.environ.get("GPU_LAB_COMPOSE_OVERLAY")
    # As in the launcher, a relative overlay path is taken from the caller's directory.
    files = ["compose.yaml", *([str(Path(overlay).resolve())] if overlay else []),
             "ops/acceptance.compose.yaml", *last]
    return [argument for file in files for argument in ("-f", file)]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--browser-script", type=Path)
    args = parser.parse_args()
    source = source_project()
    project = f"{source}-input-{uuid4().hex[:12]}"
    evidence = ROOT / ".build" / project
    evidence.mkdir(parents=True)
    env = os.environ.copy()
    for service, key in [("control", "CONTROL"), ("drasi", "RUNTIME")]:
        env[f"GPU_LAB_TEST_{key}_IMAGE"] = subprocess.check_output(
            ["docker", "image", "inspect", f"{source}-{service}", "--format", "{{.Id}}"],
            text=True).strip()
    compose = ["docker", "compose", "--project-name", project, "--env-file", ".env",
               *compose_files("ops/postgres-input.compose.yaml")]
    writer = None
    latest = {}

    def run(command, *, data=None, timeout=180):
        result = subprocess.run(command, cwd=ROOT, env=env, input=data, capture_output=True,
                                text=True, timeout=timeout)
        if result.returncode:
            raise RuntimeError(f"{command[:6]}: {result.stderr[-8000:]}")
        return result.stdout.strip()

    def sql(statement, **variables):
        command = [*compose, "exec", "-T", "postgres", "psql", "-X", "-qAt",
                   "-v", "ON_ERROR_STOP=1", "-U", "gpu_owner", "-d", "gpu_demo"]
        for key, value in variables.items():
            command.extend(["-v", f"{key}={value}"])
        return run(command, data=statement)

    def url(service, port):
        address = run([*compose, "port", service, str(port)])
        assert address.startswith("127.0.0.1:"), address
        return "http://" + address

    def fetch(base, path):
        """The status of a GET and its body: JSON, or the text of a body that is not."""
        try:
            with urlopen(base + path, timeout=10) as response:
                status, text = response.status, response.read().decode()
        except HTTPError as error:
            status, text = error.code, error.read().decode()
        try:
            body = json.loads(text)
        except ValueError:
            body = text
        latest[path] = {"status": status, "body": body}
        return status, body

    def until(description, check, timeout=120):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                if check():
                    print(f"PASS {description}", flush=True)
                    return
            except (URLError, ConnectionError, TimeoutError) as error:
                latest["transport_error"] = str(error)
            time.sleep(0.1)
        raise AssertionError(description)

    def slot():
        names = sql("SELECT slot_name FROM pg_replication_slots "
                    "WHERE database='gpu_demo' ORDER BY slot_name;").splitlines()
        assert len(names) == 1 and SLOT.fullmatch(names[0]), names
        return names[0]

    def ready(control):
        status, body = fetch(control, "/health/ready")
        return status == 200 and body.get("ready") is True

    def pair(control, gpu):
        """The GPU's name and background load, as one ui-gpus row shows them.

        The name is a gpu_inventory column and the load a gpu_telemetry one; a
        check transaction writes both. A row with the name of one transaction
        and the load of another shows half of a commit.
        """
        status, changes = fetch(control, "/snapshot/ui-gpus")
        if status != 200 or not isinstance(changes, list):
            return None
        rows = [change["after"] for change in changes if change["after"]["gpu_id"] == gpu]
        if not rows:
            return None
        assert len(rows) == 1, rows
        name, demand = rows[0]["name"], rows[0]["background_compute_units"]
        if name.startswith(MARK):
            assert int(name[len(MARK):]) == demand, (name, demand)
        return name, demand

    def mutation(gpu, number):
        return ("BEGIN; UPDATE gpu_inventory SET name='" + MARK + str(number)
                + "' WHERE gpu_id='" + str(UUID(gpu)) + "'; "
                "UPDATE gpu_telemetry SET background_compute_units=" + str(number)
                + " WHERE gpu_id='" + str(UUID(gpu)) + "'; COMMIT;\n")

    def first_gpu():
        gpu = sql("SELECT gpu_id FROM gpu_inventory ORDER BY gpu_id LIMIT 1;")
        UUID(gpu)
        return gpu

    try:
        run([*compose, "up", "--no-build", "--wait", "postgres"])
        run([*compose, "run", "--rm", "--no-deps", "migrate"])
        gpu = first_gpu()
        # Write while the runtime takes its initial snapshot and starts
        # streaming, and read the row while the transactions pass through.
        script = "".join(mutation(gpu, n) + "SELECT pg_sleep(0.1);\n" for n in range(1, 31))
        with (evidence / "concurrent-writes.log").open("w") as log:
            writer = subprocess.Popen(
                [*compose, "exec", "-T", "postgres", "psql", "-X", "-qAt",
                 "-v", "ON_ERROR_STOP=1", "-U", "gpu_owner", "-d", "gpu_demo"],
                cwd=ROOT, env=env, stdin=subprocess.PIPE, stdout=log, stderr=subprocess.STDOUT,
                text=True)
            writer.stdin.write(script)
            writer.stdin.close()
            run([*compose, "up", "--no-build", "-d", "control"])
            control = url("control", 5400)
            until("initial snapshot and concurrent writes catch up",
                  lambda: pair(control, gpu) == (f"{MARK}30", 30))
            assert writer.wait(timeout=30) == 0, "concurrent writer failed"
            writer = None
        until("readiness after the initial load", lambda: ready(control))
        original_slot = slot()
        for number in range(31, 36):
            sql(mutation(gpu, number))
            until(f"two-table transaction {number} arrives as one change",
                  lambda n=number: pair(control, gpu) == (f"{MARK}{n}", n), timeout=30)
        run([*compose, "stop", "drasi"])
        sql(mutation(gpu, 36))
        run([*compose, "up", "--no-build", "-d", "drasi"])
        until("a commit made while the runtime was stopped is read before readiness",
              lambda: ready(control) and pair(control, gpu) == (f"{MARK}36", 36))
        assert slot() == original_slot, "a restart replaced or leaked the replication slot"
        run([*compose, "kill", "--signal", "SIGKILL", "drasi"])
        run([*compose, "up", "--no-build", "-d", "drasi"])
        until("a killed runtime recovers the committed state",
              lambda: ready(control) and pair(control, gpu) == (f"{MARK}36", 36))
        assert slot() == original_slot
        reset = run([*compose, "exec", "-T", "control", "sh", "-eu", "-c",
                     'curl --silent --show-error --fail-with-body --max-time 300 '
                     '-X POST -H "Authorization: Bearer $INTERNAL_TOKEN" '
                     'http://127.0.0.1:5400/api/demo/presets/baseline'], timeout=320)
        assert json.loads(reset)["status"] == "ready"
        assert slot() == original_slot, "a reset replaced or leaked the replication slot"
        run([*compose, "run", "--rm", "--no-deps", "checks", "--smoke"])
        print(run([*compose, "run", "--rm", "--no-deps", "--entrypoint", "node",
                   "checks", "ops/check-admin-ui.mjs"]), flush=True)
        if args.browser_script:
            # The script gets the control service's address and a directory for its evidence.
            # The service takes browser commands only from PUBLIC_ORIGIN, which is not this
            # address: a script that edits through the page (ops/check-browser.mjs) is refused here.
            browser_env = {"EVIDENCE_DIR": str(evidence), **env, "GPU_DEMO_URL": control, "DEMO_URL": control}
            subprocess.run(["node", str(args.browser_script.resolve())], env=browser_env,
                           cwd=ROOT, check=True, timeout=180)

        # Without its slot the runtime cannot read what was committed while it
        # was stopped. It must say so and stay unready; a new slot or a new
        # snapshot would hide the gap.
        gpu = first_gpu()
        before = pair(control, gpu)
        assert before is not None and not before[0].startswith(MARK), before
        run([*compose, "stop", "drasi"])
        sql("SELECT pg_drop_replication_slot(:'slot');", slot=original_slot)
        sql(mutation(gpu, 37))
        run([*compose, "up", "--no-build", "-d", "drasi"])

        def refused():
            logs = run([*compose, "logs", "--no-color", "--tail=150", "drasi"])
            if POSITION_LOST not in logs:
                return False
            status, body = fetch(control, INSTANCE + "/runtime")
            if status != 200:
                # The host does not serve its API: it stopped instead of running without the source.
                return True
            data = body["data"]
            states = [c.get("status") for c in data["components"] if c["name"] == "postgres"]
            return data.get("running") is False or states == ["Error"]

        until("a runtime without its replication slot reports the lost position", refused)
        status, body = fetch(control, "/health/ready")
        assert status == 503 and body.get("code") == "GRAPH_NOT_READY", (status, body)
        assert pair(control, gpu) in (None, before), "the commit behind the dropped slot must not appear"
        assert sql("SELECT count(*) FROM pg_replication_slots WHERE database='gpu_demo';") == "0", \
            "the runtime must not replace a dropped slot"
        (evidence / "result.json").write_text(json.dumps({"passed": True, "slot": original_slot}) + "\n")
        print(f"PostgreSQL input check passed: {evidence}", flush=True)
    finally:
        if writer is not None:
            try:
                writer.wait(timeout=30)
            except subprocess.TimeoutExpired:
                writer.terminate()
                writer.wait(timeout=10)
        (evidence / "observations.json").write_text(json.dumps(latest, indent=2) + "\n")
        try:
            (evidence / "services.log").write_text(run([*compose, "logs", "--no-color", "--tail=250"]))
        finally:
            run([*compose, "down", "--volumes"])


if __name__ == "__main__":
    main()
