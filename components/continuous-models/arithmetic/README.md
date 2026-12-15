# Continuous Arithmetic

`drasi-continuous-model-arithmetic` provides only
`drasi.continuous-model/arithmetic` (implementation `"1"`, configuration `1`).

```sh
cargo build -p drasi-continuous-model-arithmetic --features dynamic-plugin
```

Both `in` and `out` use `GraphChangeCodec`. Arithmetic is
`(value + add) * multiply`, with checked integer overflow and explicit type
errors. Every field and default is in [CONFIGURATION.md](CONFIGURATION.md).

Standalone execution is volatile. Opted-in transaction participation borrows the
host's existing transaction capability: the host owns state/output commit,
rollback and replay. See the
[transaction contract](../../STANDARD-COMPONENTS.md#transactional-arithmetic).
No counter, middleware or capture component is loaded.
