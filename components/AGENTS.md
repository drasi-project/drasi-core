# components

- Descriptor factories (`create_source` / `create_reaction`) must preserve raw `ConfigValue` JSON via `base.set_raw_config(config_json.clone())`, and `properties()` must return the full configuration (including secrets/routes via `base.properties_or_serialize(&dto)`) so persisted config round-trips losslessly.
- Reaction body-template render failures must log and fall back to the default serialized diff for that row rather than dropping the row or aborting the batch.
- Paired `<system>` source and bootstrapper crates must share element-ID formatting and type mapping in `drasi-<system>-common`.
