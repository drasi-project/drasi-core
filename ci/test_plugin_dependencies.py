# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

import unittest

from check_plugin_dependencies import (
    QUERY_PLUGIN,
    declared_host_dependencies,
    dependency_selections,
    forbidden_dependencies,
    retired_packages,
)


class PluginDependencyTests(unittest.TestCase):
    def test_context_is_checked_without_workspace_feature_unification(self):
        selections = list(dependency_selections(["plugin-fixture"]))
        self.assertIn(("drasi-plugin-sdk", []), selections)
        self.assertIn(("drasi-plugin-sdk", ["otel-context"]), selections)
        self.assertIn(("plugin-fixture", ["dynamic-plugin"]), selections)

    def test_model_and_ast_packages_are_not_the_engine(self):
        self.assertEqual(
            forbidden_dependencies("drasi-core-types v1\ndrasi-query-ast v1\n"),
            set(),
        )

    def test_direct_and_transitive_engine_packages_are_rejected(self):
        self.assertEqual(
            forbidden_dependencies(
                "drasi-reaction-sse v1\n"
                "drasi-lib v1 (/checkout/lib)\n"
                "drasi-core v1 (*)\n"
                "drasi-query-cypher v1\n"
            ),
            {"drasi-lib", "drasi-core", "drasi-query-cypher"},
        )

    def test_only_query_plugin_can_depend_on_the_query_engine(self):
        tree = "drasi-core v1\ndrasi-query-cypher v1\ndrasi-lib v1\ndrasi-plugin-sdk v1\n"
        self.assertEqual(forbidden_dependencies(tree, QUERY_PLUGIN), {"drasi-lib"})
        self.assertEqual(
            forbidden_dependencies(tree, "another-plugin"),
            {"drasi-core", "drasi-query-cypher", "drasi-lib"},
        )

    def test_a_plugin_declaring_a_host_crate_in_any_section_is_reported(self):
        package = {
            "dependencies": [
                {"name": "drasi-plugin-sdk", "kind": None, "optional": False},
                {"name": "drasi-lib", "kind": "dev", "optional": False},
                {"name": "drasi-host-sdk", "kind": None, "optional": True},
            ]
        }
        self.assertEqual(
            declared_host_dependencies(package), ["drasi-host-sdk", "drasi-lib"]
        )
        self.assertEqual(
            declared_host_dependencies(
                {"dependencies": [{"name": "drasi-plugin-sdk", "kind": "dev"}]}
            ),
            [],
        )

    def test_crates_under_the_retired_directory_are_reported(self):
        metadata = {
            "workspace_root": "/checkout",
            "packages": [
                {"name": "drasi-plugin-sdk", "manifest_path": "/checkout/components/plugin-sdk/Cargo.toml"},
                {"name": "drasi-plugin-sdk", "manifest_path": "/checkout/components/legacy/plugin-sdk/Cargo.toml"},
                {"name": "serde", "manifest_path": "/registry/serde/Cargo.toml"},
            ],
        }
        self.assertEqual(retired_packages(metadata), ["drasi-plugin-sdk"])


if __name__ == "__main__":
    unittest.main()
