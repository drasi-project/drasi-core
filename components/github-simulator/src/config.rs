// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The simulator's configuration: a JSON file.

use anyhow::{ensure, Context, Result};
use drasi_github_common::{testing::User, RepositoryName};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, net::SocketAddr, path::PathBuf};

fn loopback() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 0))
}

fn control_token() -> String {
    "sim-control-token".into()
}

fn main_branch() -> String {
    "main".into()
}

/// The simulator's configuration. Every field has a default, so `{}` (or no
/// file) starts an empty simulator on an ephemeral loopback port.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    /// The listener's address: a loopback address. Port 0 picks a free port.
    #[serde(default = "loopback")]
    pub listen: SocketAddr,
    /// The bearer token of the control API. It is not accepted by the REST API.
    #[serde(default = "control_token")]
    pub control_token: String,
    /// The users scenario changes and tokens act as. The first is the
    /// default sender of scenario changes.
    #[serde(default = "default_users")]
    pub users: Vec<User>,
    /// REST API tokens, each mapped to the login of the user it acts as.
    /// Each token reads every repository.
    #[serde(default = "default_tokens")]
    pub tokens: BTreeMap<String, String>,
    /// The repositories, with their default branch and workflows.
    #[serde(default)]
    pub repositories: Vec<RepositoryConfig>,
    /// A GitHub App: its ID, private key and installations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<AppConfig>,
    /// Where webhook deliveries go: each destination receives the events of
    /// the repositories it covers, signed with its secret.
    #[serde(default)]
    pub webhooks: Vec<WebhookConfig>,
    /// The name GitHub gives new agent tasks (GitHub summarizes a task's
    /// name); absent takes the prompt's first line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_name: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: loopback(),
            control_token: control_token(),
            users: default_users(),
            tokens: default_tokens(),
            repositories: Vec::new(),
            app: None,
            webhooks: Vec::new(),
            task_name: None,
        }
    }
}

fn default_users() -> Vec<User> {
    vec![User::new(1, "octocat")]
}

fn default_tokens() -> BTreeMap<String, String> {
    BTreeMap::from([("sim-token".into(), "octocat".into())])
}

/// One repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepositoryConfig {
    /// `owner/name`.
    pub full_name: String,
    /// The default branch.
    #[serde(default = "main_branch")]
    pub default_branch: String,
    /// Workflows that accept `workflow_dispatch`, with the inputs each declares.
    #[serde(default)]
    pub workflows: Vec<WorkflowConfig>,
}

/// A workflow file and the dispatch inputs it declares.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowConfig {
    /// The file name, such as `ci.yml`.
    pub file: String,
    /// The inputs it declares.
    #[serde(default)]
    pub inputs: Vec<String>,
}

/// A GitHub App.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AppConfig {
    /// The App's ID: the `iss` of its JWTs.
    #[serde(default = "app_id")]
    pub id: u64,
    /// A file holding the App's private key (PEM, PKCS#1 or PKCS#8).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_key_path: Option<PathBuf>,
    /// The App's private key itself, instead of `privateKeyPath`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_key_pem: Option<String>,
    /// The App's installations.
    #[serde(default)]
    pub installations: Vec<InstallationConfig>,
}

fn app_id() -> u64 {
    drasi_github_common::testing::APP_ID
}

impl AppConfig {
    /// The private key's PEM.
    ///
    /// # Errors
    ///
    /// Returns an error if neither or both are set, or the file is unreadable.
    pub fn private_key(&self) -> Result<String> {
        match (&self.private_key_path, &self.private_key_pem) {
            (Some(path), None) => std::fs::read_to_string(path)
                .with_context(|| format!("cannot read the App key {}", path.display())),
            (None, Some(pem)) => Ok(pem.clone()),
            _ => anyhow::bail!("app needs exactly one of privateKeyPath and privateKeyPem"),
        }
    }
}

/// An installation of the App.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstallationConfig {
    /// The account it is installed on.
    pub owner: String,
    /// The repositories it covers (`owner/name`); absent covers all of the
    /// owner's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repositories: Option<Vec<String>>,
}

/// Where webhook deliveries go.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WebhookConfig {
    /// The receiver: `http` or `https` on a literal loopback address.
    pub url: String,
    /// The secret every delivery is signed with (`X-Hub-Signature-256`).
    pub secret: String,
    /// Which webhook it is, and so which events it receives and which
    /// delivery log records them: `{"app": true}` (every repository),
    /// `{"repository": "owner/name", "hookId": N}`, or
    /// `{"organization": "owner", "hookId": N}`.
    pub hook: HookConfig,
}

/// Which webhook a destination is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HookConfig {
    /// The App's webhook.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub app: bool,
    /// A repository webhook's repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// An organization webhook's organization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    /// A repository or organization webhook's ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_id: Option<u64>,
}

impl HookConfig {
    /// The delivery log that records this webhook's deliveries, as the fake
    /// names it.
    pub fn log(&self) -> String {
        match (&self.repository, &self.organization, self.hook_id) {
            (Some(repository), _, Some(hook)) => {
                format!("repo:{}:{hook}", repository.to_ascii_lowercase())
            }
            (_, Some(organization), Some(hook)) => {
                format!("org:{}:{hook}", organization.to_ascii_lowercase())
            }
            _ => "app".into(),
        }
    }

    /// Whether the webhook receives the events of `repository`.
    pub fn covers(&self, repository: &str) -> bool {
        let repository = repository.to_ascii_lowercase();
        match (&self.repository, &self.organization) {
            (Some(name), _) => name.to_ascii_lowercase() == repository,
            (_, Some(owner)) => repository
                .split_once('/')
                .is_some_and(|(of, _)| of == owner.to_ascii_lowercase()),
            _ => self.app,
        }
    }

