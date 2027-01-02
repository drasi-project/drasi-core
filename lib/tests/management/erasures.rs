// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a component kept outside the graph goes when the component has left the configuration
//! (P10), also when no object is there that can be told: an earlier program accepted the removal
//! (U7 of `lib/spec/drasilib_unit.qnt`), or this one has not built the component yet.
//!
//! The graph builds an object then that is there only to be told `Erase`. It has a name of its
//! own, `email-<ID>`, so nothing of the configuration waits for its name or for its build. Then it
//! is removed as every other component.

use std::{
    collections::BTreeMap,
    future::IntoFuture as _,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use drasi_contracts::{
    contract::{prelude::*, Data, Loss},
    resources::ProviderReference,
};
use drasi_lib::{
    definition::{GraphDefinition, ResourceRole},
    graph::{
        ComponentId, ConfigurationResolver, ConfigurationResolverResource, ConfigurationValue,
        DesiredTopology, LifecycleState, ResourceEntry, ResourceHandle, ResourceId,
        ResourceSpecification,
    },
    management::{ManagementResourceResolver, Request},
    status::{ChangeStatus, ComponentFilter},
    DrasiLib, DrasiLibBuilder,
};
use drasi_scripted_components::{Hook, ScriptedModel, ScriptedReaction, ScriptedSource, Scripts};

use super::{
    answers::{a_moment, ends, is_a_clean_up_of},
    removal_that_waits::{built_with, with_model, AUDIT, HOUR},
    stores::provider_kind,
};
use crate::support::{
    definition::{host_resources, HostResources},
    kept_store::KeptStore,
    query::Plugins,
    scripted_instance::{
        called, disposed_with, entered, in_time, push, settle, starts_without, state, yaml,
        DEFINITION,
    },
    HostAccess as _,
};

const ORDERS: [&str; 2] = ["orders", "big-orders"];

/// [`DEFINITION`], and `email` gets its password from the secret store `vault`.
fn with_password() -> String {
    let password = "email: { config: { password: '${secret:mail-password}' },";
    let definition = DEFINITION.replacen("email: {", password, 1);
    definition + "secretStores: { vault: { kind: drasi.secret-store/application } }\n"
}

fn without_email(definition: &str) -> anyhow::Result<GraphDefinition> {
    let mut definition = yaml(definition)?;
    definition.reactions.remove("email");
    Ok(definition)
}

fn vault() -> HostResources {
    host_resources().with_secret("vault", "mail-password", "not-to-be-seen-4711")
}

/// A program on this configuration store. Its host has the plugin of the reactions, or not.
fn program(
    scripts: &Scripts,
    store: &KeptStore,
    host: &HostResources,
    has_the_reactions: bool,
) -> DrasiLibBuilder {
    let program = DrasiLib::builder()
        .with_id(scripts.instance().as_str())
        .with_component::<ScriptedSource>()
        .with_component::<ScriptedModel>()
        .with_plugins(&Plugins::new(Arc::new(host.clone())))
        .with_configuration_store(Arc::new(store.clone()));
    match has_the_reactions {
        true => program.with_component::<ScriptedReaction>(),
        false => program,
    }
}

async fn starts(
    scripts: &Scripts,
    store: &KeptStore,
    host: &HostResources,
    has_the_reactions: bool,
) -> anyhow::Result<DrasiLib> {
    let program = program(scripts, store, host, has_the_reactions);
    let core = in_time("the build", program.build()).await?;
    in_time("the start", core.start()).await?;
    Ok(core)
}

/// The same, when something of the configuration is not there. The start can say that.
async fn starts_in_part(
    scripts: &Scripts,
    store: &KeptStore,
    host: &HostResources,
    has_the_reactions: bool,
) -> anyhow::Result<DrasiLib> {
    let program = program(scripts, store, host, has_the_reactions);
    let core = in_time("the build", program.build()).await?;
    drop(in_time("the start", core.start()).await);
    Ok(core)
}

async fn applied(core: &DrasiLib, request: impl Into<Request>) -> anyhow::Result<()> {
    let change = core.apply(request.into()).into_future();
    in_time("the change", change).await?;
    settle(core).await
}

/// The same while an erase goes on, so that the graph does not settle.
async fn applied_beside(core: &DrasiLib, request: impl Into<Request>) -> anyhow::Result<()> {
    let change = core.apply(request.into()).into_future();
    in_time("the change", change).await?;
    a_moment().await;
    Ok(())
}

/// What the next program finds when the process ends now.
async fn ends_now(core: DrasiLib, store: &KeptStore) -> KeptStore {
    let left = store.stored().clone();
    drop(in_time("the shutdown", core.shutdown()).await);
    KeptStore::of(left)
}

fn open_erases(store: &KeptStore) -> anyhow::Result<usize> {
    Ok(store.stored().load()?.pending_directives.len())
}

/// The first program has run `definition`, and its process ends when it has accepted the removal
/// of `email` and before that is erased. Gives the ID of `email` too.
async fn an_open_erase(definition: &str) -> anyhow::Result<(KeptStore, ComponentId)> {
    let (scripts, store) = (Scripts::new(), KeptStore::default());
    let core = starts(&scripts, &store, &vault(), true).await?;
    applied(&core, yaml(definition)?).await?;
    let id = core.component("email").await?.id;
    let email = scripts.script("email");
    assert_eq!(email.count(Hook::Start), 1);
    email.fail_next(Hook::Dispose, Error::permanent("no"));
    applied(&core, Request::replace(without_email(definition)?)).await?;
    let left = ends_now(core, &store).await;
    assert_eq!(open_erases(&left)?, 1);
    Ok((left, id))
}

/// The configuration is in the graph, whatever is still to be erased.
async fn is_applied(core: &DrasiLib, change: ChangeStatus) -> anyhow::Result<()> {
    let status = core.status().await?;
    assert_eq!(status.applied_revision, Some(status.accepted_revision));
    assert_eq!((status.change, status.error), (change, None));
    Ok(())
}

async fn names(core: &DrasiLib) -> anyhow::Result<Vec<String>> {
    let all = core.components(ComponentFilter::default()).await?;
    let mut names: Vec<_> = all.into_iter().map(|it| it.name).collect();
    names.sort();
    Ok(names)
}

/// The secret store answers late, and `email` cannot be built before that. Nobody waits for it,
/// it is told once, and only then the erase is done.
#[tokio::test(start_paused = true)]
async fn p10_u7_an_erase_waits_for_a_secret_that_comes_late() -> anyhow::Result<()> {
    let (store, id) = an_open_erase(&with_password()).await?;
    let (scripts, host) = (Scripts::new(), vault());
    let answers = host.hold_secrets().await;
    let core = starts(&scripts, &store, &host, true).await?;
    a_moment().await;
    for name in ORDERS {
        assert_eq!(state(&core, name).await?, LifecycleState::Running, "{name}");
    }
    is_applied(&core, ChangeStatus::Changing).await?;
    assert_eq!(
        names(&core).await?,
        ["big-orders", &format!("email-{id}"), "orders"]
    );
    assert_eq!(open_erases(&store)?, 1);
    drop(answers);
    settle(&core).await?;
    let email = scripts.script("email");
    assert_eq!(disposed_with(&email), [Data::Erase]);
    assert_eq!(email.count(Hook::Start), 0);
    assert_eq!(open_erases(&store)?, 0);
    is_applied(&core, ChangeStatus::Settled).await?;
    assert_eq!(names(&core).await?, ["big-orders", "orders"]);
    ends(&core).await
}

/// What the program after the removal does not have.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Lacks {
    Plugin,
    Secret,
    SecretStore,
}

