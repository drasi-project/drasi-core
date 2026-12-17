#!/usr/bin/env node
// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// Records GitHub's answers to the GET operations and GraphQL queries of the
// contract fixtures, redacted, into contracts/observed/. It only reads, and
// only when a maintainer runs it: by default through an authenticated `gh`
// against api.github.com, or with --api and --token against another server
// (such as the simulator, to try the recorder). Review every fixture it
// writes.
//
//   node contracts/record.mjs --repo OWNER/REPO --issue N --pull N --sha SHA \
//     [--run ID] [--hook ID] [--tag TAG] [--api URL --token TOKEN] [--output DIRECTORY]
//
// A fixture whose operation needs a value that isn't given is skipped, and so
// is a refused read (other than `page` on a delivery log, which GitHub
// refuses by design). The App's operations (a JWT) and writes are never
// recorded.

import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const API_VERSION = "2026-03-10";
const observed = fileURLToPath(new URL("./observed/", import.meta.url));

// Each fixture's operation: its path and query, with {placeholders}.
const operations = {
  "issue.json": ["repos/{owner}/{repo}/issues/{issue}", ""],
  "issues-list.json": ["repos/{owner}/{repo}/issues", "state=all&per_page=5"],
  "pull.json": ["repos/{owner}/{repo}/pulls/{pull}", ""],
  "pulls-list.json": ["repos/{owner}/{repo}/pulls", "state=all&per_page=2"],
  "pull-reviews.json": ["repos/{owner}/{repo}/pulls/{pull}/reviews", ""],
  "commit-pulls.json": ["repos/{owner}/{repo}/commits/{sha}/pulls", ""],
  "check-runs.json": ["repos/{owner}/{repo}/commits/{sha}/check-runs", ""],
  "combined-status.json": ["repos/{owner}/{repo}/commits/{sha}/status", ""],
  "issue-comments.json": ["repos/{owner}/{repo}/issues/{issue}/comments", "per_page=2"],
  "workflow-run.json": ["repos/{owner}/{repo}/actions/runs/{run}", ""],
  "repository.json": ["repos/{owner}/{repo}", ""],
  "owner-repositories.json": ["orgs/{owner}/repos", "type=all&per_page=2"],
  "hook-deliveries.json": ["repos/{owner}/{repo}/hooks/{hook}/deliveries", "per_page=2"],
  "hook-deliveries-page-param.json": ["repos/{owner}/{repo}/hooks/{hook}/deliveries", "per_page=2&page=1"],
  "pull-review-comments.json": ["repos/{owner}/{repo}/pulls/{pull}/comments", "per_page=2"],
  "milestones.json": ["repos/{owner}/{repo}/milestones", "state=open&per_page=2"],
  "release.json": ["repos/{owner}/{repo}/releases/latest", ""],
};

// The GraphQL fixtures: each operation's name, document and variables. The
// documents are drasi-github-common's `reader::queries`, which
// tests/contracts.rs checks they match.
const graphqlOperations = {
  "graphql-closing-issues.json": [
    "ClosingIssues",
    "query ClosingIssues($owner: String!, $name: String!, $number: Int!) { repository(owner: $owner, name: $name) { pullRequest(number: $number) { fullDatabaseId closingIssuesReferences(first: 100) { nodes { fullDatabaseId } } } } }",
    { number: "{pull}" },
  ],
  "graphql-open-pull-request-links.json": [
    "OpenPullRequestLinks",
    "query OpenPullRequestLinks($owner: String!, $name: String!, $cursor: String) { repository(owner: $owner, name: $name) { pullRequests(states: OPEN, first: 50, after: $cursor) { pageInfo { hasNextPage endCursor } nodes { number fullDatabaseId reviewThreads { totalCount } closingIssuesReferences(first: 25) { nodes { fullDatabaseId } } } } } }",
    {},
  ],
  "graphql-open-issue-parents.json": [
    "OpenIssueParents",
    "query OpenIssueParents($owner: String!, $name: String!, $cursor: String) { repository(owner: $owner, name: $name) { issues(states: OPEN, first: 100, after: $cursor) { pageInfo { hasNextPage endCursor } nodes { number fullDatabaseId parent { fullDatabaseId } } } } }",
    {},
  ],
  "graphql-release-commit.json": [
    "ReleaseCommit",
    "query ReleaseCommit($owner: String!, $name: String!, $tag: String!) { repository(owner: $owner, name: $name) { release(tagName: $tag) { tagCommit { oid } } } }",
    { tag: "{tag}" },
  ],
};

function options(args) {
  const values = {};
  for (let index = 0; index < args.length; index += 2) {
    const [key, value] = [args[index], args[index + 1]];
    if (!key?.startsWith("--") || value === undefined) {
      throw new Error("usage: record.mjs --repo OWNER/REPO [--issue N] [--pull N] [--sha SHA] [--run ID] [--hook ID] [--tag TAG] [--api URL --token TOKEN] [--output DIRECTORY]");
    }
    values[key.slice(2)] = value;
  }
  if (!/^[\w.-]+\/[\w.-]+$/.test(values.repo ?? "")) throw new Error("--repo must be OWNER/REPO");
  [values.owner, values.repo] = values.repo.split("/");
  if (Boolean(values.api) !== Boolean(values.token)) throw new Error("--api and --token go together");
  return values;
}

