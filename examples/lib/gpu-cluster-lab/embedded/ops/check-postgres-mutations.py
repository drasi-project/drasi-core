#!/usr/bin/env python3
"""Apply real PostgreSQL changes to an isolated copy of the lab and check that the graph follows.

The copy is a dump of the database `./demo up` runs on (or `--snapshot`),
restored into a disposable Compose project that runs the same images. Every
change is SQL, made as the role the control service edits the configuration
with. After each one the rows of the UI queries must show exactly what the
database holds, and the plan must be saved, applied and confirmed again. The
database `./demo up` runs on is only read.
"""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import time
from urllib.error import HTTPError, URLError
from urllib.request import urlopen
from uuid import uuid4

EXAMPLE = Path(__file__).resolve().parents[1]
UI_KEYS = {
    "ui-gpus": "gpu_id", "ui-workloads": "workload_id",
    "ui-placements": "fleet_id", "ui-resilience": "fleet_id",
    "ui-decisions": "decision_id", "ui-status": "fleet_id",
    "ui-timeline": "event_id", "ui-clusters": "cluster_id", "ui-policy": "id",
}
TABLES = ["regional_clusters", "placement_policies", "data_profiles", "gpu_inventory",
          "gpu_telemetry", "workload_requirements", "fleet_state", "gpu_plan_assignments",
          "placement_decisions", "placement_decision_moves", "fleet_events", "command_receipts"]
# What the UI queries show of the configuration and the saved plan: per view,
# the tables it is read from and, per column of the UI rows, its SQL.
VIEWS = {
    "gpus": ("gpu_inventory g JOIN gpu_telemetry t USING (gpu_id) "
             "JOIN regional_clusters c USING (cluster_id)", {
                 "gpu_id": "g.gpu_id::text", "name": "g.name", "host_id": "g.host_id",
                 "cluster_id": "g.cluster_id", "region": "c.region", "slot": "g.gpu_index",
                 "memory_mib": "g.memory_mib", "inventory_revision": "g.revision::text",
                 "telemetry_revision": "t.revision::text",
                 "scheduling_enabled": "g.scheduling_enabled", "powered_on": "t.powered_on",
                 "reporting_enabled": "t.reporting_enabled", "interval_ms": "t.interval_ms",
                 "background_compute_units": "t.background_compute_units",
                 "background_memory_mib": "t.background_memory_mib"}),
    "clusters": ("regional_clusters", {
        "cluster_id": "cluster_id", "name": "name", "region": "region"}),
    "workloads": ("workload_requirements", {
        "workload_id": "workload_id::text", "name": "name", "profile_id": "profile_id",
        "data_profile_id": "data_profile_id", "purpose": "purpose", "revision": "revision::text",
        "replicas": "replicas", "memory_mib_per_replica": "memory_mib_per_replica",
        "compute_units_per_replica": "compute_units_per_replica",
        "spread_across_domains": "spread_across_domains"}),
    "policy_rules": ("placement_policies", {
        "policy_id": "policy_id", "name": "name", "customer_id": "customer_id",
        "authority_ref": "authority_ref", "revision": "revision::text",
        "allowed_regions": "to_jsonb(allowed_regions)",
        "allowed_purposes": "to_jsonb(allowed_purposes)",
        "allowed_classifications": "to_jsonb(allowed_classifications)"}),
    "data_profiles": ("data_profiles", {
        "data_profile_id": "data_profile_id", "customer_id": "customer_id",
        "classification": "classification", "policy_id": "policy_id",
        "authority_ref": "authority_ref", "revision": "revision::text"}),
    "status": ("fleet_state", {
        "fleet_id": "fleet_id", "config_revision": "config_revision::text",
        "plan_version": "plan_version::text", "scenario": "scenario"}),
    "plan": ("fleet_state", {
        "fleet_id": "fleet_id", "config_revision": "config_revision::text",
        "decision_id": "plan_decision_id::text",
        "desired_plan_version": "nullif(plan_version, 0)::text"}),
    "assignments": ("gpu_plan_assignments", {
        "id": "workload_id::text || '/' || replica_index", "workload_id": "workload_id::text",
        "replica_index": "replica_index", "gpu_id": "gpu_id::text", "profile_id": "profile_id",
        "data_profile_id": "data_profile_id", "purpose": "purpose", "memory_mib": "memory_mib",
        "compute_units": "compute_units"}),
}
# The UI queries the views are read from.
VIEW_QUERIES = ["ui-gpus", "ui-clusters", "ui-workloads", "ui-status", "ui-placements"]
# The graph's source, continuous models and reactions (../../shared/gpu-demo.yaml).
COMPONENTS = ["postgres", "tables", "placement-pairs", "policy", "simulator", "placement-gpus",
              "placement-candidates", "capacity-evidence", "policy-evidence", "placement-context",
              "solver", "capacity-check", "placement-proposal", "plan-view", "decision-moves",
              "fleet-demand", "policy-rules", "data-profiles", *UI_KEYS, "plan-proposals", "gpu-demo-ui"]