impl Lacks {
    const ALL: [Self; 3] = [Self::Plugin, Self::Secret, Self::SecretStore];

    fn host(self) -> HostResources {
        match self {
            Self::Plugin => vault(),
            Self::Secret => host_resources().with_secret("vault", "another", "secret"),
            Self::SecretStore => host_resources(),
        }
    }
}

/// A part that `email` needs is not there, so it cannot be built, and nobody can tell it. The
/// graph goes on without it, and the program after this one erases it.
#[tokio::test(start_paused = true)]
async fn p10_u7_what_cannot_be_built_is_erased_by_the_next_program() -> anyhow::Result<()> {
    for lacks in Lacks::ALL {
        let what = format!("{lacks:?}");
        let (store, _) = an_open_erase(&with_password()).await?;
        let scripts = Scripts::new();
        let has_the_reactions = lacks != Lacks::Plugin;
        let host = lacks.host();
        let core = starts_in_part(&scripts, &store, &host, has_the_reactions).await?;
        settle(&core).await?;
        assert_eq!(scripts.script("email").calls().len(), 0, "{what}");
        assert_eq!(open_erases(&store)?, 1, "{what}");
        is_applied(&core, ChangeStatus::Settled).await?;
        assert_eq!(names(&core).await?, ["big-orders", "orders"], "{what}");
        assert_eq!(core.needs_fixing().await?, [], "{what}");
        let store = ends_now(core, &store).await;

        let core = starts(&scripts, &store, &vault(), true).await?;
        settle(&core).await?;
        assert_eq!(
            disposed_with(&scripts.script("email")),
            [Data::Erase],
            "{what}"
        );
        assert_eq!(open_erases(&store)?, 0, "{what}");
        ends(&core).await?;
    }
    Ok(())
}

/// An earlier program ran `email`. In this one a person removes it while its build waits for the
/// secret store, and adds another `email`, which runs at once. The first one is told when the
/// secret is there.
#[tokio::test(start_paused = true)]
async fn p10_t3_what_this_program_has_not_built_yet_is_erased() -> anyhow::Result<()> {
    let store = KeptStore::default();
    let core = starts(&Scripts::new(), &store, &vault(), true).await?;
    applied(&core, yaml(&with_password())?).await?;
    let id = core.component("email").await?.id;
    let store = ends_now(core, &store).await;

    let (scripts, host) = (Scripts::new(), vault());
    let email = scripts.script("email");
    let answers = host.hold_secrets().await;
    let program = program(&scripts, &store, &host, true);
    let core = in_time("the build", program.build()).await?;
    a_moment().await;
    assert_eq!(state(&core, "email").await?, LifecycleState::Creating);
    let removal = core.apply(Request::removal("email")).into_future();
    in_time("the removal", removal).await?;
    a_moment().await;
    assert_eq!(
        names(&core).await?,
        ["big-orders", &format!("email-{id}"), "orders"]
    );
    assert_eq!(open_erases(&store)?, 1);
    // The build of `email` has ended before the one of the erase began.
    assert_eq!((host.secret_reads(), host.most_at_once()), (2, 1));
    let another = yaml(DEFINITION)?;
    in_time("the change", core.apply(another).into_future()).await?;
    in_time("the start", core.start()).await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);
    assert_eq!(disposed_with(&email), []);
    drop(answers);
    settle(&core).await?;
    assert_eq!(disposed_with(&email), [Data::Erase]);
    assert_eq!((email.count(Hook::Build), email.count(Hook::Start)), (2, 1));
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);
    assert_eq!(open_erases(&store)?, 0);
    is_applied(&core, ChangeStatus::Settled).await?;
    ends(&core).await
}

