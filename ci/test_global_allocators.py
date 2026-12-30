# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

import unittest
from pathlib import Path

from check_global_allocators import violations


class GlobalAllocatorTests(unittest.TestCase):
    def test_comments_and_literals_are_not_declarations(self):
        source = '''
            //! See `#[global_allocator]`.
            /* #[global_allocator] */
            const EXAMPLE: &str = r#"#[global_allocator]"#;
        '''
        self.assertEqual(violations("src/lib.rs", source), [])

    def test_new_declarations_are_rejected_even_in_benchmarks(self):
        for attribute in (
            "#[global_allocator]",
            "#[ global_allocator ]",
            "#[cfg_attr(test, global_allocator)]",
        ):
            with self.subTest(attribute=attribute):
                source = f"{attribute}\nstatic ALLOC: Other = Other;"
                self.assertTrue(violations("benches/other.rs", source))

    def test_approval_is_bound_to_the_path_and_reviewed_implementation(self):
        path = "lib/benches/fast_path.rs"
        source = (Path(__file__).resolve().parents[1] / path).read_text()
        self.assertEqual(violations(path, source), [])
        self.assertTrue(violations("src/main.rs", source))
        for changed in (
            source.replace("System.alloc(layout)", "Other.alloc(layout)"),
            source.replace("Layout, System", "Layout, Other as System"),
            source.replace("= MeasuredSystem;", "= Other;"),
            source + "\n#[global_allocator]\nstatic SECOND: Other = Other;",
        ):
            self.assertTrue(violations(path, changed))
        self.assertEqual(violations(path, source + "\nfn unrelated() {}"), [])
