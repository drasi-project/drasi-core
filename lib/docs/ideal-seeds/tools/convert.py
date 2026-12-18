"""Convert Drasi Server / tutorial YAML configs into ideal DrasiLib seed files.

Plugin settings are copied as each example writes them; graph-level settings
(inputs, bootstrap, storage, capacities, autoStart, ids) move into the seed
format's own fields. Server-only settings are listed in each file's header.
"""
import json, os, re, sys, uuid, yaml
from pathlib import Path

SEEDS = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ROOT = str(Path(SEEDS).parents[3]) + "/"  # the workspace containing all three repositories
OUT = SEEDS + "/"

with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "plugins.yaml")) as _catalogue:
    PLUGINS = yaml.safe_load(_catalogue)["kinds"]
RENAMED = {old: kind for kind, entry in PLUGINS.items() for old in entry.get("replaces", [])}
QUERY = "drasi.continuous-model/query"
SOURCE_KINDS = {
    "postgres": "drasi.source/postgres-changes", "mysql": "drasi.source/mysql-changes",
    "http": "drasi.source/http", "grpc": "drasi.source/grpc",
    "otel": "drasi.source/otel", "mock": "drasi.source/mock",
    "kubernetes": "drasi.source/kubernetes-changes",
}
BOOTSTRAP_KINDS = {
    "postgres": "drasi.bootstrap-provider/postgres-snapshot", "mysql": "drasi.bootstrap-provider/mysql-snapshot",
    "http": "drasi.bootstrap-provider/http", "scriptfile": "drasi.bootstrap-provider/script-file",
    "kubernetes": "drasi.bootstrap-provider/kubernetes-snapshot",
}
REACTION_KINDS = {
    "log": "drasi.reaction/log", "http": "drasi.reaction/http",
    "http-adaptive": "drasi.reaction/http", "sse": "drasi.reaction/sse",
    "grpc": "drasi.reaction/grpc", "grpc-adaptive": "drasi.reaction/grpc",
    "profiler": "drasi.reaction/profiler", "dashboard": "drasi.reaction/dashboard",
}
TIMEOUTS = ("activation", "startup", "shutdown", "construction", "resourceConstruction", "cleanup")
MIB = 1024 * 1024
SERVER_KEYS = {"apiVersion", "host", "port", "logLevel", "persistConfig", "enableUi", "autoInstallPlugins",
               "plugins", "pluginRegistry", "verifyPlugins", "hotReloadPlugins", "hotReloadDebounceMs",
               "corsAllowedOrigins", "telemetry", "instances"}
SOLUTION_KEYS = {"name", "description", "version", "author", "license", "defaultInstanceId"}

ENV = re.compile(r"\$\{([A-Za-z_][A-Za-z0-9_]*)(:-[^}]*)?\}")


def is_uuid(value):
    try:
        uuid.UUID(str(value))
        return True
    except ValueError:
        return False


def refs(value):
    """Rewrite environment and secret references into the seed format's syntax."""
    if isinstance(value, str):
        return ENV.sub(lambda m: "${env:" + m.group(1) + (m.group(2) or "") + "}", value)
    if isinstance(value, dict):
        kind = value.get("kind")
        if kind == "EnvironmentVariable" and "name" in value and set(value) <= {"kind", "name", "default"}:
            default = value.get("default")
            return "${env:" + value["name"] + (f":-{default}" if default is not None else "") + "}"
        if kind == "Secret" and "name" in value and set(value) <= {"kind", "name"}:
            return "${secret:" + value["name"] + "}"
        if set(value) == {"Literal"}:
            return refs(value["Literal"])
        if set(value) == {"Reference"} and isinstance(value["Reference"], dict):
            key = value["Reference"].get("key", "")
            scheme, _, name = key.partition(":")
            return "${secret:" + name + "}" if scheme == "secret" else "${env:" + name + "}"
        return {k: refs(v) for k, v in value.items()}
    if isinstance(value, list):
        return [refs(v) for v in value]
    return value