INSTANCE = "/api/v1/instances/gpu-demo"
ROLLBACK_NAME = "query-mutation-rollback-must-not-appear"
# What the simulator reports when it cannot run the saved plan.
REFUSALS = ("initialization-error", "application-rejected")
TRANSPORT_ERRORS = (URLError, ConnectionError, TimeoutError)


def normal(value):
    """`value` with every whole float as an integer: a JSON number is one number, however it is written."""
    if isinstance(value, float) and value.is_integer():
        return int(value)
    if isinstance(value, list):
        return [normal(item) for item in value]
    if isinstance(value, dict):
        return {key: normal(item) for key, item in value.items()}
    return value


def same_rows(actual, expected):
    def ordered(rows):
        return sorted(json.dumps(normal(row), sort_keys=True, separators=(",", ":")) for row in rows)
    return ordered(actual) == ordered(expected)


def unique_rows(query, rows):
    key = UI_KEYS.get(query)
    if key is not None:
        identities = [row.get(key) for row in rows]
        assert all(isinstance(value, str) and value for value in identities), (query, identities)
        assert len(set(identities)) == len(identities), f"{query}: duplicate {key}: {identities}"


def database_sql():
    entries = [
        f"'{table}', (SELECT coalesce(jsonb_agg(to_jsonb(t) ORDER BY to_jsonb(t)::text), '[]') "
        f"FROM {table} t)" for table in TABLES
    ]
    return "SELECT jsonb_build_object(" + ",".join(entries) + ");"


def views_sql():
    """One statement, so one database snapshot: every view as the UI queries would show it."""
    entries = []
    for view, (tables, columns) in VIEWS.items():
        row = ",".join(f"'{column}', {sql}" for column, sql in columns.items())
        entries.append(f"'{view}', (SELECT coalesce(jsonb_agg(jsonb_build_object({row})), '[]') "
                       f"FROM {tables})")
    return "SELECT jsonb_build_object(" + ",".join(entries) + ");"


def ui_views(ui):
    """The views as the rows of the UI queries show them; `ui` maps a query to its rows."""
    def project(view, rows):
        return [{column: row[column] for column in VIEWS[view][1]} for row in rows]
    status, placements = ui["ui-status"], ui["ui-placements"]
    return {
        "gpus": project("gpus", ui["ui-gpus"]),
        "clusters": project("clusters", ui["ui-clusters"]),
        "workloads": project("workloads", ui["ui-workloads"]),
        "policy_rules": project("policy_rules", [rule for row in status for rule in row["policy_rules"]]),
        "data_profiles": project("data_profiles",
                                 [profile for row in status for profile in row["data_profiles"]]),
        "status": project("status", status),
        "plan": project("plan", placements),
        "assignments": project("assignments", [a for row in placements for a in row["desired"]]),
    }


def simulator_status(events):
    """The simulator's latest status and its detail, from its events in the ui-timeline rows."""
    own = [row for row in events
           if row["component_id"] == "simulator" and row["kind"] == "component-status"]
    if not own:
        return None
    message = max(own, key=lambda row: int(row["event_sequence"]))["message"]
    assert message.startswith("simulator: "), message
    status, _, detail = message[len("simulator: "):].partition(". ")
    return status, detail