/// The same, and `email` waits for a part that does not come: the next program erases it.
#[tokio::test(start_paused = true)]
async fn p10_what_waits_for_a_part_when_it_is_removed_is_erased_later() -> anyhow::Result<()> {
    for lacks in Lacks::ALL {
        let what = format!("{lacks:?}");
        let store = KeptStore::default();
        let core = starts(&Scripts::new(), &store, &vault(), true).await?;
        applied(&core, yaml(&with_password())?).await?;
        let store = ends_now(core, &store).await;

        let scripts = Scripts::new();
        let has_the_reactions = lacks != Lacks::Plugin;
        let host = lacks.host();
        let core = starts_in_part(&scripts, &store, &host, has_the_reactions).await?;
        settle(&core).await?;
        applied(&core, Request::removal("email")).await?;
        assert_eq!(scripts.script("email").calls().len(), 0, "{what}");
        assert_eq!(names(&core).await?, ["big-orders", "orders"], "{what}");
        assert_eq!(open_erases(&store)?, 1, "{what}");
        is_applied(&core, ChangeStatus::Settled).await?;
        let store = ends_now(core, &store).await;

        let core = starts(&scripts, &store, &vault(), true).await?;
        settle(&core).await?;
        assert_eq!(
            disposed_with(&scripts.script("email")),
            [Data::Erase],
            "{what}"
        );
        assert_eq!(open_erases(&store)?, 0, "{what}");
        ends(&core).await?;
    }
    Ok(())
}

/// Two components of one name are to be erased, and each has a name of its own.
#[tokio::test(start_paused = true)]
async fn p10_k1_two_erases_of_one_name_do_not_wait_for_each_other() -> anyhow::Result<()> {
    let definition = with_password();
    let (store, first) = an_open_erase(&definition).await?;
    let scripts = Scripts::new();
    let email = scripts.script("email");
    let no = || Error::permanent("no");
    email.fail_next(Hook::Dispose, no());
    let core = starts(&scripts, &store, &vault(), true).await?;
    settle(&core).await?;
    applied(&core, yaml(&definition)?).await?;
    let second = core.component("email").await?.id;
    email.fail_next(Hook::Dispose, no());
    applied(&core, Request::removal("email")).await?;
    let store = ends_now(core, &store).await;
    assert_eq!(open_erases(&store)?, 2);

    let (scripts, host) = (Scripts::new(), vault());
    let answers = host.hold_secrets().await;
    let core = starts(&scripts, &store, &host, true).await?;
    a_moment().await;
    let mut both = [first, second].map(|id| format!("email-{id}"));
    both.sort();
    let [one, other] = &both;
    assert_eq!(names(&core).await?, ["big-orders", one, other, "orders"]);
    drop(answers);
    settle(&core).await?;
    assert_eq!(disposed_with(&scripts.script("email")), [Data::Erase; 2]);
    assert_eq!(open_erases(&store)?, 0);
    ends(&core).await
}

/// The last program has left the erases of `email` and `audit`. Both objects are built while a
/// change is carried out, so one pass removes them. The `dispose` of `audit` fails once in it.
/// `email`, which was told already, leaves with the next try too (P8, P12).
#[tokio::test(start_paused = true)]
async fn p8_p12_an_erase_that_was_told_leaves_after_another_one_has_failed() -> anyhow::Result<()> {
    let password = "audit: { config: { password: '${secret:mail-password}' },";
    let audit = AUDIT.replacen("audit: {", password, 1);
    let both = with_password().replacen("secretStores:", &format!("{audit}secretStores:"), 1);
    let (scripts, store) = (Scripts::new(), KeptStore::default());
    let core = starts(&scripts, &store, &vault(), true).await?;
    applied(&core, yaml(&both)?).await?;
    for name in ["email", "audit"] {
        let no = Error::permanent("no");
        scripts.script(name).fail_next(Hook::Dispose, no);
    }
    let neither = without_email(&with_password())?;
    applied(&core, Request::replace(neither)).await?;
    let store = ends_now(core, &store).await;
    assert_eq!(open_erases(&store)?, 2);

    let (scripts, host) = (Scripts::new(), vault());
    let [model, email, audit] = ["big-orders", "email", "audit"].map(|name| scripts.script(name));
    audit.fail_next(Hook::Dispose, Error::retryable("busy"));
    let answers = host.hold_secrets().await;
    let core = starts(&scripts, &store, &host, true).await?;
    a_moment().await;
    assert_eq!(names(&core).await?.len(), 4);
    let goes = model.hold(Hook::Dispose);
    let removal = core.apply(Request::removal("big-orders")).into_future();
    in_time("the removal", removal).await?;
    entered(&goes).await?;
    drop(answers);
    a_moment().await;
    assert_eq!((email.count(Hook::Build), audit.count(Hook::Build)), (1, 1));
    goes.release();
    settle(&core).await?;
    assert_eq!(disposed_with(&email), [Data::Erase]);
    assert_eq!(disposed_with(&audit), [Data::Erase; 2]);
    assert_eq!(open_erases(&store)?, 0);
    assert_eq!(names(&core).await?, ["orders"]);
    is_applied(&core, ChangeStatus::Settled).await?;
    ends(&core).await
}