// Personal text, URLs and signatures are replaced; keys, types and nulls stay.
function redact(value, key = "", parent = "") {
  if (Array.isArray(value)) return value.map((item) => redact(item, "", key));
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value).map(([name, item]) => [name, redact(item, name, key)]));
  }
  if (typeof value !== "string") return value;
  if (key === "url" || key.endsWith("_url") || key === "href") return "https://example.invalid/REDACTED";
  if (["email", "login", "body", "title", "message", "description", "display_title", "signature", "payload", "token"].includes(key)
    || (key === "name" && ["author", "committer", "creator"].includes(parent))) {
    return "REDACTED";
  }
  return value;
}

// Runs `gh api` with `args`; answers the status, `Link` header and body.
function gh(args) {
  const result = spawnSync("gh", ["api", "--include", ...args],
    { encoding: "utf8", timeout: 30_000, maxBuffer: 16 * 1024 * 1024, shell: false });
  if (!result.stdout) throw new Error(`gh api failed for ${args.join(" ")}: ${result.stderr.trim()}`);
  const split = /\r?\n\r?\n/.exec(result.stdout);
  if (!split) throw new Error("gh api --include returned no headers");
  const headers = result.stdout.slice(0, split.index).split(/\r?\n/);
  const status = Number(headers[0].match(/\s(\d{3})\b/)?.[1]);
  const link = headers.find((line) => /^link:/i.test(line))?.replace(/^link:\s*/i, "") ?? null;
  const text = result.stdout.slice(split.index + split[0].length).trim();
  return { status, link, body: text ? JSON.parse(text) : null };
}

async function get(values, request) {
  if (values.api) {
    const response = await fetch(new URL(request, values.api), {
      headers: { authorization: `Bearer ${values.token}`, "x-github-api-version": API_VERSION },
    });
    const text = await response.text();
    return { status: response.status, link: response.headers.get("link"), body: text ? JSON.parse(text) : null };
  }
  return gh(["--method", "GET", "--header", `X-GitHub-Api-Version: ${API_VERSION}`, request]);
}

// Runs a GraphQL query. `gh api graphql` sends every field but `query` and
// `operationName` as a variable; `-F` types a number.
async function query(values, operationName, document, variables) {
  if (values.api) {
    const response = await fetch(new URL("graphql", values.api), {
      method: "POST",
      headers: { authorization: `Bearer ${values.token}`, "content-type": "application/json" },
      body: JSON.stringify({ operationName, query: document, variables }),
    });
    const text = await response.text();
    return { status: response.status, link: null, body: text ? JSON.parse(text) : null };
  }
  const fields = Object.entries(variables).flatMap(([name, value]) =>
    [typeof value === "number" ? "-F" : "-f", `${name}=${value}`]);
  return gh(["graphql", "-f", `operationName=${operationName}`, "-f", `query=${document}`, ...fields]);
}

function write(output, file, record, values) {
  if (values.api) record.provenance = { source: values.api, recorded: record.provenance.recorded, api_version: record.provenance.api_version };
  writeFileSync(join(output, file), `${JSON.stringify(record, null, 2)}\n`);
}

const values = options(process.argv.slice(2));
const output = values.output ?? observed;
mkdirSync(output, { recursive: true });
for (const [file, [template, query]] of Object.entries(operations)) {
  const path = template.replace(/\{(\w+)\}/g, (whole, name) => values[name] ?? whole);
  if (path.includes("{")) {
    console.log(`skipped ${file}: needs ${path.match(/\{\w+\}/g).join(", ")}`);
    continue;
  }
  const answer = await get(values, query ? `${path}?${query}` : path);
  if (answer.status >= 400 && file !== "hook-deliveries-page-param.json") {
    console.log(`skipped ${file}: ${answer.status} ${JSON.stringify(answer.body?.message ?? "")}`);
    continue;
  }
  const headers = answer.link
    ? { link: answer.link.replace(/<[^>]*?([?&][^>]*)>/g, (whole, params) => `<https://api.example.invalid/REDACTED${params.replace(/cursor=[^&>]+/, "cursor=CURSOR")}>`) }
    : {};
  const record = {
    provenance: { source: "live api.github.com", recorded: new Date().toISOString().slice(0, 10), api_version: API_VERSION },
    request: { method: "GET", path: template, query },
    response: { status: answer.status, headers, body: redact(answer.body) },
  };
  write(output, file, record, values);
  console.log(`recorded ${file}: ${answer.status}`);
}
for (const [file, [operationName, document, template]] of Object.entries(graphqlOperations)) {
  const variables = { owner: values.owner, name: values.repo };
  const missing = [];
  for (const [name, placeholder] of Object.entries(template)) {
    const value = values[placeholder.slice(1, -1)];
    if (value === undefined) missing.push(placeholder);
    else variables[name] = /^\d+$/.test(value) ? Number(value) : value;
  }
  if (missing.length) {
    console.log(`skipped ${file}: needs ${missing.join(", ")}`);
    continue;
  }
  const answer = await query(values, operationName, document, variables);
  if (answer.status >= 400 || answer.body?.errors) {
    console.log(`skipped ${file}: ${answer.status} ${JSON.stringify(answer.body?.errors?.[0]?.message ?? answer.body?.message ?? "")}`);
    continue;
  }
  const record = {
    provenance: { source: "live api.github.com", recorded: new Date().toISOString().slice(0, 10), api_version: "graphql" },
    request: { method: "POST", path: "graphql", query: "", operationName },
    response: { status: answer.status, headers: {}, body: redact(answer.body) },
  };
  write(output, file, record, values);
  console.log(`recorded ${file}: ${answer.status}`);
}
