#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

import pathlib
import subprocess
import tempfile
import unittest

from check_code_names import checked, files, violations


def words(path, text):
    return [word for _, word in violations(path, text)]


class CodeNameTests(unittest.TestCase):
    def test_rust_identifiers_strings_and_doc_tests_are_checked(self):
        text = "\n".join([
            "struct NativeThing;",
            "let legacy = 1;",
            'let message = "an ordinary message";',
            "/// ```",
            "/// let value = NativeExample::new();",
            "/// ```",
            "fn plain() {}",
        ])
        self.assertEqual(
            words("src/lib.rs", text),
            ["NativeThing", "legacy", "ordinary", "NativeExample"],
        )

    def test_rust_comments_and_prose_doc_comments_are_not_checked(self):
        text = "\n".join([
            "// native comment",
            "/// The legacy path, described during the transition.",
            "/* nested /* ordinary */ native */",
            'let url = "https://example.com//path"; // native',
            "fn plugin<'a>(value: &'a str) -> char { 'x' }",
        ])
        self.assertEqual(words("src/lib.rs", text), [])

    def test_reviewed_names_and_english_words_are_allowed(self):
        text = "\n".join([
            "use native_tls::TlsConnector;",
            "let plugin = AuthPlugin::MysqlNativePassword;",
            'let reason = "no alternative; Alternatives and SubjectAlternativeName";',
            'let path = "components/legacy/sources";',
        ])
        self.assertEqual(words("src/lib.rs", text), [])

    def test_word_parts_inside_identifiers_are_found(self):
        text = 'const A: &str = "libnative_x"; let b = nativeProcessing; let c = NATIVE_DIR;'
        self.assertEqual(
            words("src/lib.rs", text),
            ["libnative_x", "nativeProcessing", "NATIVE_DIR"],
        )

    def test_python_comments_and_docstrings_are_not_checked(self):
        text = '"""A native docstring."""\n# legacy comment\nNAME = "ordinary"\n'
        self.assertEqual(words("ci/tool.py", text), ["ordinary"])

    def test_hash_comments_are_not_checked_but_quoted_hashes_are(self):
        text = "\n".join([
            "# native comment",
            "check-native-dependencies:",
            "\tpython3 tool.py  # legacy comment",
            '\techo "#ordinary"',
        ])
        self.assertEqual(
            words("Makefile", text), ["native", "ordinary"]
        )

    def test_file_names_are_checked(self):
        self.assertEqual(
            violations("components/host-sdk/tests/native_view.rs", ""),
            [(0, "components/host-sdk/tests/native_view.rs")],
        )

    def test_transitional_names_in_rust_identifiers_and_paths_are_found(self):
        text = "\n".join([
            "use drasi_lib::computation::v1::Graph;",
            "struct ComputationThing;",
            "fn add_computation_component() {}",
            "const COMPUTATION_FAMILY: u8 = 1;",
            "mod v1;",
        ])
        self.assertEqual(
            words("src/lib.rs", text),
            ["computation", "v1", "ComputationThing", "add_computation_component",
             "COMPUTATION_FAMILY", "v1"],
        )

    def test_transitional_names_in_strings_comments_and_prose_are_allowed(self):
        text = "\n".join([
            'const SCHEMA: &str = "drasi.computation.schema/v1";',
            'let key = "\\0computation:delivery:v1";',
            "// computation::v1 was the transitional namespace",
            "/// Every DrasiLib owns one ComputationGraph.",
            "let replayed = without_recomputation;",
            "fn drasi_plugin_telemetry_v1() {}",
            "use crate::otlp::proto::collector::trace::v1::Span;",
            "/// ```yaml",
            "/// computation: graph",
            "/// ```",
            "/// The computation graph.",
        ])
        self.assertEqual(words("src/lib.rs", text), [])

    def test_sink_and_bootstrapper_in_rust_identifiers_are_found(self):
        text = "\n".join([
            "struct HttpSinkFactory;",
            "fn add_graph_sink() {}",
            "const NETWORK_HTTP_SINK: &str = \"drasi.network/http-sink\";",
            "let sinks = Vec::new();",
            "struct FileBootstrapper;",
        ])
        self.assertEqual(
            words("src/lib.rs", text),
            ["HttpSinkFactory", "add_graph_sink", "NETWORK_HTTP_SINK", "sinks",
             "FileBootstrapper"],
        )
        self.assertEqual(
            violations("src/sink_delivery.rs", ""), [(0, "src/sink_delivery.rs")]
        )

    def test_reviewed_general_sinks_and_prose_are_allowed(self):
        text = "\n".join([
            "let writer = std::io::sink();",
            "pub type StatusSink = Arc<dyn Fn(Status)>;",
            "fn status_sink() {}",
            "struct ReplyStateSink;",
            "fn state_sink() {}",
            "// the old sink kind and its bootstrapper",
            'const KIND: &str = "a sink";',
            "struct Reaction;",
        ])
        self.assertEqual(words("src/lib.rs", text), [])
        self.assertEqual(words("ci/tool.py", "sink = 1\n"), [])

    def test_transitional_names_are_checked_only_in_rust(self):
        self.assertEqual(words("ci/tool.py", "computation = 'v1'\n"), [])
        self.assertEqual(words("Makefile", "computation::v1:\n"), [])
        self.assertEqual(
            words("lib/docs/developer-guide/stockroom/src/main.rs", "use computation::v1::*;"),
            [],
        )

    def test_transitional_rust_file_names_are_checked(self):
        self.assertEqual(
            violations("lib-integration-tests/tests/computation_qos.rs", ""),
            [(0, "lib-integration-tests/tests/computation_qos.rs")],
        )
        self.assertEqual(violations("lib/docs/computation-graph-usage.md", ""), [])

    def test_checked_files(self):
        self.assertTrue(checked("Makefile"))
        self.assertTrue(checked("components/sources/x/Cargo.toml"))
        self.assertTrue(checked("Dockerfile.cross-windows-gnu"))
        self.assertTrue(checked(".github/workflows/test.yml"))
        self.assertFalse(checked(".github/workflows/review.lock.yml"))
        self.assertFalse(checked("components/legacy/sources/x/src/lib.rs"))
        self.assertFalse(checked("ci/check_code_names.py"))
        self.assertFalse(checked("README.md"))

    def test_only_tracked_files_are_listed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            (root / "tracked.rs").write_text("fn f() {}\n")
            (root / "target-x").mkdir()
            (root / "target-x" / "untracked.rs").write_text("struct Native;\n")
            subprocess.run(["git", "add", "tracked.rs"], cwd=root, check=True)
            self.assertEqual(files(root), ["tracked.rs"])


if __name__ == "__main__":
    unittest.main()
