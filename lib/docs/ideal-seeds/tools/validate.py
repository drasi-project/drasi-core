"""Validate DrasiLib seed files: seed.schema.json checks each file's structure, then this checks what refers to what.

Usage: validate.py <seed root> [--plugins <catalogue.json>]
With --plugins, each component's and store's config is also checked against its plugin's schema
(see plugin_schema.py).
"""
import glob, json, os, re, sys, yaml

import jsonschema

import plugin_schema

TOOLS = os.path.dirname(os.path.abspath(__file__))
with open(os.path.join(TOOLS, "..", "seed.schema.json")) as schema_file:
    BASE_SCHEMA = json.load(schema_file)
SCHEMA = jsonschema.Draft202012Validator(BASE_SCHEMA)
with open(os.path.join(TOOLS, "plugins.yaml")) as catalogue_file:
    PLUGINS = yaml.safe_load(catalogue_file)["kinds"]
RENAMED = {old: kind for kind, entry in PLUGINS.items() for old in entry.get("replaces", [])}

SECTIONS = ["sources", "bootstrapProviders", "continuousModels", "reactions", "services"]
RESOURCE_SECTIONS = ["stateStores", "secretStores", "identityProviders"]
ROLES = dict(zip(SECTIONS + RESOURCE_SECTIONS, [
    "source", "bootstrap-provider", "continuous-model", "reaction", "service",
    "state-store", "secret-store", "identity-provider",
]))
NOT_PRODUCERS = {"reactions", "bootstrapProviders", "services"}
ENV_NAME = re.compile(r"^env(?:-json)?:([A-Za-z_][A-Za-z0-9_]*)(:?[-+](.*))?$", re.S)
SECRET_NAME = re.compile(r"^secret(?:-json)?:[A-Za-z0-9_./-]+$")
PARAM_NAME = re.compile(r"^param:([A-Za-z_][A-Za-z0-9_]*)$")


def references(text):
    """Yield (reference body, problem) for each ${...} in text, honouring nesting and $${ escapes."""
    i = 0
    while True:
        i = text.find("${", i)
        if i < 0:
            return
        if i > 0 and text[i - 1] == "$":
            i += 2
            continue
        if text[i + 2:i + 3] == "{":
            i += 3
            continue
        depth, j = 1, i + 2
        while j < len(text) and depth:
            if text.startswith("${", j):
                depth += 1
                j += 2
                continue
            if text[j] == "}":
                depth -= 1
            j += 1
        if depth:
            yield text[i:], "unterminated reference"
            return
        body = text[i + 2:j - 1]
        m = ENV_NAME.match(body)
        if m:
            for nested, problem in references(m.group(3) or ""):
                if problem:
                    yield nested, problem
        elif PARAM_NAME.match(body) or body == "seed:dir":
            yield body, None
        elif not SECRET_NAME.match(body):
            yield body, "bad reference"
        i = j


def own_message(error):
    """The schema's own message for an error: patternErrorMessage or errorMessage, as VS Code-family editors read them."""
    schema = error.schema if isinstance(error.schema, dict) else {}
    if error.validator == "pattern" and "patternErrorMessage" in schema:
        return schema["patternErrorMessage"]
    return schema.get("errorMessage")


def explain(error):
    """Where a schema error is and what is wrong, preferring the schema's own message."""
    if not own_message(error):
        error = jsonschema.exceptions.best_match([error])
    where = "/".join(str(part) for part in error.absolute_path) or "(root)"
    message = own_message(error)
    if message is None:
        return f"{where}: {error.message}"
    if isinstance(error.instance, (str, int, float)):
        return f"{where}: {error.instance!r}: {message}"
    return f"{where}: {message}"


def strings(value):
    if isinstance(value, str):
        yield value
    elif isinstance(value, dict):
        for v in value.values():
            yield from strings(v)
    elif isinstance(value, list):
        for v in value:
            yield from strings(v)