class Seed:
    def __init__(self, origin):
        self.origin = origin
        self.doc = {"version": 1}
        self.notes = []
        self.missing = set()
        self.renamed = set()
        self.names = {}

    def section(self, name):
        return self.doc.setdefault(name, {})

    def kind(self, kind):
        if kind in RENAMED:
            self.renamed.add(f"{kind} is now {RENAMED[kind]}")
            kind = RENAMED[kind]
        application = kind.startswith("drasi.") and kind.endswith("/application")
        if kind not in PLUGINS and not application:
            self.missing.add(kind)
        return kind

    def name(self, reference):
        if isinstance(reference, dict):
            reference = reference.get("id") or reference.get("component") or reference.get("name")
        return self.names.get(reference, reference)


def ordered(component):
    order = ["kind", "version", "id", "description", "autoStart", "inputs", "bootstrap", "stateStore",
             "identity", "config"]
    return {k: component[k] for k in order if k in component} | {k: v for k, v in component.items() if k not in order}


def convert_input(seed, item):
    if isinstance(item, str):
        return seed.name(item)
    if set(item) == {"id"}:
        return seed.name(item["id"])
    entry = {"from": seed.name(item.get("component") or item.get("id"))}
    for key in ("port", "nodes", "relations", "pipeline"):
        if item.get(key):
            entry[key] = item[key]
    if item.get("enableBootstrap") is False:
        entry["bootstrap"] = False
    return entry["from"] if len(entry) == 1 else entry


def storage_key(instance_id):
    return re.sub(r"[^A-Za-z0-9_.-]", "_", str(instance_id))


