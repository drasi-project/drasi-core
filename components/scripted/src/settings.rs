// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::collections::BTreeMap;

use drasi_contracts::contract::prelude::*;
use serde_json::Value as Json;

/// The settings of every scripted component. All are optional.
///
/// ```yaml
/// kind: test.continuous-model/scripted
/// config: { outputs: [big, small], needs: [stateStore] }
/// ```
#[derive(Settings, Clone, Debug, PartialEq)]
pub struct ScriptedSettings {
    /// Any value. A new one makes the component begin again.
    pub setting: Option<Json>,
    /// Any value. A new one needs a new object, which keeps the data.
    #[setting(keeps_data)]
    pub kept_setting: Option<Json>,
    /// Any value. The running object gets a new one.
    #[setting(live)]
    pub live_setting: Option<Json>,
    /// A secret. A definition can give it as a reference to a secret store.
    #[setting(secret, keeps_data)]
    pub password: Option<Secret>,
    /// The IN ports: `in` when it is not given.
    pub inputs: Option<Vec<String>>,
    /// The OUT ports: `out` when it is not given.
    pub outputs: Option<Vec<String>>,
    /// The OUT ports that give no present state, so that a reader starts empty.
    #[setting(default = Vec::new())]
    pub without_present_state: Vec<String>,
    /// What an OUT port carries, by its name: `{ out: { rows: [{ label: BigOrder }] } }`.
    /// A port that is not here does not say.
    #[setting(default = BTreeMap::new())]
    pub schemas: BTreeMap<String, Schemas>,
    /// The ports that notices come through.
    #[setting(default = Vec::new())]
    pub notices: Vec<String>,
    /// What the component cannot be built without.
    #[setting(default = Vec::new(), keeps_data)]
    pub needs: Vec<Need>,
    /// What the component uses when the definition gives it.
    #[setting(default = Vec::new(), keeps_data)]
    pub accepts: Vec<Need>,
}

impl ScriptedSettings {
    /// The OUT ports. `of_role` has them when the settings name none.
    pub(crate) fn out_ports(&self, of_role: &[&str]) -> Vec<String> {
        given_or(&self.outputs, of_role)
    }

    /// Declares the ports and the needs. `ins` and `outs` are the ports of the
    /// role when the settings name none.
    pub(crate) fn declare(&self, ports: &mut Ports, ins: &[&str], outs: &[&str]) -> Result<()> {
        for name in given_or(&self.inputs, ins) {
            ports.input(&name);
        }
        let outs = self.out_ports(outs);
        for name in &outs {
            ports.output(name);
        }
        let named = self.without_present_state.iter().chain(self.schemas.keys());
        for name in named {
            if !outs.contains(name) {
                return Err(Error::permanent(format!("there is no OUT port `{name}`")));
            }
        }
        for name in &self.without_present_state {
            ports.output(name).without_present_state();
        }
        for (name, schemas) in &self.schemas {
            let port = ports.output(name);
            for schema in schemas.as_slice() {
                port.schema(schema.clone());
            }
        }
        for name in &self.notices {
            ports.notice(name);
        }
        for need in &self.needs {
            ports.needs(*need);
        }
        for need in &self.accepts {
            ports.accepts(*need);
        }
        Ok(())
    }
}

fn given_or(given: &Option<Vec<String>>, of_role: &[&str]) -> Vec<String> {
    let of_role = || of_role.iter().map(ToString::to_string).collect();
    given.clone().unwrap_or_else(of_role)
}