/// Makes each identity provider and each secret store. It keeps what each was made from: its ID,
/// its realm or its path, and what it reads.
#[derive(Default)]
struct Parts(Mutex<Vec<String>>);

impl Parts {
    fn made(&self) -> Vec<String> {
        let mut made = std::mem::take(&mut *self.0.lock().expect("what was made"));
        made.sort();
        made
    }
}

#[async_trait]
impl ManagementResourceResolver for Parts {
    fn plan_update(
        &self,
        _: &ResourceId,
        _: &DesiredTopology,
        _: &DesiredTopology,
    ) -> anyhow::Result<Loss> {
        Ok(Loss::Object)
    }

    async fn resolve(
        &self,
        _: &str,
        _: &str,
        specification: &ResourceSpecification,
        _: &ResourceEntry,
    ) -> anyhow::Result<ResourceHandle> {
        anyhow::bail!("{} is made with what it reads", specification.id)
    }

    async fn resolve_with_dependencies(
        &self,
        _: &str,
        _: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
        reads: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<ResourceHandle> {
        let (ResourceEntry::IdentityProvider {
            provider: ProviderReference::Factory(its),
            ..
        }
        | ResourceEntry::SecretStore {
            provider: ProviderReference::Factory(its),
        }) = entry
        else {
            anyhow::bail!("{} is none of them", specification.id);
        };
        let Some(ConfigurationValue::Literal(its)) = its.configuration.get("of") else {
            anyhow::bail!("{} does not say what it is of", specification.id);
        };
        let reads: Vec<_> = reads.keys().map(ToString::to_string).collect();
        let made = format!("{} {its} {}", specification.id, reads.join(" "));
        self.0.lock().expect("what was made").push(made);
        let nothing = Arc::new(ConfigurationResolverResource(Arc::new(NoValues)));
        Ok(ResourceHandle::new(specification.purpose, nothing))
    }
}

/// A secret store in which nobody looks.
struct NoValues;

#[async_trait]
impl ConfigurationResolver for NoValues {
    fn validate_reference(&self, _: &str) -> anyhow::Result<()> {
        Ok(())
    }

    async fn resolve(&self, key: &str) -> anyhow::Result<serde_json::Value> {
        anyhow::bail!("no value for {key}")
    }
}

/// What the configuration has now of the parts that `email` used when it was removed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Now {
    /// Both as they were.
    TheSame,
    /// None of them.
    Nothing,
    /// Another `corp`, which reads the same `vault`.
    AnotherCorp,
    /// The same `corp`, which reads another `vault`.
    AnotherVault,
}

/// `email` used the identity provider `corp`, which reads the secret store `vault`. An object that
/// erases uses them as they were: those of the configuration, or the ones that the configuration
/// does not have any more. While it has one of them in another form, the erase stays open, and
/// `audit` does not wait.
#[tokio::test(start_paused = true)]
async fn p6_u7_an_erase_uses_each_resource_only_as_it_was() -> anyhow::Result<()> {
    let (corp, vault_kind) = ("test.identity-provider/corp", "test.secret-store/vault");
    let parts = |realm: &str, path: &str| {
        let key = "key: '${secret:vault/key}'";
        format!(
            "identityProviders: {{ corp: {{ kind: {corp}, config: {{ of: {realm}, {key} }} }} }}
secretStores: {{ vault: {{ kind: {vault_kind}, config: {{ of: {path} }} }} }}\n"
        )
    };
    let uses = "identity: corp, config: { needs: [identity] },";
    let first = DEFINITION.replacen("email: {", &format!("email: {{ {uses}"), 1);
    let first = first + &parts("old", "old");
    let audit = DEFINITION.replacen("email: {", &format!("audit: {{ {uses}"), 1);
    let [corp_id, vault_id] = ["identity-provider/corp", "secret-store/vault"];
    for now in [Now::TheSame, Now::Nothing, Now::AnotherCorp, Now::AnotherVault] {
        let what = format!("{now:?}");
        let made = Arc::new(Parts::default());
        let kinds = provider_kind(ResourceRole::IdentityProvider, corp)?;
        for kind in provider_kind(ResourceRole::SecretStore, vault_kind)?.descriptors() {
            kinds.register(kind)?;
        }
        let host = Plugins::new(made.clone()).providers(kinds);
        let starts = async |scripts: &Scripts, store: &KeptStore| {
            let core = program(scripts, store, &vault(), true).with_plugins(&host);
            let core = in_time("the build", core.build()).await?;
            in_time("the start", core.start()).await?;
            anyhow::Ok(core)
        };
        let (scripts, store) = (Scripts::new(), KeptStore::default());
        let core = starts(&scripts, &store).await?;
        applied(&core, yaml(&first)?).await?;
        let no = Error::permanent("no");
        scripts.script("email").fail_next(Hook::Dispose, no);
        let next = match now {
            Now::TheSame => audit.clone() + &parts("old", "old"),
            Now::AnotherCorp => audit.clone() + &parts("new", "old"),
            Now::AnotherVault => audit.clone() + &parts("old", "new"),
            Now::Nothing => DEFINITION.replacen("email: {", "audit: {", 1),
        };
        applied(&core, Request::replace(yaml(&next)?)).await?;
        let store = ends_now(core, &store).await;
        assert_eq!(open_erases(&store)?, 1, "{what}");

        made.made();
        let scripts = Scripts::new();
        let core = starts(&scripts, &store).await?;
        settle(&core).await?;
        let of = |part: &str, its: &str, reads: &str| format!("{part} \"{its}\" {reads}");
        let [corp_of, vault_of] = match now {
            Now::TheSame | Now::Nothing => ["old", "old"],
            Now::AnotherCorp => ["new", "old"],
            Now::AnotherVault => ["old", "new"],
        };
        let expected = [of(corp_id, corp_of, vault_id), of(vault_id, vault_of, "")];
        assert_eq!(made.made(), expected, "{what}");
        let is_erased = matches!(now, Now::TheSame | Now::Nothing);
        let email = scripts.script("email");
        assert_eq!(
            disposed_with(&email).len(),
            usize::from(is_erased),
            "{what}"
        );
        assert_eq!(open_erases(&store)?, usize::from(!is_erased), "{what}");
        assert_eq!(
            state(&core, "audit").await?,
            LifecycleState::Running,
            "{what}"
        );
        is_applied(&core, ChangeStatus::Settled).await?;
        let left = core.graph_control()?.desired_snapshot().resources.len();
        assert_eq!(left, if now == Now::Nothing { 0 } else { 2 }, "{what}");
        ends(&core).await?;
    }
    Ok(())
}

