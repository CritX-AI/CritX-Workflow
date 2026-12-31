from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
import unittest

import runpy

# Load the adjacent script without relying on sys.path or writing bytecode.
trace = runpy.run_path(str(Path(__file__).with_name("check_trace.py")))
check, collect, definitions = (trace[name] for name in ("check", "collect", "definitions"))
RECORD, ROOT = trace["RECORD"], trace["ROOT"]


class TraceRefusals(unittest.TestCase):
    def test_duplicate_definition(self):
        record = (ROOT / RECORD).read_text(encoding="utf-8")
        row = next(line for line in record.splitlines() if line.startswith("| AC-"))
        with self.assertRaisesRegex(ValueError, "duplicate requirement"):
            definitions(record.replace(row, row + "\n" + row))
        heading = next(line for line in record.splitlines() if line.startswith("### DD-"))
        with self.assertRaisesRegex(ValueError, "duplicate decision"):
            definitions(record.replace(heading, heading + "\n" + heading))

    def test_missing_or_misdirected_links(self):
        modules = {"decision": {"crate::model"}}
        criteria = {"example": ("decision", "`crate::suite::case` checks the selected bytes.")}
        module = ("Implements", "decision", "crate::model")
        test = ("Verifies", "example", "crate::suite::case")
        for links, reason in [([module, ("Verifies", "missing", test[2])], "undefined"),
                              ([test], "module tags"), ([module], "verifying test"),
                              ([module, (*test[:2], "crate::other::case")], "verifying test")]:
            with self.subTest(links=links), redirect_stdout(StringIO()), self.assertRaisesRegex(ValueError, reason):
                check(modules, criteria, links, {})
        reason = "Not traced in this repository: `crate::suite::case` does not set the field."
        with redirect_stdout(StringIO()), self.assertRaisesRegex(ValueError, "verifying test"):
            check(modules, {"example": ("decision", reason)}, [module, test], {})

    def test_suite_tags_and_scoped_lists(self):
        suite = Path("crates/pkg/tests/views.rs")
        body = ("//! Read-only examples. Verifies: DD-06.\n"
                "//! Verifies: AC-04-3, AC-06-1 (storage and capture only).\n"
                'const SAMPLE: &str = r#"\n#[test]\nfn fake() {}"#;\n'
                '#[tokio::test(flavor = "multi_thread", worker_threads = 2)]\n'
                '#[ignore = "needs an isolated database"]\nasync fn capture() {}')
        links = list(collect("pkg", suite, body))
        self.assertEqual(links, [
            ("Verifies", "DD-06", "pkg::views"),
            ("Verifies", "AC-04-3", "pkg::views::capture (storage and capture only)"),
            ("Verifies", "AC-06-1", "pkg::views::capture (storage and capture only)"),
        ])
        with self.assertRaisesRegex(ValueError, "individual test"):
            list(collect("pkg", suite, body + "\n#[test]\nfn other() {}"))
        with self.assertRaisesRegex(ValueError, "no tests"):
            list(collect("pkg", suite, "//! Verifies: DD-06.\nfn helper() {}"))

    def test_limit_belongs_to_its_test_and_decision_to_its_suite(self):
        decisions = {"DD-02": {"pkg"}}
        suites = {"DD-02": "pkg::model"}
        row = "`pkg::model::save` (model) and `pkg::studio::save` exercise different inputs."
        criteria = {"AC-02-1": ("DD-02", row)}
        links = [("Implements", "DD-02", "pkg"), ("Verifies", "DD-02", "pkg::model"),
                 ("Verifies", "AC-02-1", "pkg::model::save (model)"),
                 ("Verifies", "AC-02-1", "pkg::studio::save")]
        with redirect_stdout(StringIO()):
            check(decisions, criteria, links, suites)
            for bad in (row.replace(" (model)", ""), row.replace("(model)", "(studio)"),
                        "`pkg::model::save` and `pkg::studio::save` (model)"):
                with self.subTest(bad=bad), self.assertRaisesRegex(ValueError, "verifying test"):
                    check(decisions, {"AC-02-1": ("DD-02", bad)}, links, suites)
            with self.assertRaisesRegex(ValueError, "decision verification"):
                check(decisions, criteria, links, {"DD-02": "pkg::other"})

    def test_tag_on_helper_is_not_the_next_test(self):
        body = "/// Verifies: example\nfn helper() {}\n#[test]\nfn case() {}"
        with self.assertRaisesRegex(ValueError, "expected a tagged test"):
            list(collect("crate", Path("crates/crate/tests/suite.rs"), body))

    def test_unsupported_placements_report_file_and_line(self):
        for file, body, line, reason in (
            ("crates/pkg/tests/suite.rs", "//! Implements: DD-01", 1, "unsupported Implements"),
            ("crates/pkg/src/lib.rs", "/// Implements: DD-01", 1, "unsupported Implements"),
            ("crates/pkg/tests/suite.rs", "    /// Verifies: AC-01-3", 1, "unsupported Verifies"),
            ("crates/pkg/src/lib.rs", "//! Implements: DD-01 Verifies: AC-01-3", 1, "mixed tag kinds"),
            ("fuzz/build.rs", "fn main() {} // Verifies: AC-01-3", 1, "unsupported Verifies"),
            ("crates/pkg/proofs/kani/lib.rs", "/// Verifies: AC-01-3", 1, "unsupported Verifies"),
            ("example.rs", "/** outer /* nested */\n/// Verifies: AC-01-3\n*/", 2, "unsupported Verifies"),
            ("example.rs", "/*! Implements: DD-01 */", 1, "unsupported Implements"),
            ("example.rs", '#![doc = r#\"line one\n//! Implements: DD-01\"#]', 2, "unsupported Implements"),
            ("example.rs", '#[cfg_attr(test, doc = \"Verifies: AC-01-3\")]', 1, "unsupported Verifies"),
            ("example.rs", '#[doc = stringify!(Verifies: AC-01-3)]', 1, "unsupported Verifies"),
            ("crates/pkg/src/lib.rs", "mod nested {\n//! Implements: DD-01\n}", 2, "unsupported Implements"),
        ):
            with self.subTest(file=file, body=body), self.assertRaises(ValueError) as error:
                list(collect("pkg", Path(file), body))
            suffix = " placement" if reason.startswith("unsupported") else ""
            self.assertEqual(str(error.exception), f"{file}:{line}: {reason}{suffix}")

    def test_literal_is_not_a_tag(self):
        body = '//! Implements: DD-04\nconst TEXT: &str = r#"example:\n//! Implements: DD-01"#;'
        self.assertEqual(list(collect("pkg", Path("crates/pkg/src/model.rs"), body)),
                         [("Implements", "DD-04", "pkg::model")])

    def test_block_and_attribute_docs(self):
        for doc in ('/*! Implements: DD-01 */', '#![doc = r#"Implements: DD-01"#]'):
            self.assertEqual(list(collect("pkg", Path("crates/pkg/src/model.rs"), doc)),
                             [("Implements", "DD-01", "pkg::model")])
        for doc in ('/**\n * Verifies: AC-01-3\n */', '#[doc = "Verifies: AC-01-3"]'):
            body = doc + "\n#[test]\nfn case() {}"
            self.assertEqual(list(collect("pkg", Path("crates/pkg/tests/suite.rs"), body)),
                             [("Verifies", "AC-01-3", "pkg::suite::case")])

    def test_multiline_attribute_on_test(self):
        body = (
            '/// Verifies: AC-01-3\n'
            '#[test]\n'
            '#[expect(\n'
            '    clippy::unwrap_used,\n'
            '    reason = "J-TEST: fixture assertion [ok]"\n'
            ')]\n'
            'fn case() {}'
        )
        self.assertEqual(list(collect("pkg", Path("crates/pkg/tests/suite.rs"), body)),
                         [("Verifies", "AC-01-3", "pkg::suite::case")])

    def test_nested_bracket_and_multiline_attributes_on_test(self):
        body = (
            '/// Verifies: AC-01-3\n'
            '#[test]\n'
            '#[doc = include_str!["case.md"]]\n'
            '#[expect(\n'
            '    clippy::unwrap_used,\n'
            '    reason = "J-TEST: fixture assertion [ok]"\n'
            ')]\n'
            'fn case() {}'
        )
        self.assertEqual(list(collect("pkg", Path("crates/pkg/tests/suite.rs"), body)),
                         [("Verifies", "AC-01-3", "pkg::suite::case")])

    def test_helper_with_test_attr_in_doc_string_is_rejected(self):
        body = (
            '/// Verifies: AC-01-3\n'
            '#[doc = "Example:\n#[test]\nfn example() {}\n"]\n'
            'fn helper() {}\n'
            '#[test]\n'
            'fn example() {}'
        )
        with self.assertRaisesRegex(ValueError, "expected a tagged test"):
            list(collect("pkg", Path("crates/pkg/tests/suite.rs"), body))


if __name__ == "__main__":
    unittest.main()