def convert_simple(seed, inst, solution=False):
    for section in ("sources", "queries", "reactions"):
        for c in inst.get(section) or []:
            n = c.get("name") or c.get("id")
            seed.names[n] = n
            if c.get("id"):
                seed.names[c["id"]] = n
    instance = {}
    instance_id = inst.get("defaultInstanceId") if solution else inst.get("id")
    if instance_id:
        instance["id"] = refs(instance_id)
    pinned = any(is_uuid(c.get("id")) for s in ("sources", "queries", "reactions") for c in inst.get(s) or [])
    if pinned:
        instance["allowExternalComponentIds"] = True
    for name in TIMEOUTS:
        if f"{name}TimeoutSecs" in inst:
            instance[f"{name}TimeoutMs"] = inst[f"{name}TimeoutSecs"] * 1000
        if f"{name}TimeoutMs" in inst:
            instance[f"{name}TimeoutMs"] = inst[f"{name}TimeoutMs"]
    if instance:
        seed.doc["instance"] = instance
    defaults, storage = {}, {}
    if inst.get("persistIndex"):
        config = {"path": f"./data/{storage_key(refs(instance_id))}/index"}
        if inst.get("enableArchive"):
            config["enableArchive"] = True
        if inst.get("memoryBudgetMiB"):
            config["memoryBudgetBytes"] = inst["memoryBudgetMiB"] * MIB
        storage["indexes"] = {"kind": "drasi.state-store/rocksdb", "config": config}
    elif inst.get("memoryBudgetMiB"):
        seed.notes.append(f"memoryBudgetMiB={inst['memoryBudgetMiB']} is set but persistIndex is off; "
                          "Drasi Server applies the budget only to RocksDB indexes.")
    if inst.get("stateStore"):
        seed.notes.append(f"Dropped the {inst['stateStore'].get('kind')} state store for sources and reactions: "
                          "drasi-core has no plugin for it; each plugin keeps its state in its component's store.")
    if "indexes" in storage:
        defaults["stateStore"] = {"continuousModels": "indexes"}
    dropped = [k for k in ("defaultPriorityQueueCapacity", "defaultDispatchBufferCapacity") if k in inst]
    if dropped:
        seed.notes.append("Dropped " + ", ".join(dropped) + ": they size the configured-query queues, which "
                          "drasi.continuous-model/query does not have; pipe capacities (defaults.pipeCapacity) bound its inputs.")
    if defaults:
        seed.doc["defaults"] = defaults
    if storage:
        seed.doc["stateStores"] = storage
    if inst.get("identityProviders"):
        for ip in inst["identityProviders"]:
            ip = dict(ip)
            n = ip.pop("id", None) or ip.pop("name")
            seed.section("identityProviders")[n] = {"kind": seed.kind(ip.pop("kind")), "config": refs(ip)}
    for bp in inst.get("bootstrapProviders") or []:
        bp = dict(bp)
        n = bp.pop("id", None) or bp.pop("name")
        seed.section("bootstrapProviders")[n] = {"kind": seed.kind(BOOTSTRAP_KINDS.get(bp["kind"], bp["kind"])),
                                                 "config": refs({k: v for k, v in bp.items() if k != "kind"})}
    for s in inst.get("sources") or []:
        n = s.get("name") or s.get("id")
        c = {"kind": seed.kind(SOURCE_KINDS.get(s["kind"], s["kind"]))}
        if is_uuid(s.get("id")):
            c["id"] = s["id"]
        if s.get("autoStart") is False:
            c["autoStart"] = False
        bp = s.get("bootstrapProvider")
        if bp:
            provider = f"{n}-bootstrap"
            config = {k: v for k, v in bp.items() if k != "kind"}
            entry = {"kind": seed.kind(BOOTSTRAP_KINDS.get(bp["kind"], bp["kind"]))}
            if config:
                entry["config"] = refs(config)
            seed.section("bootstrapProviders")[provider] = entry
            c["bootstrap"] = {"provider": provider}
        config = {k: v for k, v in s.items() if k not in ("id", "name", "kind", "autoStart", "bootstrapProvider")}
        if config:
            c["config"] = refs(config)
        seed.section("sources")[n] = ordered(c)
    for q in inst.get("queries") or []:
        n = q.get("name") or q.get("id")
        t = {"kind": QUERY}
        if is_uuid(q.get("id")):
            t["id"] = q["id"]
        if q.get("autoStart") is False:
            t["autoStart"] = False
        t["inputs"] = [convert_input(seed, i) for i in q.get("inputs") or q.get("sources") or []]
        if q.get("enableBootstrap") is False:
            t["bootstrap"] = "none"
        elif q.get("bootstrapProvider"):
            t["bootstrap"] = {"provider": seed.name(q["bootstrapProvider"])}
        backend = q.get("storageBackend")
        if backend:
            t["stateStore"] = backend["kind"] if set(backend) == {"kind"} else refs(backend)
        config = {"query": refs(q["query"])}
        if str(q.get("queryLanguage", "Cypher")).lower() == "gql":
            config["language"] = "gql"
        if q.get("joins"):
            config["joins"] = q["joins"]
        if q.get("result"):
            config["result"] = q["result"]
        if q.get("middleware"):
            config["middleware"] = [refs(m) for m in q["middleware"]]
        if q.get("recoveryPolicy"):
            config["recovery"] = q["recoveryPolicy"]
        if "outboxCapacity" in q:
            config["outboxCapacity"] = refs(q["outboxCapacity"])
        dropped = [k for k in ("priorityQueueCapacity", "dispatchBufferCapacity", "dispatchMode",
                               "bootstrapTimeoutSecs", "bootstrapTimeoutMs") if k in q]
        if dropped:
            seed.notes.append(f"{n}: dropped " + ", ".join(dropped) + "; drasi.continuous-model/query has no such settings "
                              "(its inputs are bounded by their pipes).")
        t["config"] = config
        seed.section("continuousModels")[n] = ordered(t)
    for r in inst.get("reactions") or []:
        n = r.get("name") or r.get("id")
        x = {"kind": seed.kind(REACTION_KINDS.get(r["kind"], r["kind"]))}
        if is_uuid(r.get("id")):
            x["id"] = r["id"]
        if r.get("autoStart") is False:
            x["autoStart"] = False
        x["inputs"] = [seed.name(q) for q in r.get("queries") or []]
        config = {k: v for k, v in r.items() if k not in ("id", "name", "kind", "autoStart", "queries")}
        if r["kind"] in ("http-adaptive", "grpc-adaptive"):
            seed.notes.append(f"{n}: the example's '{r['kind']}' reaction is the "
                              f"{x['kind']} with adaptive batching; its adaptive* settings are copied as written.")
        if config:
            x["config"] = refs(config)
        seed.section("reactions")[n] = ordered(x)


