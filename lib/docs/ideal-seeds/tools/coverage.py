"""Summarise which seed-format features the seeds use, and which kinds have no drasi-core plugin."""
import collections, glob, re, sys, yaml

ROOT = sys.argv[1]
SECTIONS = ["sources", "bootstrapProviders", "continuousModels", "reactions", "services"]
features = collections.defaultdict(set)
missing = collections.defaultdict(set)
app_plugins = collections.defaultdict(set)
kinds = collections.Counter()


def strings(value):
    if isinstance(value, str):
        yield value
    elif isinstance(value, dict):
        for v in value.values():
            yield from strings(v)
    elif isinstance(value, list):
        for v in value:
            yield from strings(v)


for path in sorted(p for p in glob.glob(ROOT + "/**/*.yaml", recursive=True) if "/tools/" not in p):
    name = path[len(ROOT) + 1:]
    text = open(path).read()
    target = None
    for line in text.splitlines():
        if not line.startswith("#"):
            break
        m = re.match(r"# (No plugin yet|App plugin)[^:]*: (.*)", line)
        if m:
            target, listed = (missing if m.group(1) == "No plugin yet" else app_plugins), m.group(2)
        elif target is not None and line.startswith("#   "):
            listed = line[1:]
        else:
            target = None
            continue
        for kind in re.split(r"[,;]", listed):
            kind = kind.strip()
            if re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", kind):
                target[kind].add(name)
    doc = yaml.safe_load(text) or {}
    use = lambda feature: features[feature].add(name)
    for key in ("parameters", "defaults", "stateStores", "secretStores", "identityProviders"):
        if doc.get(key):
            use(f"top-level `{key}`")
    instance = doc.get("instance") or {}
    for key in instance:
        if key != "id":
            use("instance timeouts" if key.endswith("TimeoutMs") else f"instance.{key}")
    for store in (doc.get("stateStores") or {}).values():
        use(f"store kind `{store.get('kind')}`")
        if store.get("temporary"):
            use("`temporary` store")
    defaults = doc.get("defaults") or {}
    for key in defaults:
        use(f"defaults.{key}" + (" (per role)" if key == "stateStore" and isinstance(defaults[key], dict) else ""))
    for section in SECTIONS:
        for cname, c in (doc.get(section) or {}).items():
            c = c or {}
            kinds[c.get("kind")] += 1
            if c.get("kind", "").startswith("drasi.") and c["kind"].endswith("/application"):
                use("`kind: drasi.<role>/application`")
            if section == "services":
                use("`services` section")
            for key in ("enabled", "streams", "version", "id", "description", "identity", "completion", "delivery",
                        "controlInputs"):
                if key in c:
                    use(f"component `{key}`")
            if c.get("autoStart") is False:
                use("component `autoStart: false`")
            storage = c.get("stateStore")
            if storage is not None:
                use("component `stateStore`")
            bootstrap = c.get("bootstrap")
            if bootstrap == "none":
                use("`bootstrap: none`")
            elif isinstance(bootstrap, dict):
                use("`bootstrap.provider` on a source" if section == "sources" and "provider" in bootstrap
                    else "`bootstrap.provider` on a continuous model" if "provider" in bootstrap else "`bootstrap` map")
            elif bootstrap == "inputs" and section == "reactions":
                use("reaction `bootstrap: inputs`")
            inputs = c.get("inputs")
            if isinstance(inputs, str):
                use("`inputs` as '*' or a reference")
            if isinstance(inputs, dict):
                use("`inputs` per input port")
                entries = [e for listed in inputs.values() for e in listed]
            else:
                entries = inputs or []
            if len(entries) > 1:
                use(f"several inputs ({section})")
            for entry in entries:
                if isinstance(entry, str) and "." in entry:
                    use("input `name.port`")
                if isinstance(entry, dict):
                    for key in entry:
                        if key != "from":
                            use(f"input option `{key}`")
                    pipe = entry.get("pipe")
                    if isinstance(pipe, dict):
                        use(f"pipe kind `{pipe.get('kind', 'bounded')}`")
            config = c.get("config") or {}
            if c.get("kind") == "drasi.continuous-model/query":
                for key in ("joins", "result", "middleware", "sourceTransactions", "recovery", "publication",
                            "outboxCapacity"):
                    if config.get(key):
                        use(f"query `config.{key}`")
                if config.get("language") == "gql":
                    use("query `config.language: gql`")
    for text_value in strings({k: v for k, v in doc.items() if k != "parameters"}):
        if "${env:" in text_value:
            use("`${env:…}` reference")
        if re.search(r"\$\{env:[A-Za-z0-9_]+:-\}", text_value):
            use("optional `${env:NAME:-}`")
        if re.search(r"\$\{env:[^}]*\$\{", text_value):
            use("nested reference in a default")
        if "${secret:" in text_value:
            use("`${secret:…}` reference")
        if "${param:" in text_value:
            use("`${param:…}` reference")
        if "${seed:dir}" in text_value:
            use("`${seed:dir}` reference")
        if "${env-json:" in text_value or "${secret-json:" in text_value:
            use("`${env-json:…}`/`${secret-json:…}` reference")
        if re.search(r"\$\{env:[A-Za-z0-9_]+:\+", text_value):
            use("presence test `${env:NAME:+value}`")
        if re.search(r"\$\{env:[A-Za-z0-9_]+-", text_value):
            use("unset-only default `${env:NAME-default}`")
    if "&" in text and re.search(r":\s+&[A-Za-z0-9_-]+", text):
        use("YAML anchor/alias")

