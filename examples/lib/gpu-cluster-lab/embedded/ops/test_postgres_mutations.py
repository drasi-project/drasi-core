import importlib.util
import json
from pathlib import Path
import re
import unittest

spec = importlib.util.spec_from_file_location(
    "postgres_mutations", Path(__file__).with_name("check-postgres-mutations.py"))
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)

SHARED = Path(__file__).resolve().parents[2] / "shared"


def ui_rows():
    """Rows of the UI queries the views are read from, with columns the views do not compare."""
    gpu = {column: column for column in probe.VIEWS["gpus"][1]}
    workload = {column: column for column in probe.VIEWS["workloads"][1]}
    assignment = {column: column for column in probe.VIEWS["assignments"][1]}
    rule = {column: column for column in probe.VIEWS["policy_rules"][1]}
    profile = {column: column for column in probe.VIEWS["data_profiles"][1]}
    return {
        "ui-gpus": [{**gpu, "health": "healthy", "report_time_ms": 1}],
        "ui-clusters": [{"cluster_id": "c", "name": "n", "region": "r", "registered_workers": 1}],
        "ui-workloads": [{**workload, "ready_replicas": 1}],
        "ui-status": [{"fleet_id": "demo", "config_revision": "7", "plan_version": "3",
                       "scenario": "baseline", "inputs_ready": True,
                       "policy_rules": [rule], "data_profiles": [profile]}],
        "ui-placements": [{"fleet_id": "demo", "config_revision": "7", "decision_id": "d",
                           "desired_plan_version": "3", "status": "confirmed",
                           "desired": [assignment], "actual": []}],
    }