def recovery_readiness_regressed(before, after, components, simulator):
    """Whether a restart left the configuration read-only although the graph reads it.

    `before` and `after` are ui-status rows, `components` the management API's
    listing of the running graph and `simulator` the simulator's own status.
    The source, the relay and the simulator run and the simulator has refused
    the saved plan, so nothing but a change of the configuration can help, and
    `inputs_ready` is what the UI enables its controls on.
    """
    states = {row["name"]: row.get("status") for row in components}
    return (before["inputs_ready"] is True and after["inputs_ready"] is False
            and all(states.get(name) == "Running" for name in ("postgres", "tables", "simulator"))
            and simulator in REFUSALS)


class Probe:
    def __init__(self, args):
        checksum = subprocess.check_output(["cksum"], input=str(EXAMPLE.parent).encode()).split()[0].decode()
        # The Compose project of `./demo up`; the launcher's two settings apply here too.
        self.source = f"gpu-cluster-lab-{checksum}{os.environ.get('GPU_LAB_PROJECT_SUFFIX', '')}"
        self.project = f"{self.source}-mutations-{uuid4().hex[:12]}"
        self.evidence = (args.evidence or EXAMPLE / ".build" / self.project).resolve()
        self.evidence.mkdir(parents=True, exist_ok=True)
        if (self.evidence / "results.json").exists():
            raise RuntimeError(f"Refusing to overwrite an earlier run: {self.evidence}")
        self.env = os.environ.copy()
        self.env["GPU_LAB_TEST_CONTROL_IMAGE"] = self.image(f"{self.source}-control")
        self.env["GPU_LAB_TEST_RUNTIME_IMAGE"] = self.image(args.runtime_image or f"{self.source}-drasi")
        overlay = os.environ.get("GPU_LAB_COMPOSE_OVERLAY")
        files = ["compose.yaml", *([str(Path(overlay).resolve())] if overlay else []),
                 "ops/acceptance.compose.yaml", "ops/postgres-mutations.compose.yaml"]
        self.compose = ["docker", "compose", "--project-name", self.project, "--env-file", ".env",
                        *(argument for file in files for argument in ("-f", file))]
        self.results = []
        self.findings = []
        self.latest = {}
        self.started = False
        self.control = None
        self.dump = args.snapshot

    def run(self, command, *, data=None, timeout=120):
        result = subprocess.run(command, cwd=EXAMPLE, env=self.env, input=data,
                                capture_output=True, timeout=timeout)
        if result.returncode:
            raise RuntimeError(f"{command[:8]} exited {result.returncode}: "
                               f"{result.stderr.decode(errors='replace')}")
        return result.stdout

    def image(self, name):
        return subprocess.check_output(
            ["docker", "image", "inspect", name, "--format", "{{.Id}}"], text=True).strip()

    def save(self, name, value):
        (self.evidence / name).write_text(json.dumps(value, indent=2, sort_keys=True) + "\n")

    def event(self, kind, **detail):
        with (self.evidence / "events.ndjson").open("a") as output:
            output.write(json.dumps({"time_ms": time.time_ns() // 1_000_000,
                                     "kind": kind, **detail}) + "\n")

    def psql(self, *, variables=None, mutation=False, source=False):
        assert not (source and mutation), "The presenter is read-only"
        command = (["docker", "exec", "-i", f"{self.source}-postgres-1"] if source
                   else [*self.compose, "exec", "-T", "postgres"])
        command += ["psql", "-X", "-qAt", "-v", "ON_ERROR_STOP=1",
                    "-U", "gpu_config" if mutation else "gpu_owner", "-d", "gpu_demo"]
        for key, value in (variables or {}).items():
            command += ["-v", f"{key}={value}"]
        return command

    def sql(self, statement, *, variables=None, mutation=False, source=False):
        command = self.psql(variables=variables, mutation=mutation, source=source)
        if mutation:
            self.event("sql", statement=statement, variables=variables or {})
        return self.run(command, data=statement.encode()).decode().strip()

    def database(self, *, source=False):
        return json.loads(self.sql(database_sql(), source=source))

    def response(self, path):
        """The status of a GET on the control service and its body: JSON, or the text of a body that is not."""
        try:
            with urlopen(self.control + path, timeout=15) as response:
                status, text = response.status, response.read().decode()
        except HTTPError as error:
            status, text = error.code, error.read().decode()
        try:
            return status, json.loads(text)
        except ValueError:
            return status, text

    def query(self, query):
        """The snapshot of the query's current rows, as the UI's SSE reaction
        holds them and the control service serves them."""
        return self.response(f"/snapshot/{query}")

    def rows(self, query):
        status, body = self.query(query)
        assert status == 200 and isinstance(body, list), (query, status, body)
        rows = [change["after"] for change in body]
        unique_rows(query, rows)
        self.latest[query] = rows
        return rows

    def components(self):
        """The running graph's components and their states, from the management API."""
        status, body = self.response(f"{INSTANCE}/runtime")
        assert status == 200 and body["data"]["running"] is True, (status, body)
        self.latest["components"] = body["data"]["components"]
        return body["data"]["components"]

    def running(self):
        """The source, every continuous model and both reactions of the graph run."""
        states = {row["name"]: row.get("status") for row in self.components()}
        stopped = {name: states.get(name) for name in COMPONENTS if states.get(name) != "Running"}
        assert not stopped, f"Components that do not run: {stopped}"

    def within(self, check, timeout=30):
        """Whether `check` holds before `timeout` seconds have passed."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if check():
                return True
            time.sleep(0.2)
        return False

    def until(self, description, check, timeout=30):
        if not self.within(check, timeout):
            raise AssertionError(f"Timed out after {timeout}s: {description}")

    def mirrored(self):
        expected = json.loads(self.sql(views_sql()))
        actual = ui_views({query: self.rows(query) for query in VIEW_QUERIES})
        for view in VIEWS:
            if not same_rows(actual[view], expected[view]):
                self.latest["mirror_mismatch"] = {"view": view, "actual": actual[view],
                                                  "expected": expected[view]}
                return False
        self.latest.pop("mirror_mismatch", None)
        return True

    def mirror(self, timeout=30):
        self.until("the UI queries show the committed configuration and saved plan", self.mirrored, timeout)

    def snapshot(self, label):
        self.event("snapshot", label=label)
        self.save(f"{label}-database.json", self.database())
        for name, path in [*((query, f"/snapshot/{query}") for query in UI_KEYS),
                           ("components", f"{INSTANCE}/runtime")]:
            try:
                status, body = self.response(path)
                observation = {"http_status": status, "body": body}
            except TRANSPORT_ERRORS as error:
                observation = {"http_status": None, "transport_error": str(error)}
                self.event("snapshot-transport-error", label=label, name=name, error=str(error))
            self.save(f"{label}-{name}.json", observation)

    def confirmed(self, expected_count=None):
        def check():
            plans = self.rows("ui-placements")
            if len(plans) != 1:
                return False
            plan = plans[0]
            workloads = self.rows("ui-workloads")
            count = sum(row["replicas"] for row in workloads)
            return (plan["status"] == "confirmed"
                    and (expected_count is None or count == expected_count)
                    and plan["desired_plan_version"] == plan["applied_plan_version"]
                    == plan["confirmed_plan_version"]
                    and len(plan["desired"]) == count
                    and len({row["id"] for row in plan["desired"]}) == count
                    and all(row["ready_replicas"] == row["replicas"]
                            and row["running_replicas"] == row["replicas"] for row in workloads))
        self.until("saved/applied/confirmed plan and every replica count agree", check)
        self.mirror()

    def reset(self):
        self.event("isolated-reset", scenario="baseline")
        output = self.run([*self.compose, "exec", "-T", "control", "sh", "-eu", "-c",
                           'curl --silent --show-error --fail-with-body --max-time 300 '
                           '-X POST -H "Authorization: Bearer $INTERNAL_TOKEN" '
                           'http://127.0.0.1:5400/api/demo/presets/baseline'], timeout=320)
        assert json.loads(output)["status"] == "ready"
        self.confirmed(8)

    def target(self):
        return self.rows("ui-gpus")[0]["gpu_id"]

    def saved_plan(self):
        """The saved plan as the database holds it: its stamps and its assignments."""
        state = self.database()
        stamps = [{key: row[key] for key in ("plan_version", "plan_decision_id", "plan_config_revision")}
                  for row in state["fleet_state"]]
        return {"stamps": stamps, "assignments": state["gpu_plan_assignments"]}

    def update_settings(self, gpu, assignments):
        self.sql(f"UPDATE gpu_telemetry SET {assignments} WHERE gpu_id=:'gpu';",
                 variables={"gpu": gpu}, mutation=True)
        self.mirror()

    def refresh_urls(self):
        address = self.run([*self.compose, "port", "control", "5400"]).decode().strip()
        assert address.startswith("127.0.0.1:"), address
        self.control = "http://" + address
        self.event("endpoints", control=self.control)

    def serving(self):
        """Whether the control service serves the rows of every UI query."""
        try:
            return all(self.query(query)[0] == 200 for query in UI_KEYS)
        except TRANSPORT_ERRORS as error:
            self.event("connection", error=str(error))
            return False

    def boot(self):
        self.save("images.json", {key: self.env[key] for key in
                                 ("GPU_LAB_TEST_CONTROL_IMAGE", "GPU_LAB_TEST_RUNTIME_IMAGE")})
        self.save("presenter-before.json", self.database(source=True))
        if self.dump is None:
            self.dump = self.evidence / "presenter.dump"
            self.dump.write_bytes(self.run(
                ["docker", "exec", f"{self.source}-postgres-1", "pg_dump",
                 "-U", "gpu_owner", "-d", "gpu_demo", "--format=custom"]))
        self.started = True
        self.run([*self.compose, "up", "--no-build", "--wait", "postgres"])
        # The dump grants rights to the reset role, which only the migrations create.
        self.sql("CREATE ROLE gpu_reset NOLOGIN;")
        self.run([*self.compose, "exec", "-T", "postgres", "pg_restore",
                  "-U", "gpu_owner", "-d", "gpu_demo", "--clean", "--if-exists",
                  "--no-owner", "--exit-on-error"], data=self.dump.read_bytes())
        self.save("restored-before-start.json", self.database())
        self.run([*self.compose, "up", "--no-build", "-d", "control"])
        self.refresh_urls()
        self.until("the graph serves the UI queries from the restored database", self.serving,
                   timeout=120)
        # The first rows follow the graph's initial load of the restored tables.
        self.mirror(timeout=120)
        self.snapshot("restored")

    def case(self, name, action, *, reset=True):
        self.event("case-start", name=name)
        try:
            if reset:
                self.reset()
            action()
            self.mirror()
            for query in UI_KEYS:
                self.rows(query)
            self.running()
            self.snapshot(name)
        except AssertionError as error:
            self.results.append({"name": name, "status": "failed", "error": str(error)})
            self.save("results.json", self.results)
            self.save(f"{name}-last-observations.json", self.latest)
            self.snapshot(f"{name}-failure")
            print(f"FAIL {name}: {error}", flush=True)
        else:
            self.results.append({"name": name, "status": "passed"})
            print(f"PASS {name}", flush=True)
        self.event("case-end", **self.results[-1])
        self.save("results.json", self.results)

    def current_recovery(self):
        self.sql("UPDATE gpu_telemetry SET powered_on=true, reporting_enabled=true;", mutation=True)
        self.confirmed()

    def uncommitted(self, statement, variables, unseen):
        """Runs `statement`, which rolls back, and calls `unseen` for as long as its transaction is open."""
        self.event("sql", statement=statement, variables=variables)
        process = subprocess.Popen(self.psql(variables=variables, mutation=True), cwd=EXAMPLE,
                                   env=self.env, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
                                   stderr=subprocess.PIPE)
        try:
            process.stdin.write(statement.encode())
            process.stdin.close()
            observations = 0
            while process.poll() is None:
                unseen()
                observations += 1
                time.sleep(0.2)
        finally:
            if process.poll() is None:
                process.kill()
            errors = process.stderr.read().decode(errors="replace")
            process.wait()
        assert process.returncode == 0, errors
        assert observations > 0, "The transaction closed before the graph was read"

    def no_op_and_rollback(self):
        before = self.database()
        workload = before["workload_requirements"][0]
        update = "UPDATE workload_requirements SET name=:'name' WHERE workload_id=:'id';"

        def names():
            found = [row["name"] for row in self.rows("ui-workloads")]
            assert ROLLBACK_NAME not in found, "An uncommitted update reached the graph"
            return found

        def revision(state):
            return [(row["scenario"], row["config_revision"]) for row in state["fleet_state"]]
        self.sql("UPDATE gpu_telemetry SET background_compute_units=background_compute_units;",
                 mutation=True)
        self.uncommitted(f"BEGIN; {update} SELECT pg_sleep(2); ROLLBACK;",
                         {"name": ROLLBACK_NAME, "id": workload["workload_id"]}, names)
        after = self.database()
        assert after["gpu_telemetry"] == before["gpu_telemetry"], "No-op changed revisions/timestamps"
        assert after["workload_requirements"] == before["workload_requirements"], "Rollback leaked"
        assert revision(after) == revision(before), "A no-op or a rollback changed the configuration revision"
        # The graph reads the commits in order: once it shows a later commit of
        # the same row, it has read past the transaction that rolled back.
        for name in (workload["name"] + "-committed", workload["name"]):
            self.sql(update, variables={"name": name, "id": workload["workload_id"]}, mutation=True)
            self.until(f"the committed name {name} is read", lambda name=name: name in names())
        self.confirmed()

    def workload_lifecycle(self):
        workload = str(uuid4())
        params = {"id": workload}
        self.sql("INSERT INTO workload_requirements(workload_id,name,model_ref,profile_id,data_profile_id,"
                 "purpose,replicas,memory_mib_per_replica,compute_units_per_replica,allowed_gpu_models,"
                 "spread_across_domains) VALUES (:'id','sql-probe','BAAI/bge-m3','embeddings-v1',"
                 "'demo-open','demo',1,4096,20,ARRAY['NVIDIA H100 NVL'],true);",
                 variables=params, mutation=True)
        self.confirmed(9)
        for assignments, count in [
            ("name='sql-probe-renamed', replicas=2", 10),
            ("profile_id='reranker-v1', model_ref='BAAI/bge-reranker-v2-m3', "
             "compute_units_per_replica=25", 10),
            ("replicas=0", 8),
        ]:
            self.sql(f"UPDATE workload_requirements SET {assignments} WHERE workload_id=:'id';",
                     variables=params, mutation=True)
            self.mirror()
            self.confirmed(count)
        self.sql("DELETE FROM workload_requirements WHERE workload_id=:'id';",
                 variables=params, mutation=True)
        self.confirmed(8)
        assert all(row["workload_id"] != workload for row in self.rows("ui-workloads"))

    def metadata_updates(self):
        state = self.database()
        for table, key, field in [
            ("regional_clusters", "cluster_id", "name"),
            ("gpu_inventory", "gpu_id", "name"),
            ("data_profiles", "data_profile_id", "authority_ref"),
        ]:
            row = state[table][0]
            for value in [row[field] + "-sql-probe", row[field]]:
                self.sql(f"UPDATE {table} SET {field}=:'value' WHERE {key}=:'id';",
                         variables={"id": row[key], "value": value}, mutation=True)
                self.mirror()
                self.confirmed(8)

    def reporting_expiry(self):
        gpu = self.target()

        def row():
            return next(row for row in self.rows("ui-gpus") if row["gpu_id"] == gpu)
        self.update_settings(gpu, "reporting_enabled=false")
        self.until("a real five-second report deadline expires", lambda: row()["health"] == "unreachable")
        expired = row()
        assert time.time_ns() // 1_000_000 >= expired["report_time_ms"] + 5000, "Report expired early"
        # A GPU that still reported would do so within one interval.
        quiet = time.monotonic() + 2 * expired["interval_ms"] / 1000

        def silent():
            assert row()["report_time_ms"] == expired["report_time_ms"], "A paused GPU reported"
            return time.monotonic() >= quiet
        self.until("a paused GPU stays silent for two of its report intervals", silent)
        self.update_settings(gpu, "reporting_enabled=true")
        self.until("fresh telemetry resumes", lambda: row()["health"] == "healthy"
                   and row()["report_time_ms"] > expired["report_time_ms"])
        self.confirmed()

    def background_load(self):
        gpu = self.target()
        self.update_settings(gpu, "background_compute_units=21, background_memory_mib=1024")
        self.until("measurements reflect actual new settings and revisions", lambda: any(
            row["gpu_id"] == gpu and row["reported_background_compute_units"] == 21
            and row["reported_background_memory_requested_mib"] == 1024
            and row["sample_telemetry_revision"] == row["telemetry_revision"]
            for row in self.rows("ui-gpus")))
        self.confirmed()

    def power_cycle(self):
        gpu = self.target()
        self.update_settings(gpu, "powered_on=false")
        self.until("powered-off GPU has no execution", lambda: all(
            row["gpu_id"] != gpu for plan in self.rows("ui-placements") for row in plan["actual"]))
        self.confirmed()
        assert all(row["gpu_id"] != gpu for row in self.rows("ui-placements")[0]["desired"])
        self.update_settings(gpu, "powered_on=true")
        self.confirmed()
        for _ in range(3):
            self.update_settings(gpu, "powered_on=false")
            self.update_settings(gpu, "powered_on=true")
        self.until("final power-on produces current telemetry", lambda: any(
            row["gpu_id"] == gpu and row["powered_on"] and row["health"] == "healthy"
            and row["sample_telemetry_revision"] == row["telemetry_revision"]
            for row in self.rows("ui-gpus")))
        self.confirmed()

    def infeasible(self):
        """Whether the solver says the current inputs have no complete plan and the control service recorded it."""
        status, assessment = self.rows("ui-status"), self.rows("ui-resilience")
        if len(status) != 1 or len(assessment) != 1 or status[0]["scheduling_signature"] == "":
            return False
        return (assessment[0]["status"] == "current" and assessment[0]["placement_status"] == "infeasible"
                and any(row["stage"] == "diagnostic" and row["outcome"] == "infeasible"
                        and row["config_revision"] == status[0]["config_revision"]
                        and row["scheduling_signature"] == status[0]["scheduling_signature"]
                        for row in self.rows("ui-decisions")))

    def infeasible_restart(self):
        saved = self.saved_plan()
        self.sql("UPDATE gpu_telemetry SET powered_on=false WHERE gpu_id IN "
                 "(SELECT gpu_id FROM gpu_inventory WHERE gpu_index=0);", mutation=True)
        self.mirror()
        self.until("infeasible placement is explicit", self.infeasible)
        assert self.saved_plan() == saved, "Infeasibility saved a partial plan"
        self.snapshot("infeasible-before-restart")
        before = self.rows("ui-status")[0]
        # The simulator keeps nothing across a restart: an event that was not
        # there before the stop is one the restarted simulator raised.
        earlier = {(row["event_id"], row["time_ms"]) for row in self.rows("ui-timeline")}
        self.run([*self.compose, "stop", "drasi"])
        self.check_stopped("drasi", "infeasible-restart")
        self.run([*self.compose, "start", "drasi"])
        self.until("the restarted graph serves the UI queries", self.serving, timeout=120)
        self.mirror(timeout=120)
        refused = []

        def refusal():
            status = simulator_status([row for row in self.rows("ui-timeline")
                                       if (row["event_id"], row["time_ms"]) not in earlier])
            if status is None or status[0] not in REFUSALS or "ineligible target" not in status[1]:
                return False
            refused.append(status[0])
            return True
        self.until("the restarted simulator refuses the saved plan it cannot apply", refusal)
        self.snapshot("infeasible-after-restart")

        def editable():
            return self.rows("ui-status")[0]["inputs_ready"] is True
        if not self.within(editable) and recovery_readiness_regressed(
                before, self.rows("ui-status")[0], self.components(), refused[-1]):
            finding = {
                "id": "infeasible-restart-recovery-lockout",
                "detail": "Restarting with a saved plan that cannot be applied changes inputs_ready "
                          "from true to false although the source and the relay run. The UI uses "
                          "this flag to disable the power, workload and policy controls that would "
                          "correct it.",
                "reproduction": [
                    "Reset the isolated copy to baseline.",
                    "Set powered_on=false for gpu_index=0 on every VM and await infeasibility.",
                    "Restart only the Drasi runtime, preserving PostgreSQL and the saved plan.",
                    "Observe the simulator's refusal of the saved plan and inputs_ready=false.",
                ],
                "sql_recovery": "UPDATE gpu_telemetry SET powered_on=true;",
            }
            self.findings.append(finding)
            self.save("findings.json", self.findings)
            self.event("finding", **finding)
            print(f"FINDING {finding['id']}: {finding['detail']}", flush=True)
        assert self.saved_plan() == saved, "Restart replaced a plan that has no feasible successor"
        self.sql("UPDATE gpu_telemetry SET powered_on=true;", mutation=True)
        self.confirmed()

    def policy_reauthorization(self):
        saved = self.saved_plan()
        self.sql("UPDATE placement_policies SET allowed_regions='{}' WHERE policy_id='demo-permissive';",
                 mutation=True)
        self.mirror()

        def fenced():
            workloads = self.rows("ui-workloads")
            return len(workloads) == 4 and all(
                row["running_replicas"] == 0 and row["fenced_replicas"] == row["replicas"]
                for row in workloads)
        self.until("policy revocation fences all running replicas", fenced)
        assert self.saved_plan() == saved, "Denied placement overwrote the saved plan"
        self.sql("UPDATE placement_policies SET allowed_regions=ARRAY['*'] "
                 "WHERE policy_id='demo-permissive';", mutation=True)
        self.confirmed()

    def check_stopped(self, service, label):
        container = self.run([*self.compose, "ps", "--all", "--quiet", service]).decode().strip()
        state = json.loads(self.run(["docker", "inspect", "--format", "{{json .State}}", container]))
        self.save(f"{label}-{service}-stop.json", state)
        spec = importlib.util.spec_from_file_location("check_stopped", EXAMPLE / "ops/check-stopped.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        assert module.validate(state), f"{service} did not exit cleanly: {state}"

    def finish(self):
        if not self.started:
            return
        try:
            self.run([*self.compose, "stop"], timeout=300)
            logs = self.run([*self.compose, "logs", "--no-color", "--timestamps"])
            (self.evidence / "services.log").write_bytes(logs)
            if self.control is not None:
                self.run([*self.compose, "cp", "drasi:/app/source-manifest.json",
                          str(self.evidence / "source-manifest.json")])
                for service in ("control", "drasi", "postgres"):
                    self.check_stopped(service, "final")
            assert ROLLBACK_NAME not in logs.decode(errors="replace"), \
                "An uncommitted SQL update appeared in the service logs"
        finally:
            self.run([*self.compose, "down", "--volumes"], timeout=180)
            self.save("presenter-after.json", self.database(source=True))
            before = json.loads((self.evidence / "presenter-before.json").read_text())
            after = json.loads((self.evidence / "presenter-after.json").read_text())
            self.save("presenter-comparison.json", {"equal": before == after,
                                                   "changed_tables": [table for table in TABLES
                                                                      if before[table] != after[table]]})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runtime-image", help="Runtime image to check instead of the one ./demo up built")
    parser.add_argument("--snapshot", type=Path, help="Existing pg_dump custom archive to reproduce")
    parser.add_argument("--evidence", type=Path, help="Output directory; defaults to .build/<isolated-project>")
    args = parser.parse_args()
    os.umask(0o077)
    probe = Probe(args)
    print(f"Isolated PostgreSQL mutation project: {probe.project}\nEvidence: {probe.evidence}", flush=True)
    try:
        probe.boot()
        probe.case("current-power-recovery", probe.current_recovery, reset=False)
        for name, action in [
            ("no-op-and-rollback", probe.no_op_and_rollback),
            ("workload-lifecycle", probe.workload_lifecycle),
            ("metadata-updates", probe.metadata_updates),
            ("reporting-expiry", probe.reporting_expiry),
            ("background-load", probe.background_load),
            ("power-cycle", probe.power_cycle),
            ("infeasible-restart", probe.infeasible_restart),
            ("policy-reauthorization", probe.policy_reauthorization),
        ]:
            probe.case(name, action)
    finally:
        probe.finish()
    failed = sum(result["status"] == "failed" for result in probe.results)
    probe.save("findings.json", probe.findings)
    print(f"{len(probe.results) - failed} query/data cases passed, {failed} failed, "
          f"{len(probe.findings)} recovery findings. Evidence: {probe.evidence}", flush=True)
    return 1 if failed or probe.findings else 0


if __name__ == "__main__":
    raise SystemExit(main())
