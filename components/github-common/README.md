# drasi-github-common

Code the GitHub plugins share: the GitHub source, its paired bootstrap provider,
the GitHub App identity provider, and reactions that call GitHub. It registers
no kinds and does not depend on those components.

| Module | Holds |
|---|---|
| `rest` | `GitHubClient`: the REST client. It pins the API version (`X-GitHub-Api-Version`, `API_VERSION`), follows `Link: rel="next"` pagination up to `max_pages`, stays on the configured API origin, bounds response bodies, and retries a refused token once after invalidating it. Every failure is a `GitHubError` that tells a transient one (connection loss, timeout, 5xx, 429, or a 403 that carries rate-limit signals) from a refusal, with GitHub's `retry_after`. `GitHubClientOptions::for_api(url)` sets the defaults. `graphql` runs a GraphQL query at the endpoint beside the REST API (`graphql_url`: `https://api.github.com/graphql`, or `https://<host>/api/graphql` for GitHub Enterprise Server); GraphQL errors are refusals, except `RATE_LIMITED`, and a part GitHub cannot find is `null`. |
| `auth` | `TokenProvider`: tokens by `TokenScope` (`Repository`, `Owner`, `App`). There are three implementations. `StaticToken` holds a fixed token, such as a fine-grained personal access token for development. `GitHubApp` signs the App's JWT from its private key, finds installations, and caches installation tokens until five minutes before they expire. `HostCredentials` asks the Host's on-demand credential service, which a bound identity provider (`drasi.identity-provider/github-app`) answers, and keeps each token until five minutes before it expires; one of unknown expiry is asked for again at each use, and a failure that may pass on retry is transient. |
| `webhook` | `X-Hub-Signature-256` verification in constant time (`verify`, `verify_any` for secret rotation), header names, and delivery-ID and event-name checks. |
| `repository` | `RepositoryName` (`owner/name`, case-insensitive) and `RepositorySelector` (`owner/name` or `owner/*`). |
| `ids` | Element IDs and labels of the GitHub domain model, which the source and the bootstrap provider must agree on. |
| `model` | The mapping from REST objects and webhook payloads to the domain model's nodes and relations: each `ObjectRead` holds the elements an object owns and the shared nodes it names (users, organizations, commits, labels, milestones). It includes the derived pull-request state (`checks`, `failedChecks`, `reviewDecision`, `approvals`), the links (`closes`, `sub_issue_of`), and which reads a delivery calls for, now (`refreshes`) or a moment later (`later_refreshes`). |
| `reader` | `Reader`: the reads the source makes, such as one issue or pull request with its reviews and checks, a review comment, a release with its tag's commit, a milestone, a repository with its owner, or a repository's open issues, pull requests, milestones and comments; and the GraphQL links (`queries`): the issues a pull request closes, and an issue's parent, one at a time or for every open one. |
| `testing` | Feature `test-support`: `FakeGitHub`, an in-process fake of the REST API (repositories and their owners, issues, pull requests, comments, review comments, labels, milestones, releases and sub-issues), the GraphQL queries the reader runs, the App endpoints, webhook delivery logs (paged by cursor, as GitHub pages them), Copilot agent tasks and workflow dispatches, with faults before or after a request's effect, held answers and scenario helpers, plus `signed_delivery` for signed webhook requests. The standalone driver lives in `test-infra`, as described below. |

The domain model itself is the contract in
[DOMAIN-MODEL.md](DOMAIN-MODEL.md).

Production helpers do not enable `test-support` by default. The in-process
fake and its HTTP test infrastructure are feature-gated so component
tests need neither a standalone simulator nor a sibling repository checkout.
The standalone `drasi-github-simulator` lives in
[test-infra](https://github.com/drasi-project/test-infra), at `simulators/github/`.
It exposes this fake through a standalone control API and checks its answers
against recorded GitHub responses. The embedded App key is a public test fixture,
never a credential for a real App; production signing and verification use `ring`.

API endpoints must use HTTPS. HTTP is accepted only for loopback addresses
(`localhost`, IPv4 loopback, or `::1`) so tests can use the in-process fake.
Both App JWT requests and installation-token requests are confined to the
configured REST API origin and base path.

Personal-owner wildcards combine the public user repository list with the
authenticated user's accessible repositories, or the App installation's
repositories when GitHub refuses the user endpoint for an installation token.
Both lists are paginated, filtered by owner and deduplicated by repository ID;
an inaccessible or incomplete authenticated list fails the read.

Check runs and commit statuses are paginated separately. The latest status
per context counts independently of a same-named check run. Closing-issue
references follow both the outer pull-request pages and each pull request's
nested reference pages; a page limit or a missing continuation cursor refuses
the read instead of returning a partial graph.
