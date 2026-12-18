"""Focused taxonomy and conversion checks; no plugin build or temporary files."""
import copy
import unittest

import convert
import plugin_schema
import validate


class TaxonomyTests(unittest.TestCase):
    def errors(self, doc, listed=()):
        return list(validate.SCHEMA.iter_errors(doc)) or validate.kinds(doc, set(listed)) + validate.links(doc)

    def test_role_qualified_application_and_state_store_references(self):
        doc = {
            "version": 1,
            "stateStores": {"durable": {"kind": "drasi.state-store/rocksdb"}},
            "defaults": {"stateStore": {"sources": "durable"}},
            "sources": {"feed": {"kind": "drasi.source/application", "stateStore": "durable"}},
            "reactions": {"log": {
                "kind": "drasi.reaction/application", "completion": "handled",
                "inputs": [{"from": "feed", "pipe": {"kind": "qos", "stateStore": "durable"}}],
            }},
        }
        self.assertEqual(self.errors(doc), [])
        doc["reactions"]["log"]["inputs"][0]["pipe"]["stateStore"] = "missing"
        self.assertIn("unknown store 'missing'", self.errors(doc)[0])
        doc["storage"] = {}
        self.assertTrue(list(validate.SCHEMA.iter_errors(doc)))

    def test_kind_grammar_and_section_roles_apply_to_custom_kinds(self):
        for kind in ["application", "drasi.query/indexed", "Acme.source/feed",
                     "acme_name.source/feed", "acme.source/bad--name"]:
            with self.subTest(kind=kind):
                self.assertTrue(self.errors({"version": 1, "sources": {"feed": {"kind": kind}}}))
        custom = "acme.source/feed"
        self.assertEqual(self.errors({"version": 1, "sources": {"feed": {"kind": custom}}}, [custom]), [])
        wrong = "acme.reaction/feed"
        errors = self.errors({"version": 1, "sources": {"feed": {"kind": wrong}}}, [wrong])
        self.assertIn("expected 'source'", errors[0])

    def test_application_resource_role_is_not_interchangeable(self):
        doc = {"version": 1, "secretStores": {"secrets": {"kind": "drasi.secret-store/application"}}}
        self.assertEqual(self.errors(doc), [])
        doc["secretStores"]["secrets"]["kind"] = "drasi.identity-provider/application"
        self.assertIn("expected 'secret-store'", self.errors(doc)[0])

    def test_current_definition_conversion_preserves_plugin_config(self):
        definition = {
            "version": 1, "instance": {"id": "test"},
            "sources": {"feed": {"kind": "drasi.source/mock", "config": {"storage": "plugin-owned"}}},
            "continuousModels": {"query": {
                "kind": "drasi.continuous-model/query",
                "inputs": [{"from": "feed", "config": {"pipeline": ["decode"]}}],
            }},
        }
        original = copy.deepcopy(definition)
        seed = convert.Seed("test")
        convert.convert_definition(seed, {"definition": definition, "predictableComponentIds": True})
        self.assertEqual(definition, original)
        self.assertEqual(seed.doc["sources"]["feed"]["config"], {"storage": "plugin-owned"})
        self.assertEqual(seed.doc["continuousModels"]["query"]["inputs"],
                         [{"from": "feed", "pipeline": ["decode"]}])
        self.assertFalse(seed.missing)
        self.assertIn("predictableComponentIds", seed.notes[0])
        definition["continuousModels"]["query"]["inputs"][0]["config"] = {"unmodelled": True}
        with self.assertRaisesRegex(ValueError, "no field"):
            convert.convert_definition(seed, {"definition": definition})

    def test_combined_schema_uses_canonical_plugin_kind(self):
        combined = plugin_schema.combine(validate.BASE_SCHEMA, {
            "drasi.continuous-model/query": {"type": "object"},
        }, validate.PLUGINS)
        checker = validate.jsonschema.Draft202012Validator(combined)
        doc = {"version": 1, "continuousModels": {"query": {
            "kind": "drasi.continuous-model/query", "inputs": ["feed"], "config": {"query": "RETURN 1"},
        }}}
        self.assertFalse(list(checker.iter_errors(doc)))
        doc["continuousModels"]["query"]["config"]["stream"] = "derived"
        self.assertTrue(list(checker.iter_errors(doc)))


if __name__ == "__main__":
    unittest.main()
