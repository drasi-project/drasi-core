# lib (`drasi-lib`)

- `pub` modules marked `#[doc(hidden)]` (`sources::base`, `reactions::common`, `bootstrap`) are external API imported by plugin crates and `drasi-host-sdk`.
- Query inbound priority-queue backpressure follows the **source's** `dispatch_mode` (`Channel` blocks, `Broadcast` drops on full); the query's own `dispatch_mode` only governs outbound dispatch to reactions.
- `BootstrapProvider` FFI vtable drops `settings` and `BootstrapContext` properties across `cdylib` boundaries unless threaded through both bootstrap proxies.