    /// The `X-GitHub-Hook-ID` header's value.
    pub fn id(&self) -> u64 {
        self.hook_id.unwrap_or(1)
    }

    /// The `X-GitHub-Hook-Installation-Target-Type` header's value.
    pub fn target_type(&self) -> &'static str {
        match (&self.repository, &self.organization) {
            (Some(_), _) => "repository",
            (_, Some(_)) => "organization",
            _ => "integration",
        }
    }
}

/// Whether `url` is HTTP(S) on a literal loopback address, without
/// credentials: the simulator sends nothing anywhere else.
pub(crate) fn loopback_url(text: &str) -> Result<url::Url> {
    let url = url::Url::parse(text).with_context(|| format!("{text} is not a URL"))?;
    let loopback = match url.host() {
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        _ => false,
    };
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && loopback
            && url.username().is_empty()
            && url.password().is_none(),
        "{text}: a webhook destination is http or https on a literal loopback address, without credentials"
    );
    Ok(url)
}

impl Config {
    /// Parses a configuration from JSON.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed JSON, an unknown key or an invalid
    /// setting.
    pub fn from_json(text: &str) -> Result<Self> {
        let config: Self = serde_json::from_str(text).context("the configuration is malformed")?;
        config.validate()?;
        Ok(config)
    }

    /// The user `login` names.
    pub fn user(&self, login: &str) -> Option<&User> {
        self.users.iter().find(|user| user.login == login)
    }

    /// Checks what the types cannot.
    ///
    /// # Errors
    ///
    /// Returns an error naming the first invalid setting.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.listen.ip().is_loopback(),
            "listen must be a loopback address"
        );
        ensure!(!self.users.is_empty(), "users needs at least one user");
        let mut ids = std::collections::BTreeSet::new();
        let mut logins = std::collections::BTreeSet::new();
        for user in &self.users {
            ensure!(
                user.id > 0
                    && !user.login.is_empty()
                    && ids.insert(user.id)
                    && logins.insert(&user.login),
                "users need distinct IDs and logins"
            );
        }
        ensure!(
            !self.control_token.is_empty() && !self.tokens.contains_key(&self.control_token),
            "controlToken must be set and differ from every API token"
        );
        for (token, login) in &self.tokens {
            ensure!(!token.is_empty(), "an API token is empty");
            ensure!(
                self.user(login).is_some(),
                "token for {login}: no such user"
            );
        }
        let mut names = std::collections::BTreeSet::new();
        for repository in &self.repositories {
            RepositoryName::parse(&repository.full_name)
                .with_context(|| format!("{} is not owner/name", repository.full_name))?;
            ensure!(
                names.insert(repository.full_name.to_ascii_lowercase()),
                "repository {} is listed twice",
                repository.full_name
            );
            ensure!(
                !repository.default_branch.is_empty(),
                "repository {} needs a default branch",
                repository.full_name
            );
        }
        if let Some(app) = &self.app {
            app.private_key()?;
        }
        for webhook in &self.webhooks {
            loopback_url(&webhook.url)?;
            ensure!(
                !webhook.secret.is_empty(),
                "webhook {} needs a secret",
                webhook.url
            );
            let hook = &webhook.hook;
            let kinds = usize::from(hook.app)
                + usize::from(hook.repository.is_some())
                + usize::from(hook.organization.is_some());
            ensure!(
                kinds == 1 && hook.app == hook.hook_id.is_none(),
                "webhook {}: hook is {{\"app\": true}}, {{\"repository\", \"hookId\"}} or {{\"organization\", \"hookId\"}}",
                webhook.url
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_configuration_is_a_loopback_simulator_with_one_user() {
        let config = Config::from_json("{}").unwrap();
        assert_eq!(config, Config::default());
        assert!(config.listen.ip().is_loopback());
        assert_eq!(config.user("octocat").unwrap().id, 1);
    }

    #[test]
    fn invalid_settings_are_refused() {
        for text in [
            r#"{"listen": "0.0.0.0:0"}"#,
            r#"{"tokens": {"t": "nobody"}}"#,
            r#"{"controlToken": "sim-token"}"#,
            r#"{"repositories": [{"fullName": "nope"}]}"#,
            r#"{"webhooks": [{"url": "http://example.com/hook", "secret": "s", "hook": {"app": true}}]}"#,
            r#"{"webhooks": [{"url": "http://127.0.0.1:1/hook", "secret": "s", "hook": {"app": true, "hookId": 1}}]}"#,
            r#"{"webhooks": [{"url": "http://127.0.0.1:1/hook", "secret": "", "hook": {"app": true}}]}"#,
            r#"{"app": {"installations": []}}"#,
            r#"{"unknown": 1}"#,
        ] {
            assert!(Config::from_json(text).is_err(), "{text}");
        }
    }

    #[test]
    fn hooks_cover_their_repositories_and_name_their_logs() {
        let repository = HookConfig {
            app: false,
            repository: Some("Acme/Widgets".into()),
            organization: None,
            hook_id: Some(5),
        };
        assert!(repository.covers("acme/widgets") && !repository.covers("acme/other"));
        assert_eq!(repository.log(), "repo:acme/widgets:5");
        let organization = HookConfig {
            app: false,
            repository: None,
            organization: Some("acme".into()),
            hook_id: Some(6),
        };
        assert!(organization.covers("acme/other") && !organization.covers("zeta/x"));
        assert_eq!(organization.log(), "org:acme:6");
        let app = HookConfig {
            app: true,
            repository: None,
            organization: None,
            hook_id: None,
        };
        assert!(app.covers("anyone/anything"));
        assert_eq!(
            (app.log().as_str(), app.target_type()),
            ("app", "integration")
        );
    }
}
