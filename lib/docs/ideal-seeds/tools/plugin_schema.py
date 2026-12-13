"""Combine seed.schema.json with plugins' configuration schemas into one schema.

Usage: plugin_schema.py <catalogue.json> [output.json]

The catalogue maps each plugin kind to the JSON Schema of its `config`, as the
plugins publish them (Drasi Server's GET /api/v1/plugins/computation returns
them as `configurationSchemas`). Keys may be `kind` or `kind@version`. The
combined schema checks each component's and store's `config` against the
schema of its `kind`, and refuses the settings DrasiLib fills from the seed
(plugins.yaml `derived`). Without an output path it prints the schema.
"""
import json, os, sys

import yaml

TOOLS = os.path.dirname(os.path.abspath(__file__))


def combine(base, catalogue, plugins):
    """The base seed schema with each catalogued kind's config schema in place of $defs/pluginConfigs."""
    schema = json.loads(json.dumps(base))
    branches = []
    for key, config_schema in sorted(catalogue.items()):
        kind = key.split("@", 1)[0]
        derived = (plugins.get(kind) or {}).get("derived", [])
        config = {"allOf": [config_schema]}
        if derived:
            config["allOf"].append({
                "not": {"anyOf": [{"required": [name]} for name in derived]},
                "errorMessage": f"DrasiLib fills {', '.join(derived)} from the seed; do not write them.",
            })
        branches.append({
            "if": {"required": ["kind"], "properties": {"kind": {"const": kind}}},
            "then": {"properties": {"config": config}},
        })
    schema["$defs"]["pluginConfigs"] = {
        "description": "Each plugin kind's config schema, from the plugins' published configuration schemas.",
        "allOf": branches,
    }
    return schema


if __name__ == "__main__":
    with open(os.path.join(TOOLS, "..", "seed.schema.json")) as base_file:
        base = json.load(base_file)
    with open(os.path.join(TOOLS, "plugins.yaml")) as plugins_file:
        plugins = yaml.safe_load(plugins_file)["kinds"]
    with open(sys.argv[1]) as catalogue_file:
        combined = combine(base, json.load(catalogue_file), plugins)
    text = json.dumps(combined, indent=2, ensure_ascii=False) + "\n"
    if len(sys.argv) > 2:
        with open(sys.argv[2], "w") as out:
            out.write(text)
    else:
        sys.stdout.write(text)