def header_kinds(path):
    """Kinds a seed's header says drasi-core has no plugin for, or the app builds itself."""
    listed, collecting = set(), False
    with open(path) as seed:
        for line in seed:
            if not line.startswith("#"):
                break
            m = re.match(r"# (No plugin yet|App plugin)[^:]*: (.*)", line)
            if m or (collecting and line.startswith("#   ")):
                text = m.group(2) if m else line[1:]
                listed |= {k.strip() for k in re.split(r"[,;]", text) if k.strip()}
                collecting = True
            else:
                collecting = False
    return listed


def kinds(doc, listed):
    """Each kind must match its section's role, including application and header-listed kinds."""
    errors = []
    for section in SECTIONS + RESOURCE_SECTIONS:
        for name, entry in (doc.get(section) or {}).items():
            kind = entry.get("kind")
            where = f"{section}.{name}"
            role = kind.partition(".")[2].partition("/")[0]
            if role != ROLES[section]:
                errors.append(f"{where}: '{kind}' has role '{role}', expected '{ROLES[section]}'")
                continue
            if kind == f"drasi.{ROLES[section]}/application":
                continue
            if kind in RENAMED:
                errors.append(f"{where}: kind '{kind}' is now '{RENAMED[kind]}'")
            elif kind in PLUGINS:
                if PLUGINS[kind]["role"] != section:
                    errors.append(f"{where}: '{kind}' belongs in {PLUGINS[kind]['role']}")
                config = entry.get("config") or {}
                for key in PLUGINS[kind].get("derived", []):
                    if key in config:
                        errors.append(f"{where}: config.{key} is filled by DrasiLib from the seed")
            elif kind not in listed:
                errors.append(f"{where}: '{kind}' is not a drasi-core plugin; list it under 'No plugin yet' or 'App plugin'")
    return errors