print("## Feature use\n")
print("| Feature | Seeds | Examples |")
print("|---|---|---|")
for feature in sorted(features, key=lambda f: (-len(features[f]), f)):
    seeds = sorted(features[feature])
    def label(seed):
        seed = seed.removesuffix(".yaml")
        for prefix, short in (("drasi-server/examples/configs/", "server configs/"), ("drasi-server/examples/", "server "),
                              ("drasi-server/", "server "), ("drasi-core/examples/lib/", "core "),
                              ("drasi-core/lib/docs/developer-guide/", "guide "), ("drasi-core/examples/runtime/", "core runtime "),
                              ("drasi-core/lib/benches/", "core bench "),
                              ("drasi-core/", "core "), ("learning-drasi-server/tutorials/", "tutorial ")):
            if seed.startswith(prefix):
                return short + seed[len(prefix):]
        return seed
    sample = ", ".join(label(s) for s in seeds[:3])
    print(f"| {feature} | {len(seeds)} | {sample}{', …' if len(seeds) > 3 else ''} |")
DEFINED = ["top-level `identityProviders`", "top-level `secretStores`", "component `identity`",
           "instance timeouts", "instance.feedbackShutdown", "input option `port`", "input `name.port`",
           "pipe kind `broadcast`", "pipe kind `qos`", "store kind `drasi.state-store/garnet`", "store kind `drasi.state-store/application`",
           "`${secret:…}` reference", "reaction `bootstrap: inputs`", "`services` section", "`temporary` store",
           "`${seed:dir}` reference", "component `enabled`", "component `streams`", "`inputs` as '*' or a reference",
           "query `config.publication`"]
unused = [f for f in DEFINED if f not in features]
print("\n## Defined but used by no seed\n")
print(", ".join(unused) if unused else "None.")
print("\n## No plugin yet\n")
print("| Kind | Seeds |")
print("|---|---|")
for kind in sorted(missing):
    print(f"| `{kind}` | {len(missing[kind])} |")
print("\n## App plugins\n")
for kind in sorted(app_plugins):
    print(f"- `{kind}` ({len(app_plugins[kind])})")
print(f"\n{sum(kinds.values())} components, {len(kinds)} kinds")