/// An all-or-nothing change has added `email`, which runs, and the process ends before the change
/// does. The next program puts it back, and the secret store answers late.
#[tokio::test(start_paused = true)]
async fn p10_u5_what_a_change_added_is_erased_by_the_next_program() -> anyhow::Result<()> {
    let store = KeptStore::default();
    let scripts = Scripts::new();
    let core = starts(&scripts, &store, &vault(), true).await?;
    applied(&core, Request::replace(without_email(DEFINITION)?)).await?;
    let audit = "  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }\n";
    let next = with_password().replacen("reactions:\n", &format!("reactions:\n{audit}"), 1);
    let begins = scripts.script("audit").hold(Hook::Start);
    let change = core.apply(yaml(&next)?).all_or_nothing(HOUR).into_future();
    in_time("the change", change).await?;
    entered(&begins).await?;
    a_moment().await;
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);
    let store = {
        let left = store.stored().clone();
        begins.release();
        drop(in_time("the shutdown", core.shutdown()).await);
        KeptStore::of(left)
    };

    let (scripts, host) = (Scripts::new(), vault());
    let answers = host.hold_secrets().await;
    let core = starts(&scripts, &store, &host, true).await?;
    a_moment().await;
    is_applied(&core, ChangeStatus::Changing).await?;
    drop(answers);
    settle(&core).await?;
    for name in ["email", "audit"] {
        let script = scripts.script(name);
        assert_eq!(disposed_with(&script), [Data::Erase], "{name}");
        assert_eq!(script.count(Hook::Start), 0, "{name}");
    }
    assert_eq!(open_erases(&store)?, 0);
    assert_eq!(names(&core).await?, ["big-orders", "orders"]);
    ends(&core).await
}

/// While the erase waits for the secret store, two changes are carried out. The second one takes
/// that store out of the configuration, and the build that waits goes on.
#[tokio::test(start_paused = true)]
async fn p10_u7_changes_go_on_while_an_erase_waits() -> anyhow::Result<()> {
    let (store, _) = an_open_erase(&with_password()).await?;
    let (scripts, host) = (Scripts::new(), vault());
    let [model, email] = ["big-orders", "email"].map(|name| scripts.script(name));
    let answers = host.hold_secrets().await;
    let core = starts(&scripts, &store, &host, true).await?;
    a_moment().await;
    for (setting, definition) in [(1, with_password()), (2, DEFINITION.to_owned())] {
        let next = without_email(&with_model(setting, &definition))?;
        applied_beside(&core, next).await?;
        is_applied(&core, ChangeStatus::Changing).await?;
        assert_eq!((host.secret_reads(), open_erases(&store)?), (1, 1));
    }
    assert_eq!(built_with(&model), [None, Some(1), Some(2)]);
    drop(answers);
    settle(&core).await?;
    assert_eq!(disposed_with(&email), [Data::Erase]);
    assert_eq!((email.objects().len(), open_erases(&store)?), (1, 0));
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    ends(&core).await
}

/// An all-or-nothing change comes while the erase waits for the secret store. It does not wait for
/// that: the build ends, and the next program erases.
#[tokio::test(start_paused = true)]
async fn p10_u5_an_all_or_nothing_change_does_not_wait_for_an_erase() -> anyhow::Result<()> {
    let (store, _) = an_open_erase(&with_password()).await?;
    let (scripts, host) = (Scripts::new(), vault());
    let email = scripts.script("email");
    let answers = host.hold_secrets().await;
    let core = starts(&scripts, &store, &host, true).await?;
    a_moment().await;
    assert_eq!(names(&core).await?.len(), 3);
    let change = core.apply(without_email(&with_model(1, &with_password()))?);
    let change = change.all_or_nothing(HOUR).into_future();
    in_time("the change", change).await?;
    settle(&core).await?;
    is_applied(&core, ChangeStatus::Settled).await?;
    assert_eq!(built_with(&scripts.script("big-orders")), [None, Some(1)]);
    assert_eq!(names(&core).await?, ["big-orders", "orders"]);
    assert_eq!((email.calls().len(), open_erases(&store)?), (0, 1));
    drop(answers);
    let store = ends_now(core, &store).await;

    let core = starts(&scripts, &store, &vault(), true).await?;
    settle(&core).await?;
    assert_eq!(disposed_with(&email), [Data::Erase]);
    assert_eq!(open_erases(&store)?, 0);
    ends(&core).await
}