# ---------------------------------------------------------------- canonical
def convert_canonical(seed, inst):
    definition = inst["computation"]["definition"]
    by_id = {}
    for c in definition["components"]:
        cid = c["descriptor"]["id"]
        by_id[cid if isinstance(cid, str) else json.dumps(cid, sort_keys=True)] = c["name"]
    key = lambda e: by_id.get(e if isinstance(e, str) else json.dumps(e, sort_keys=True), e)
    for r in inst.get("reactions") or []:
        n = r.get("name") or r.get("id")
        seed.names[n] = n
        if r.get("id"):
            seed.names[r["id"]] = n
    for cid, n in by_id.items():
        seed.names[cid] = n
    edges = []
    for collection in ("relationships", "boundary_relationships"):
        for r in definition.get(collection) or []:
            f, t = r["definition"]["from"], r["definition"]["to"]
            edges.append((key(f["component"]), f["port"], key(t["component"]), t["port"], r))
    internal = set()
    instance = {"id": refs(inst.get("id"))}
    seed.doc["instance"] = instance
    if inst.get("persistIndex"):
        seed.doc["stateStores"] = {"indexes": {"kind": "drasi.state-store/rocksdb",
                                           "config": {"path": f"./data/{storage_key(inst.get('id'))}/index"}}}
        seed.doc["defaults"] = {"stateStore": {"continuousModels": "indexes"}}
    for c in definition["components"]:
        spec = c["construction"].get("Factory") or {}
        impl = spec.get("implementation", {}).get("name", "?")
        config = refs(spec.get("configuration") or {})
        n, role = c["name"], c.get("role")
        if impl == "drasi/query-results-outlet":
            internal.add(n)
            continue
        if isinstance(config, dict):
            config.pop("stream", None)
        if role == "Source":
            entry = {"kind": seed.kind(impl)}
            providers = [e[0] for e in edges if e[2] == n and e[3] == "bootstrap"]
            if providers:
                entry["bootstrap"] = {"provider": providers[0]}
            if config:
                entry["config"] = config
            seed.section("sources")[n] = ordered(entry)
        elif role == "BootstrapProvider":
            entry = {"kind": seed.kind(impl)}
            if config:
                entry["config"] = config
            seed.section("bootstrapProviders")[n] = entry
        elif seed.kind(impl) == QUERY:
            execution = config.pop("execution", {}) if isinstance(config, dict) else {}
            entry = {"kind": QUERY, "inputs": []}
            for i in execution.get("inputs") or []:
                entry["inputs"].append(convert_input(seed, i))
            if not entry["inputs"]:
                entry["inputs"] = [e[0] for e in edges if e[2] == n and e[3] != "bootstrap"]
            if config.pop("bootstrap", None) is False:
                entry["bootstrap"] = "none"
            outbox = config.pop("outbox_capacity", config.pop("outboxCapacity", None))
            q = {"query": config.pop("query")}
            if str(config.pop("language", "cypher")).lower() == "gql":
                q["language"] = "gql"
            if execution.get("joins"):
                q["joins"] = execution["joins"]
            if execution.get("middleware"):
                q["middleware"] = execution["middleware"]
            for derived in PLUGINS[QUERY]["derived"]:
                config.pop(derived, None)
            q |= config
            if outbox not in (None, 1000):
                q["outboxCapacity"] = outbox
            entry["config"] = q
            seed.section("continuousModels")[n] = ordered(entry)
        else:
            entry = {"kind": seed.kind(impl)}
            inputs = [e[0] for e in edges if e[2] == n and e[3] != "bootstrap"]
            if inputs:
                entry["inputs"] = inputs
            if config:
                entry["config"] = config
            section = "continuousModels" if role == "continuousModel" else "reactions" if role in ("Sink", "Reaction") else "sources"
            seed.section(section)[n] = ordered(entry)
    for r in inst.get("reactions") or []:
        n = r.get("name") or r.get("id")
        x = {"kind": seed.kind(REACTION_KINDS.get(r["kind"], r["kind"]))}
        if r.get("autoStart") is False:
            x["autoStart"] = False
        x["inputs"] = [seed.name(q) for q in r.get("queries") or []]
        config = {k: v for k, v in r.items() if k not in ("id", "name", "kind", "autoStart", "queries")}
        if config:
            x["config"] = refs(config)
        seed.section("reactions")[n] = ordered(x)
    if internal:
        seed.notes.append("Dropped Drasi Server's generated plumbing: " + ", ".join(sorted(internal)) +
                          " (query-results outlet), and its generated progress, index and catalog resources.")


