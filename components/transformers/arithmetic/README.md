# Arithmetic transformer

`drasi-transformer-arithmetic` provides only
`drasi.standard/arithmetic` (implementation `"1"`, configuration `1`).

```sh
cargo build -p drasi-transformer-arithmetic --features dynamic-plugin
```

Both `in` and `out` use `GraphChangeCodec`. The output `stream` is derived: in a
graph definition DrasiLib fills it with the `out` port's stream
(`<component id>/out` unless the definition's `streams` field names one) and
refuses a definition that writes it; a host building the configuration by hand
supplies it. Defaults are `field="value"`, `add=0`, `multiply=1`,
`counterProperty="batch_count"`. Arithmetic is `(value + add) * multiply`, with
checked integer overflow and explicit type errors.

Standalone execution is volatile. Opted-in transaction participation borrows the
host's existing transaction capability: the host owns state/output commit,
rollback and replay. See the
[transaction contract](../../STANDARD-COMPONENTS.md#transactional-arithmetic).
No counter, middleware or capture component is loaded.