/// The `dispose` fails twice so that it can pass, and the graph tries it again by itself, as at
/// every other removal (P8). The start makes one of these tries. What was applied before stays
/// applied.
#[tokio::test(start_paused = true)]
async fn p8_u7_a_dispose_that_fails_is_tried_again_for_an_erase() -> anyhow::Result<()> {
    let (store, _) = an_open_erase(DEFINITION).await?;
    let scripts = Scripts::new();
    let email = scripts.script("email");
    for _ in 0..2 {
        email.fail_next(Hook::Dispose, Error::retryable("busy"));
    }
    let core = starts(&scripts, &store, &vault(), true).await?;
    called(&email, Hook::Dispose, 1).await?;
    a_moment().await;
    is_applied(&core, ChangeStatus::Changing).await?;
    settle(&core).await?;
    assert_eq!(disposed_with(&email), [Data::Erase; 3]);
    assert_eq!((email.objects().len(), open_erases(&store)?), (1, 0));
    is_applied(&core, ChangeStatus::Settled).await?;
    ends(&core).await
}

/// A person starts what is there only to be erased, and has no object yet. It is erased all the
/// same.
#[tokio::test(start_paused = true)]
async fn p10_what_a_person_starts_is_erased_all_the_same() -> anyhow::Result<()> {
    let (store, id) = an_open_erase(&with_password()).await?;
    let (scripts, host) = (Scripts::new(), vault());
    let answers = host.hold_secrets().await;
    let core = starts(&scripts, &store, &host, true).await?;
    a_moment().await;
    let asking = core.clone();
    let start = async move { asking.start_component(&format!("email-{id}")).await };
    let start = tokio::spawn(start);
    a_moment().await;
    drop(answers);
    settle(&core).await?;
    // It was started, or it had left before.
    drop(in_time("the start", start).await?);
    assert_eq!(disposed_with(&scripts.script("email")), [Data::Erase]);
    assert_eq!(open_erases(&store)?, 0);
    assert_eq!(names(&core).await?, ["big-orders", "orders"]);
    is_applied(&core, ChangeStatus::Settled).await?;
    ends(&core).await
}

/// The build fails once so that it can pass. The graph tries it again by itself, so this program
/// erases (P8).
#[tokio::test(start_paused = true)]
async fn p8_u7_a_build_that_fails_once_is_tried_again_for_an_erase() -> anyhow::Result<()> {
    let (store, _) = an_open_erase(DEFINITION).await?;
    let scripts = Scripts::new();
    let email = scripts.script("email");
    email.fail_next(Hook::Initialize, Error::retryable("no connection"));
    let core = starts(&scripts, &store, &vault(), true).await?;
    settle(&core).await?;
    assert_eq!(disposed_with(&email), [Data::Keep, Data::Erase]);
    assert_eq!(open_erases(&store)?, 0);
    is_applied(&core, ChangeStatus::Settled).await?;
    ends(&core).await
}

/// The build of `email` fails after its object is there, and so does the clean-up of that object.
/// The component is removed, here or in an earlier program. The retry of a person ends the
/// clean-up as it began. Then another object is told to erase: in this program, or in the next
/// one when this one had begun with the erase already.
#[tokio::test(start_paused = true)]
async fn p10_a_component_of_a_failed_build_is_erased_when_it_leaves() -> anyhow::Result<()> {
    for is_removed_before in [false, true] {
        let what = format!("{is_removed_before}");
        let (store, id) = match is_removed_before {
            true => an_open_erase(DEFINITION).await?,
            false => {
                let store = KeptStore::default();
                let core = starts(&Scripts::new(), &store, &vault(), true).await?;
                applied(&core, yaml(DEFINITION)?).await?;
                let id = core.component("email").await?.id;
                (ends_now(core, &store).await, id)
            }
        };
        let scripts = Scripts::new();
        let email = scripts.script("email");
        email.fail_next(Hook::Initialize, Error::permanent("no"));
        email.fail_next(Hook::Dispose, Error::permanent("no"));
        let core = starts_in_part(&scripts, &store, &vault(), true).await?;
        settle(&core).await?;
        let name = match is_removed_before {
            true => format!("email-{id}"),
            false => "email".to_owned(),
        };
        assert_eq!(
            state(&core, &name).await?,
            LifecycleState::Creating,
            "{what}"
        );
        assert_eq!(disposed_with(&email), [Data::Keep], "{what}");
        if !is_removed_before {
            applied(&core, Request::removal("email")).await?;
        }
        assert!(
            is_a_clean_up_of(&name, &core.needs_fixing().await?),
            "{what}"
        );
        assert_eq!(open_erases(&store)?, 1, "{what}");
        // It can say that nothing has this name any more.
        drop(in_time("the retry", core.retry_component(&name)).await);
        settle(&core).await?;
        let mut told = vec![Data::Keep; 2];
        if !is_removed_before {
            told.push(Data::Erase);
        }
        assert_eq!(disposed_with(&email), told, "{what}");
        assert_eq!(
            open_erases(&store)?,
            usize::from(is_removed_before),
            "{what}"
        );
        assert_eq!(names(&core).await?, ["big-orders", "orders"], "{what}");
        is_applied(&core, ChangeStatus::Settled).await?;
        ends(&core).await?;
    }
    Ok(())
}