def solution_parameters(text):
    catalog = {}
    for line in text.splitlines():
        code, _, comment = line.partition(" #")
        for name, default in re.findall(r"\$\{([A-Za-z_][A-Za-z0-9_]*)(?::-([^}]*))?\}", code):
            entry = catalog.setdefault(name, {})
            if default:
                entry["default"] = yaml.safe_load(default)
            if comment.strip() and "description" not in entry:
                entry["description"] = comment.strip()
    return catalog


def use_parameters(value, names):
    if isinstance(value, str):
        return re.sub(r"\$\{env:([A-Za-z_][A-Za-z0-9_]*)(?::-[^}]*)?\}",
                      lambda m: "${param:" + m.group(1) + "}" if m.group(1) in names else m.group(0), value)
    if isinstance(value, dict):
        return {k: use_parameters(v, names) for k, v in value.items()}
    if isinstance(value, list):
        return [use_parameters(v, names) for v in value]
    return value


def convert_definition(seed, inst):
    """Keep the current graph definition's authored fields and plugin settings."""
    seed.doc = refs(inst["definition"])
    for section in ("sources", "bootstrapProviders", "continuousModels", "reactions", "services",
                    "stateStores", "secretStores", "identityProviders"):
        for component in (seed.doc.get(section) or {}).values():
            component["kind"] = seed.kind(component["kind"])
            inputs = component.get("inputs")
            entries = [entry for port in inputs.values() for entry in port] if isinstance(inputs, dict) else inputs
            for entry in entries if isinstance(entries, list) else []:
                if not isinstance(entry, dict) or "config" not in entry:
                    continue
                config = entry.pop("config")
                if not isinstance(config, dict) or set(config) - {"nodes", "relations", "pipeline"}:
                    raise ValueError("The proposed seed format has no field for this input config.")
                if set(config) & set(entry):
                    raise ValueError("Input config repeats a seed input field.")
                entry.update(config)
    host_settings = sorted(set(inst) - {"definition"})
    if host_settings:
        seed.notes.append("Instance host settings not in the seed: " + ", ".join(host_settings))


# ---------------------------------------------------------------- output
class Dumper(yaml.SafeDumper):
    pass


def _str(dumper, value):
    if "\n" in value:
        return dumper.represent_scalar("tag:yaml.org,2002:str", value if value.endswith("\n") else value + "\n", style="|")
    return dumper.represent_scalar("tag:yaml.org,2002:str", value)


def _list(dumper, value):
    flow = value and all(isinstance(v, (str, int, float)) and not (isinstance(v, str) and ("\n" in v or len(v) > 40))
                         for v in value) and sum(len(str(v)) for v in value) < 70
    return dumper.represent_sequence("tag:yaml.org,2002:seq", value, flow_style=bool(flow))


Dumper.add_representer(str, _str)
Dumper.add_representer(list, _list)
Dumper.ignore_aliases = lambda *args: True