class PostgresMutationChecks(unittest.TestCase):
    def test_views_keep_only_the_columns_the_database_holds(self):
        views = probe.ui_views(ui_rows())
        self.assertEqual(set(views), set(probe.VIEWS))
        for view, (_, columns) in probe.VIEWS.items():
            self.assertEqual(len(views[view]), 1, view)
            self.assertEqual(set(views[view][0]), set(columns), view)

    def test_views_are_read_from_the_database_in_one_statement(self):
        statement = probe.views_sql()
        self.assertEqual(statement.count(";"), 1)
        for view, (tables, columns) in probe.VIEWS.items():
            self.assertIn(f"'{view}', (SELECT", statement)
            self.assertIn(f"FROM {tables})", statement)
            for column, sql in columns.items():
                self.assertIn(f"'{column}', {sql}", statement)

    def test_mirror_compares_every_view_with_the_database(self):
        instance = probe.Probe.__new__(probe.Probe)
        instance.latest = {}
        ui = ui_rows()
        expected = probe.ui_views(ui)
        instance.sql = lambda statement: json.dumps(expected)
        calls = []

        def rows(query):
            calls.append(query)
            return ui[query]
        instance.rows = rows
        self.assertTrue(instance.mirrored())
        self.assertEqual(calls, probe.VIEW_QUERIES)
        self.assertNotIn("mirror_mismatch", instance.latest)
        for view in probe.VIEWS:
            changed = {**expected, view: [{**expected[view][0], "extra": 1}]}
            instance.sql = lambda statement, changed=changed: json.dumps(changed)
            self.assertFalse(instance.mirrored(), view)
            self.assertEqual(instance.latest["mirror_mismatch"]["view"], view)

    def test_row_comparison_preserves_multiplicity_and_types(self):
        self.assertTrue(probe.same_rows([{"x": 1}, {"x": 2}], [{"x": 2}, {"x": 1}]))
        self.assertFalse(probe.same_rows([{"x": 1}, {"x": 1}], [{"x": 1}]))
        self.assertFalse(probe.same_rows([{"x": True}], [{"x": 1}]))
        self.assertFalse(probe.same_rows([{"x": "1"}], [{"x": 1}]))
        self.assertFalse(probe.same_rows([{"x": 1.5}], [{"x": 1}]))
        self.assertFalse(probe.same_rows([{"x": ["a", "b"]}], [{"x": ["b", "a"]}]))
        # One JSON number, written two ways.
        self.assertTrue(probe.same_rows([{"x": 4096.0, "y": [1.0]}], [{"x": 4096, "y": [1]}]))

    def test_duplicate_or_missing_ui_identity_is_a_failure(self):
        probe.unique_rows("ui-gpus", [{"gpu_id": "a"}, {"gpu_id": "b"}])
        for rows in [[{"gpu_id": "a"}, {"gpu_id": "a"}], [{}], [{"gpu_id": ""}]]:
            with self.assertRaises(AssertionError):
                probe.unique_rows("ui-gpus", rows)

    def test_presenter_mutations_are_rejected_before_execution(self):
        instance = probe.Probe.__new__(probe.Probe)
        with self.assertRaisesRegex(AssertionError, "presenter is read-only"):
            instance.sql("UPDATE gpu_telemetry SET powered_on=false;", source=True, mutation=True)

    def test_sql_values_are_passed_as_quoted_psql_variables(self):
        instance = probe.Probe.__new__(probe.Probe)
        instance.compose = ["docker", "compose", "--project-name", "isolated"]
        calls = []
        instance.run = lambda command, **options: calls.append((command, options)) or b""
        value = "untrusted'; DROP TABLE gpu_inventory; --"
        instance.sql("SELECT :'value';", variables={"value": value})
        self.assertEqual(calls[0][1]["data"], b"SELECT :'value';")
        self.assertIn("value=" + value, calls[0][0])

    def test_inventory_is_the_definition_and_the_ui_row_keys(self):
        names, section = set(), None
        for line in (SHARED / "gpu-demo.yaml").read_text().splitlines():
            if re.fullmatch(r"[A-Za-z]+:.*", line):
                section = line.split(":")[0]
            elif section in ("sources", "continuousModels", "reactions"):
                match = re.fullmatch(r"  ([a-z][a-z0-9-]*):", line)
                if match:
                    names.add(match.group(1))
        self.assertEqual(len(probe.COMPONENTS), len(set(probe.COMPONENTS)))
        self.assertEqual(set(probe.COMPONENTS), names)
        keys = dict(re.findall(r"'(ui-[a-z]+)': '([a-z_]+)'", (SHARED / "ui/src/rows.ts").read_text()))
        self.assertEqual(probe.UI_KEYS, keys)
        self.assertLessEqual(set(probe.VIEW_QUERIES), set(probe.UI_KEYS))
        self.assertEqual(len(probe.TABLES), 12)
        self.assertEqual(len(set(probe.TABLES)), 12)

    def test_ephemeral_port_is_resolved_again(self):
        instance = probe.Probe.__new__(probe.Probe)
        instance.compose = ["docker", "compose", "--project-name", "isolated"]
        addresses = iter([b"127.0.0.1:54001\n", b"127.0.0.1:54002\n"])
        instance.run = lambda command: next(addresses)
        instance.event = lambda kind, **details: None
        instance.refresh_urls()
        self.assertEqual(instance.control, "http://127.0.0.1:54001")
        instance.refresh_urls()
        self.assertEqual(instance.control, "http://127.0.0.1:54002")

    def test_running_names_every_component_that_does_not_run(self):
        instance = probe.Probe.__new__(probe.Probe)
        listing = [{"name": name, "status": "Running"} for name in probe.COMPONENTS]
        instance.components = lambda: listing
        instance.running()
        listing[0] = {"name": listing[0]["name"], "status": "Error"}
        del listing[1]
        with self.assertRaisesRegex(AssertionError, "postgres.*Error.*tables.*None"):
            instance.running()

    def test_simulator_status_is_its_latest_status_event(self):
        events = [
            {"component_id": "simulator", "kind": "component-status", "event_sequence": "9",
             "message": "simulator: running"},
            {"component_id": "simulator", "kind": "component-status", "event_sequence": "10",
             "message": "simulator: application-rejected. the plan is refused: ineligible target"},
            {"component_id": "simulator", "kind": "applied", "event_sequence": "11",
             "message": "Simulator applied the complete plan."},
            {"component_id": "control", "kind": "committed", "event_sequence": "12", "message": "Plan v2"},
        ]
        self.assertEqual(probe.simulator_status(events),
                         ("application-rejected", "the plan is refused: ineligible target"))
        self.assertEqual(probe.simulator_status(events[:1]), ("running", ""))
        self.assertIsNone(probe.simulator_status(events[2:]))

    def test_recovery_finding_needs_a_running_graph_and_a_refused_plan(self):
        before, after = {"inputs_ready": True}, {"inputs_ready": False}
        components = [{"name": name, "status": "Running"} for name in ("postgres", "tables", "simulator")]
        for status in probe.REFUSALS:
            self.assertTrue(probe.recovery_readiness_regressed(before, after, components, status))
        self.assertFalse(probe.recovery_readiness_regressed(before, {"inputs_ready": True}, components,
                                                           "application-rejected"))
        self.assertFalse(probe.recovery_readiness_regressed(before, after, components,
                                                           "awaiting-source-bootstrap"))
        components[0]["status"] = "Error"
        self.assertFalse(probe.recovery_readiness_regressed(before, after, components,
                                                           "application-rejected"))


if __name__ == "__main__":
    unittest.main()
