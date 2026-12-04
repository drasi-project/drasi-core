# Drasi Plugin Architecture

Plugins build both statically (`rlib`) for embedded `drasi-lib` callers and dynamically (`cdylib` via `--features dynamic-plugin`) for runtime loading through `drasi-host-sdk`.

## FFI & ABI Invariants
- **ABI versioning**: `[package.metadata.drasi] ffi-abi-version` in `components/plugin-sdk/Cargo.toml` defines `FFI_SDK_VERSION` independently of crate versions. Bump it whenever any `#[repr(C)]` struct layout, `ffi_vtable!` signature, or serialized payload schema changes (enforced by `abi_contract_tests` and binary ABI markers).
- **Serialized payloads**: Event payloads (`SourceEventPayload`, `BootstrapEventPayload`, `QueryResult`) cross FFI exclusively as MessagePack byte buffers freed via producer-supplied `drop_fn`, never as `repr(Rust)` pointers.
- **Shared System allocator**: `#[repr(C)]` envelopes and vtables transfer ownership across `cdylib`s via `Box::into_raw` / `Box::from_raw`, requiring host and plugins to share the process-global System allocator (`#[global_allocator]` is banned by `deny.toml` and `xtask`).
- **Isolated runtimes**: Each `cdylib` initializes its own Tokio runtime in `drasi_plugin_init()` and forwards `log`/`tracing` records through host callbacks.
