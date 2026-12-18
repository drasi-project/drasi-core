# Dashboard reaction

`drasi.reaction/dashboard` (`drasi-reaction-dashboard`, plugin name
`reaction-dashboard`) serves an embedded browser dashboard, JSON API and
WebSocket stream. It accepts generic graph inputs, not Kubernetes-specific
events.

**Delivery profile: Accepted.** Each input is committed to a bounded in-memory
view and broadcast to connected browsers; neither browser receipt nor durable
storage is acknowledged.

At Start the Host supplies current contents through `snapshot_inputs` and
`SnapshotReader`. Browsers get an atomic image-plus-live-tail subscription to
that local view, including when recovering from lag. No output-snapshot service,
producer-cursor comparisons, cluster access, external CDN or disk storage is
required.

The UI includes table, line/bar/pie chart, gauge, KPI, text, map and graph
widgets. Authored dashboards are read-only; browser drafts live in memory.
Vendored libraries and their notices are preserved in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

See [configuration and browser protocol](CONFIGURATION.md) and
[design, lifecycle and security](DESIGN.md).

```sh
cargo test --locked -p drasi-reaction-dashboard
cargo check --locked -p drasi-reaction-dashboard --features dynamic-plugin
node --test components/reactions/dashboard/tests/*.test.js
```

Static hosts register `drasi_reaction_dashboard::plugin()?`; dynamic hosts
load the cdylib built with `dynamic-plugin`.