def write(seed, path, excluded, extra_header=()):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    order = ["version", "parameters", "instance", "defaults", "stateStores", "secretStores", "identityProviders", "sources",
             "bootstrapProviders", "continuousModels", "reactions"]
    seed.doc = {k: seed.doc[k] for k in order if k in seed.doc} | \
        {k: v for k, v in seed.doc.items() if k not in order}
    lines = [f"# Seed for {seed.origin}"]
    lines += [f"# {h}" for h in extra_header]
    if excluded:
        lines.append("# Not in the seed (Drasi Server settings): " + ", ".join(sorted(excluded)))
    if seed.missing:
        lines.append("# No plugin yet: " + ", ".join(sorted(seed.missing)))
    if seed.renamed:
        lines.append("# Renamed kinds: " + "; ".join(sorted(seed.renamed)))
    lines += [f"# Note: {n}" for n in seed.notes]
    body = yaml.dump(seed.doc, Dumper=Dumper, sort_keys=False, allow_unicode=True, width=4096)
    with open(path, "w") as f:
        f.write("\n".join(lines) + "\n\n" + body)
    return path


def convert_file(relative, out_relative=None):
    text = open(ROOT + relative).read()
    doc = json.loads(text) if relative.endswith(".json") else yaml.safe_load(text)
    base = OUT + (out_relative or re.sub(r"\.(ya?ml|json)$", "", relative))
    written = []
    if "name" in doc and "kind" in doc:
        print(f"Skipping component fragment {relative}; it is not an instance.", file=sys.stderr)
        return written
    if doc.get("version") == 1:
        seed = Seed(relative)
        convert_definition(seed, {"definition": doc})
        return [write(seed, base + ".yaml", set())]
    if "instances" in doc:
        excluded = {k for k in doc if k in SERVER_KEYS and k != "instances"}
        if (doc.get("telemetry") or {}).get("profile") is not None:
            excluded = (excluded - {"telemetry"}) | {"telemetry (except its profile)"}
        instances = doc["instances"] or []
        for inst in instances:
            instance_id = ((inst.get("definition") or {}).get("instance") or {}).get("id", inst.get("id"))
            seed = Seed(f"{relative} (instance {instance_id})")
            if "definition" in inst:
                convert_definition(seed, inst)
            elif (inst.get("computation") or {}).get("definition"):
                convert_canonical(seed, inst)
            else:
                convert_simple(seed, inst)
            profile = (doc.get("telemetry") or {}).get("profile")
            if profile is not None and seed.doc.get("instance") is not None:
                seed.doc["instance"]["telemetry"] = {"profile": refs(profile)}
                seed.notes.append("Only the telemetry profile is DrasiLib's; exporters, inspection and sampling "
                                  "stay with the host.")
            suffix = "" if len(instances) == 1 else "." + storage_key(instance_id)
            written.append(write(seed, base + suffix + ".yaml", excluded))
        if not instances:
            seed = Seed(f"{relative} (no instances)")
            written.append(write(seed, base + ".yaml", excluded, ["The config declares no instances."]))
    else:
        seed = Seed(f"{relative} (instance {doc.get('defaultInstanceId')}, solution)" if doc.get("defaultInstanceId")
                    else relative)
        convert_simple(seed, doc, solution="defaultInstanceId" in doc or "name" in doc)
        catalog = solution_parameters(text)
        if catalog:
            seed.doc["parameters"] = catalog
            seed.doc = use_parameters(seed.doc, set(catalog))
            seed.notes.append("Solution variables become parameters: the deploy request's values win, "
                              "then the environment, then the default.")
        header = [f"Solution metadata: " + ", ".join(f"{k}={doc[k]!r}" for k in ("name", "version", "author") if k in doc)] \
            if SOLUTION_KEYS & set(doc) else []
        written.append(write(seed, base + ".yaml", set(), header))
    return written


if __name__ == "__main__":
    for relative in sys.argv[1:]:
        for path in convert_file(relative):
            print(path.replace(OUT, ""))
