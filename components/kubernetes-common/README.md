# Kubernetes common library

`drasi-kubernetes-common` shares cluster selection, API discovery, RBAC
preflight, object mapping and error classification between the
[Kubernetes Source](../sources/kubernetes/README.md) and
[Kubernetes snapshot provider](../bootstrap-providers/kubernetes/README.md).
It registers no plugin factories and uses the plugin SDK for Drasi types.

Objects have IDs `<lowercase-kind>:<metadata.uid>` in the served source's
component namespace. Optional `OWNS` relations use
`owns:<owner-uid>:<owned-uid>`, from owner to owned object. Both plugins use
the same mapper, selection schema and element-identity declaration.

The declaration compares selection and nonsecret connection settings. An
inferred cluster, default namespace, kubeconfig file or secret must resolve
to the same cluster and namespace in both components' environments; a pure
declaration cannot inspect them. Secret contents and activation credentials
never enter the identity or configuration fingerprints.

The `test-support` feature provides an in-process fake API with discovery,
pagination, list/watch, compaction, selectors and injected failures. It does
not qualify behavior against a real Kubernetes distribution.