/// The first program has saved a snapshot with `email` and removed it then. Its process ends
/// before that is erased.
async fn removed_after_a_snapshot() -> anyhow::Result<(KeptStore, ComponentId)> {
    let (scripts, store) = (Scripts::new(), KeptStore::default());
    let core = starts(&scripts, &store, &vault(), true).await?;
    applied(&core, yaml(&with_password())?).await?;
    core.save_snapshot("with-email").await?;
    let id = core.component("email").await?.id;
    let no = Error::permanent("no");
    scripts.script("email").fail_next(Hook::Dispose, no);
    applied(&core, Request::removal("email")).await?;
    drop(in_time("the shutdown", core.shutdown()).await);
    assert_eq!(open_erases(&store)?, 1);
    Ok((store, id))
}

/// A snapshot has `email` with its ID, and brings it back while the erase waits for the secret
/// store. It is a component of the configuration again, and runs as any new one does.
#[tokio::test(start_paused = true)]
async fn u8_p10_a_snapshot_brings_back_what_is_still_to_be_erased() -> anyhow::Result<()> {
    for is_whole in [false, true] {
        let what = format!("{is_whole}");
        let (store, id) = removed_after_a_snapshot().await?;
        let (scripts, host) = (Scripts::new(), vault());
        let email = scripts.script("email");
        let answers = host.hold_secrets().await;
        let core = starts(&scripts, &store, &host, true).await?;
        a_moment().await;
        let own = format!("email-{id}");
        assert_eq!(
            names(&core).await?,
            ["big-orders", &own, "orders"],
            "{what}"
        );
        let back = core.apply_snapshot("with-email");
        let back = match is_whole {
            true => back.all_or_nothing(HOUR),
            false => back,
        };
        in_time("the snapshot", back.into_future()).await?;
        let has_left = async {
            while names(&core).await?.contains(&own) {
                a_moment().await;
            }
            anyhow::Ok(())
        };
        in_time("the build for the erase", has_left).await?;
        drop(answers);
        settle(&core).await?;
        // One that is cut ends before the next one begins.
        assert_eq!(host.most_at_once(), 1, "{what}");
        assert_eq!(disposed_with(&email), [], "{what}");
        assert_eq!(core.component("email").await?.id, id, "{what}");
        assert_eq!(
            state(&core, "email").await?,
            LifecycleState::Running,
            "{what}"
        );
        assert_eq!(
            names(&core).await?,
            ["big-orders", "email", "orders"],
            "{what}"
        );
        is_applied(&core, ChangeStatus::Settled).await?;
        push(&scripts.script("orders"), 1).await?;
        in_time("the graph", core.idle()).await?;
        assert_eq!(email.received().len(), 1, "{what}");
        // It is removed again, and erased once.
        applied(&core, Request::removal("email")).await?;
        assert_eq!(disposed_with(&email), [Data::Erase], "{what}");
        assert_eq!(open_erases(&store)?, 0, "{what}");
        ends(&core).await?;
    }
    Ok(())
}

/// The same, and the removal of another `email` waits for a retry. So the first one leaves the
/// graph, waits for its name, and runs when that is free.
#[tokio::test(start_paused = true)]
async fn u8_t3_what_a_snapshot_brings_back_waits_for_its_name() -> anyhow::Result<()> {
    let (store, id) = removed_after_a_snapshot().await?;
    let (scripts, host) = (Scripts::new(), vault());
    let email = scripts.script("email");
    let answers = host.hold_secrets().await;
    let core = starts(&scripts, &store, &host, true).await?;
    applied_beside(&core, yaml(DEFINITION)?).await?;
    email.fail_next(Hook::Dispose, Error::permanent("no"));
    applied_beside(&core, Request::removal("email")).await?;
    called(&email, Hook::Dispose, 1).await?;
    assert_eq!(names(&core).await?.len(), 4);
    let back = core.apply_snapshot("with-email").into_future();
    in_time("the snapshot", back).await?;
    a_moment().await;
    assert_eq!(names(&core).await?, ["big-orders", "email", "orders"]);
    assert_eq!(core.status().await?.applied_revision, None);
    assert_ne!(core.component("email").await?.id, id);
    drop(answers);
    in_time("the retry", core.retry_component("email")).await?;
    settle(&core).await?;
    assert_eq!(core.component("email").await?.id, id);
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);
    assert_eq!(disposed_with(&email), [Data::Erase; 2]);
    is_applied(&core, ChangeStatus::Settled).await?;
    ends(&core).await
}