def links(doc):
    """The rules a schema cannot express: names, stores, providers and inputs that refer to one another."""
    errors = []
    err = errors.append
    instance = doc.get("instance") or {}
    stores = {"memory"} | set(doc.get("stateStores") or {})
    identities = set(doc.get("identityProviders") or {})
    secret_stores = set(doc.get("secretStores") or {})
    parameters = doc.get("parameters") or {}
    components = {}
    for section in SECTIONS:
        for name, component in (doc.get(section) or {}).items():
            if name in components:
                err(f"duplicate component name '{name}'")
            components[name] = (section, component)

    def role(name):
        return components.get(name, (None,))[0]

    def check_stores(where, choice):
        for store in choice.values() if isinstance(choice, dict) else [choice] if choice else []:
            if store not in stores:
                err(f"{where}: unknown store '{store}'")

    def check_provider(where, bootstrap):
        provider = bootstrap.get("provider") if isinstance(bootstrap, dict) else None
        if provider is not None and role(provider) != "bootstrapProviders":
            err(f"{where}: '{provider}' is not a bootstrap provider")

    def check_pipe(where, pipe):
        if isinstance(pipe, dict):
            check_stores(f"{where} pipe", pipe.get("stateStore"))

    check_stores("defaults.stateStore", (doc.get("defaults") or {}).get("stateStore"))
    graph = {}
    for name, (section, component) in components.items():
        where = f"{section}.{name}"
        if "id" in component and not instance.get("allowExternalComponentIds"):
            err(f"{where}: a fixed id needs instance.allowExternalComponentIds")
        check_stores(where, component.get("stateStore"))
        if "identity" in component and component["identity"] not in identities:
            err(f"{where}: unknown identity provider '{component['identity']}'")
        bootstrap = component.get("bootstrap")
        check_provider(where, bootstrap)
        if isinstance(bootstrap, dict):
            check_pipe(f"{where} bootstrap", bootstrap.get("pipe"))
        for control in component.get("controlInputs") or []:
            if control not in components:
                err(f"{where}: control input '{control}' does not exist")
            elif control == name:
                err(f"{where}: controls itself")
        outputs = (component.get("config") or {}).get("outputs")
        if component.get("kind") != f"drasi.{ROLES[section]}/application" and isinstance(outputs, dict):
            for alias, target in outputs.items():
                if isinstance(target, dict) and target.get("component") not in components:
                    err(f"{where}: config.outputs.{alias} names unknown component '{target.get('component')}'")
        inputs = component.get("inputs")
        if isinstance(inputs, dict):
            entries = [entry for listed in inputs.values() for entry in listed]
        else:
            # '*' and references are resolved when the seed is applied.
            entries = inputs if isinstance(inputs, list) else []
        declared = (component.get("config") or {}).get("middleware")
        middleware = {m.get("name") for m in declared if isinstance(m, dict)} if isinstance(declared, list) else set()
        graph[name] = []
        for entry in entries:
            if isinstance(entry, dict):
                check_provider(where, entry.get("bootstrap"))
                check_pipe(where, entry.get("pipe"))
                for step in entry.get("pipeline") or []:
                    if step not in middleware:
                        err(f"{where}: pipeline step '{step}' is not in its config.middleware")
                if "select" in entry:
                    for excluded in entry.get("except") or []:
                        if excluded not in components:
                            err(f"{where}: except names unknown component '{excluded}'")
                    continue
                source = entry["from"]
            else:
                source = entry.partition(".")[0]
            if source not in components:
                err(f"{where}: input '{source}' does not exist")
            elif role(source) in NOT_PRODUCERS:
                err(f"{where}: input '{source}' is a {role(source)[:-1]}, not a producer")
            elif source == name:
                err(f"{where}: reads its own output")
            else:
                graph[name].append(source)

    state, cycles = {}, []

    def visit(node, trail):
        state[node] = 1
        for nxt in graph.get(node, []):
            if state.get(nxt) == 1:
                cycles.append(" -> ".join(trail + [nxt]))
            elif not state.get(nxt):
                visit(nxt, trail + [nxt])
        state[node] = 2

    for node in graph:
        if not state.get(node):
            visit(node, [node])
    for cycle in cycles:
        err(f"cycle: {cycle}")

    for text in strings({k: v for k, v in doc.items() if k != "parameters"}):
        for reference, problem in references(text):
            if problem == "unterminated reference":
                err(f"{problem}: '{reference}'")
            elif problem:
                err(f"{problem}: '${{{reference}}}'")
            elif reference.startswith("param:") and reference[6:] not in parameters:
                err(f"undeclared parameter '{reference[6:]}'")
            elif reference.startswith(("secret:", "secret-json:")):
                name = reference.split(":", 1)[1]
                store, _, _ = name.rpartition("/")
                if store and secret_stores and store not in secret_stores:
                    err(f"'${{{reference}}}' names unknown secret store '{store}'")
                if not store and len(secret_stores) > 1:
                    err(f"'${{{reference}}}' must name one of the secret stores {sorted(secret_stores)}")
    return errors


def check(path, schema=SCHEMA):
    try:
        with open(path) as seed:
            doc = yaml.safe_load(seed)
    except yaml.YAMLError as error:
        return [f"YAML: {error}"], {}
    errors = [f"schema: {explain(error)}" for error in schema.iter_errors(doc)]
    if errors:
        return errors, {}
    return kinds(doc, header_kinds(path)) + links(doc), {s: len(doc.get(s) or {}) for s in SECTIONS}


if __name__ == "__main__":
    root = sys.argv[1]
    schema = SCHEMA
    if "--plugins" in sys.argv:
        with open(sys.argv[sys.argv.index("--plugins") + 1]) as catalogue:
            combined = plugin_schema.combine(BASE_SCHEMA, json.load(catalogue), PLUGINS)
        schema = jsonschema.Draft202012Validator(combined)
    files = sorted(p for p in glob.glob(root + "/**/*.yaml", recursive=True) if "/tools/" not in p)
    failed, totals = 0, {s: 0 for s in SECTIONS}
    for path in files:
        errors, stats = check(path, schema)
        for s, n in stats.items():
            totals[s] += n
        if errors:
            failed += 1
            print(f"FAIL {path.replace(root + '/', '')}")
            for e in errors:
                print(f"     {e}")
    print(f"{len(files)} files, {failed} failing; components: {totals}")
    sys.exit(1 if failed else 0)
