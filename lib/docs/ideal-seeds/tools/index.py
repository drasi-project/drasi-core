"""Build the README index (example -> seed files) from each seed's header."""
import collections, glob, re, sys

ROOT = sys.argv[1]
GROUPS = [
    ("drasi-core", "drasi-core"),
    ("drasi-server", "drasi-server"),
    ("learning-drasi-server", "learning-drasi-server"),
]
rows = collections.defaultdict(list)
for path in sorted(p for p in glob.glob(ROOT + "/**/*.yaml", recursive=True) if "/tools/" not in p):
    seed = path[len(ROOT) + 1:]
    first = open(path).readline().strip()
    m = re.match(r"# Seed for (.+?)(?: \((.*)\))?(?: — (.*))?$", first)
    origin, detail, tag = (m.group(1), m.group(2) or "", m.group(3) or "") if m else ("?", "", "")
    plugin_missing = ""
    for line in open(path):
        if line.startswith("# No plugin yet:"):
            plugin_missing = line.split(":", 1)[1].strip()
        if not line.startswith("#"):
            break
    repo = seed.split("/", 1)[0]
    rows[repo].append((seed, origin, detail, tag))
for repo, title in GROUPS:
    print(f"\n### {title}\n")
    print("| Seed | Example | Instance / variant |")
    print("|---|---|---|")
    for seed, origin, detail, tag in rows[repo]:
        label = detail.replace("instance ", "").replace("|", "&#124;")
        if tag:
            label = f"{label} ({tag})" if label else tag
        print(f"| [`{seed.split('/', 1)[1]}`]({seed}) | `{origin.split('/', 1)[1] if '/' in origin else origin}` | {label} |")
print(f"\n{sum(len(v) for v in rows.values())} seeds")