/// The clean-up of `email` has failed for good, in this program or in the one after its removal.
/// The snapshot brings it back, and the retry ends the clean-up, so that it runs.
#[tokio::test(start_paused = true)]
async fn u8_p8_a_snapshot_brings_back_what_waits_for_the_retry_of_its_clean_up(
) -> anyhow::Result<()> {
    for is_removed_before in [false, true] {
        let what = format!("{is_removed_before}");
        let scripts = Scripts::new();
        let email = scripts.script("email");
        let no = || Error::permanent("no");
        // What is there only to erase has a name of its own.
        let (core, name) = match is_removed_before {
            true => {
                let (store, id) = removed_after_a_snapshot().await?;
                email.fail_next(Hook::Dispose, no());
                let core = starts(&scripts, &store, &vault(), true).await?;
                (core, format!("email-{id}"))
            }
            false => {
                let core = starts(&scripts, &KeptStore::default(), &vault(), true).await?;
                applied(&core, yaml(DEFINITION)?).await?;
                core.save_snapshot("with-email").await?;
                email.fail_next(Hook::Dispose, no());
                applied(&core, Request::removal("email")).await?;
                (core, "email".to_owned())
            }
        };
        settle(&core).await?;
        let back = core.apply_snapshot("with-email").into_future();
        in_time("the snapshot", back).await?;
        settle(&core).await?;
        assert_eq!(
            state(&core, &name).await?,
            LifecycleState::Disposing,
            "{what}"
        );
        let causes = core.needs_fixing().await?;
        assert!(is_a_clean_up_of(&name, &causes), "{what}: {causes:?}");
        let held = &causes[0].holds_back;
        assert!(held.iter().any(|it| it == "email"), "{what}: {held:?}");
        in_time("the retry", core.retry_component(&name)).await?;
        settle(&core).await?;
        assert_eq!(
            state(&core, "email").await?,
            LifecycleState::Running,
            "{what}"
        );
        assert_eq!(disposed_with(&email), [Data::Erase; 2], "{what}");
        assert_eq!(
            names(&core).await?,
            ["big-orders", "email", "orders"],
            "{what}"
        );
        is_applied(&core, ChangeStatus::Settled).await?;
        ends(&core).await?;
    }
    Ok(())
}

/// The program could not erase `email`, and cannot build it either when the snapshot brings it
/// back. It is removed again, and the next program erases it.
#[tokio::test(start_paused = true)]
async fn u8_p10_a_snapshot_brings_back_what_a_program_could_not_erase() -> anyhow::Result<()> {
    let (store, _) = removed_after_a_snapshot().await?;
    let scripts = Scripts::new();
    let email = scripts.script("email");
    let core = starts(&scripts, &store, &Lacks::Secret.host(), true).await?;
    settle(&core).await?;
    is_applied(&core, ChangeStatus::Settled).await?;
    let back = core.apply_snapshot("with-email").into_future();
    in_time("the snapshot", back).await?;
    settle(&core).await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::CreationFailed);
    applied(&core, Request::removal("email")).await?;
    assert_eq!(email.calls().len(), 0);
    assert!(open_erases(&store)? > 0);
    assert_eq!(names(&core).await?, ["big-orders", "orders"]);
    let store = ends_now(core, &store).await;

    let core = starts(&scripts, &store, &vault(), true).await?;
    settle(&core).await?;
    assert_eq!(disposed_with(&email), [Data::Erase]);
    assert_eq!(open_erases(&store)?, 0);
    ends(&core).await
}

/// The erase fails for good. A host reads it under the name of its own, and the retry of that
/// name does it. The configuration is applied all the time.
#[tokio::test(start_paused = true)]
async fn p8_p13_a_failed_erase_is_retried_under_its_own_name() -> anyhow::Result<()> {
    let (store, id) = an_open_erase(DEFINITION).await?;
    let scripts = Scripts::new();
    let email = scripts.script("email");
    email.fail_next(Hook::Dispose, Error::permanent("no"));
    let core = starts(&scripts, &store, &vault(), true).await?;
    settle(&core).await?;
    is_applied(&core, ChangeStatus::Settled).await?;
    let name = format!("email-{id}");
    let causes = core.needs_fixing().await?;
    assert!(is_a_clean_up_of(&name, &causes), "{causes:?}");
    assert_eq!(open_erases(&store)?, 1);
    // Another `email` does not wait for it, and neither does an all-or-nothing change.
    applied(&core, yaml(DEFINITION)?).await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);
    let change = core.apply(yaml(&with_model(1, DEFINITION))?);
    let change = change.all_or_nothing(HOUR).into_future();
    in_time("the change", change).await?;
    settle(&core).await?;
    assert_eq!(built_with(&scripts.script("big-orders")), [None, Some(1)]);
    assert!(is_a_clean_up_of(&name, &core.needs_fixing().await?));
    push(&scripts.script("orders"), 1).await?;
    in_time("the retry", core.retry_component(&name)).await?;
    settle(&core).await?;
    assert_eq!(disposed_with(&email), [Data::Erase; 2]);
    assert_eq!(open_erases(&store)?, 0);
    assert_eq!(names(&core).await?, ["big-orders", "email", "orders"]);
    assert_eq!(core.needs_fixing().await?, []);
    ends(&core).await
}

/// A start names what it leaves failed of the configuration (unit rule 4), and not what is there
/// only to be erased.
#[tokio::test(start_paused = true)]
async fn u4_p10_a_start_does_not_name_an_erase_that_failed() -> anyhow::Result<()> {
    let (store, id) = an_open_erase(DEFINITION).await?;
    let scripts = Scripts::new();
    let no = || Error::permanent("no");
    scripts.script("email").fail_next(Hook::Dispose, no());
    scripts.script("orders").fail_next(Hook::Start, no());
    let program = program(&scripts, &store, &vault(), true);
    let core = in_time("the build", program.build()).await?;
    in_time("the start", starts_without(&core, &["orders"])).await;
    settle(&core).await?;
    let causes = core.needs_fixing().await?;
    let mut names: Vec<_> = causes.iter().map(|cause| &cause.component[..]).collect();
    names.sort_unstable();
    assert_eq!(names, [&format!("email-{id}"), "orders"]);
    ends(&core).await
}
