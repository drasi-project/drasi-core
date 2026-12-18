// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

import { DashboardDesigner, escapeHtml } from "./dashboard.js";
import { DashboardSocket } from "./websocket.js";
import { promptModal, confirmModal, showToast, openModal, closeModal } from "./modal.js";
import { initTheme, toggleTheme } from "./theme.js";
import { reThemeAllCharts, resizeAllCharts } from "./widgets.js";

// ─── Theme ──────────────────────────────────────────────────
initTheme();
document.getElementById("theme-toggle").addEventListener("click", () => {
  toggleTheme();
  reThemeAllCharts();
});

// ─── DOM References ─────────────────────────────────────────
const listView = document.getElementById("dashboard-list-view");
const editorView = document.getElementById("dashboard-editor-view");
const dashboardListElement = document.getElementById("dashboard-list");
const draftNotice = document.getElementById("draft-notice");
const editorTitleInput = document.getElementById("editor-title");
const editorBadge = document.getElementById("editor-badge");
const editorHint = document.getElementById("editor-hint");
const queryListElement = document.getElementById("query-list");
const socketStatusElement = document.getElementById("socket-status");

const newDashboardButton = document.getElementById("new-dashboard-btn");
const backButton = document.getElementById("back-btn");
const saveButton = document.getElementById("save-dashboard-btn");
const addWidgetButton = document.getElementById("add-widget-btn");
const duplicateButton = document.getElementById("duplicate-dashboard-btn");
const exportButton = document.getElementById("export-dashboard-btn");
const signOutButton = document.getElementById("sign-out-btn");
const editorLayout = document.getElementById("editor-layout");
const sidebarCollapseButton = document.getElementById("sidebar-collapse-btn");
const sidebarExpandButton = document.getElementById("sidebar-expand-btn");

const SIDEBAR_COLLAPSED_KEY = "drasi-dashboard-sidebar-collapsed";

// ─── State ──────────────────────────────────────────────────
const designer = new DashboardDesigner("dashboard-grid");
const socket = new DashboardSocket("/ws");
let activeSubscriptions = new Set();
let currentDashboard = null;
let queries = [];
let info = { maxDraftDashboards: 0, authenticated: false, heartbeatIntervalMs: 30000 };
// The open dashboard's definition as last loaded or saved, and whether a
// draft has local edits since then.
let loadedDefinition = null;
let dirty = false;

const draftsEnabled = () => info.maxDraftDashboards > 0;

// ─── Helpers ────────────────────────────────────────────────
function normalizeDashboard(raw) {
  const dashboard = {
    id: raw.id ?? null,
    name: raw.name ?? "Untitled Dashboard",
    source: raw.source ?? "draft",
    readOnly: !!raw.readOnly,
    createdAt: raw.createdAt ?? null,
    updatedAt: raw.updatedAt ?? null,
    widgets: Array.isArray(raw.widgets) ? raw.widgets : [],
  };
  if (raw.gridOptions) dashboard.gridOptions = raw.gridOptions;
  return dashboard;
}

// JSON with object keys sorted, so equal definitions compare equal.
function canonical(value) {
  if (Array.isArray(value)) return `[${value.map(canonical).join(",")}]`;
  if (value && typeof value === "object") {
    return `{${Object.keys(value).sort().map((key) => `${JSON.stringify(key)}:${canonical(value[key])}`).join(",")}}`;
  }
  return JSON.stringify(value ?? null);
}

function definitionKey(dashboard) {
  return canonical({
    name: dashboard.name,
    readOnly: !!dashboard.readOnly,
    gridOptions: dashboard.gridOptions ?? null,
    widgets: (dashboard.widgets ?? []).map(({ id, type, title, grid, config }) => (
      { id, type, title, grid: { x: grid?.x, y: grid?.y, w: grid?.w, h: grid?.h }, config }
    )),
  });
}

// The dashboard as it is declared in a Reaction's `dashboards` setting.
function definitionOf(dashboard) {
  const slug = (dashboard.name ?? "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 63)
    .replace(/-+$/g, "");
  const id = dashboard.readOnly && dashboard.id ? dashboard.id : (slug || "dashboard");
  const definition = { id, name: dashboard.name };
  if (dashboard.gridOptions) definition.gridOptions = dashboard.gridOptions;
  definition.widgets = dashboard.widgets.map(({ id: widgetId, type, title, grid, config }) => (
    { id: widgetId, type, title, grid, config }
  ));
  return definition;
}

// ─── Sign-in ────────────────────────────────────────────────
// The server accepts the token configured on the Reaction (authToken) and
// stores it in an HttpOnly session cookie that the browser sends with every
// API request and the WebSocket handshake.
let signingIn = null;

function signIn() {
  if (signingIn) return signingIn;
  signingIn = new Promise((resolve, reject) => {
    let settled = false;
    const form = document.createElement("form");
    form.className = "modal-form";
    const label = document.createElement("label");
    label.className = "form-label";
    label.textContent = "Access token";
    label.htmlFor = "sign-in-token";
    const input = document.createElement("input");
    input.type = "password";
    input.id = "sign-in-token";
    input.className = "form-input";
    input.autocomplete = "current-password";
    const help = document.createElement("p");
    help.className = "form-help";
    help.textContent = "This dashboard is protected by the token configured on its Reaction (authToken).";
    const failure = document.createElement("p");
    failure.className = "form-error";
    failure.hidden = true;
    form.append(label, input, help, failure);

    const submit = async () => {
      const response = await fetch("/api/session", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ token: input.value }),
      }).catch(() => null);
      if (response?.ok) {
        settled = true;
        signingIn = null;
        closeModal();
        resolve();
        return;
      }
      failure.textContent = response?.status === 401
        ? "That token is not valid."
        : `Sign-in failed${response ? ` (${response.status})` : ""}.`;
      failure.hidden = false;
      input.select();
    };
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      submit();
    });
    openModal({
      title: "Sign in",
      body: form,
      size: "sm",
      actions: [{ label: "Sign in", variant: "primary", action: submit }],
      onClose: () => {
        if (settled) return;
        signingIn = null;
        reject(new Error("Sign-in is required"));
      },
    });
    window.setTimeout(() => input.focus(), 50);
  });
  return signingIn;
}

async function apiJson(url, options = {}) {
  for (let attempt = 0; ; attempt += 1) {
    const response = await fetch(url, {
      ...options,
      headers: { "Content-Type": "application/json", ...(options.headers ?? {}) },
    });
    if (response.status === 401 && attempt === 0) {
      await signIn();
      continue;
    }
    if (response.status === 204) return null;
    const body = await response.json().catch(() => null);
    if (!response.ok) throw new Error(body?.error ?? `${response.status} ${response.statusText}`);
    return body;
  }
}

// ─── View Navigation ────────────────────────────────────────
function showListView() {
  listView.classList.add("active");
  editorView.classList.remove("active");
}

function showEditorView() {
  editorView.classList.add("active");
  listView.classList.remove("active");
}

// ─── Sidebar Collapse ───────────────────────────────────────
function applySidebarCollapsed(collapsed) {
  editorLayout.classList.toggle("sidebar-collapsed", collapsed);
  sidebarCollapseButton.setAttribute("aria-expanded", String(!collapsed));
  // Let the layout settle, then reflow charts to the new canvas width.
  window.setTimeout(() => resizeAllCharts(), 50);
}

function setSidebarCollapsed(collapsed) {
  try {
    localStorage.setItem(SIDEBAR_COLLAPSED_KEY, collapsed ? "1" : "0");
  } catch (error) {
    // Ignore storage errors (e.g. private mode); collapse still works in-session.
  }
  applySidebarCollapsed(collapsed);
}

function initSidebarCollapsed() {
  let collapsed = false;
  try {
    collapsed = localStorage.getItem(SIDEBAR_COLLAPSED_KEY) === "1";
  } catch (error) {
    collapsed = false;
  }
  applySidebarCollapsed(collapsed);
}

// ─── Socket Status ──────────────────────────────────────────
function setSocketStatus(status) {
  const textEl = socketStatusElement.querySelector(".status-text");
  if (textEl) textEl.textContent = status;
  socketStatusElement.classList.toggle("connected", status === "Connected");
}

// ─── Query List ─────────────────────────────────────────────
async function refreshQueryList() {
  const response = await apiJson("/api/queries", { method: "GET" });
  const available = Array.isArray(response?.queries) ? response.queries : [];
  queries = available.map((query) => query.name);
  designer.setQueries(queries);

  queryListElement.innerHTML = available.length > 0
    ? available
      .map((query) => `<span class="query-chip" title="${escapeHtml(`${query.component}/${query.port}`)}">${escapeHtml(query.name)}</span>`)
      .join(" ")
    : `<span class="hint">No queries available</span>`;
}

// ─── Dashboard List ─────────────────────────────────────────
function renderDashboardList(dashboards) {
  dashboardListElement.innerHTML = "";
  const drafts = dashboards.filter((dashboard) => !dashboard.readOnly);
  draftNotice.hidden = drafts.length === 0;

  if (dashboards.length === 0) {
    const action = draftsEnabled()
      ? `<p>Declare dashboards in the Reaction's <code>dashboards</code> setting, or design a draft here and export it.</p>
         <button id="empty-state-create-btn" type="button" class="btn btn-primary">
           <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round"><line x1="12" y1="5" x2="12" y2="19"/><line x1="5" y1="12" x2="19" y2="12"/></svg>
           New Draft
         </button>`
      : `<p>Declare dashboards in the Reaction's <code>dashboards</code> setting.</p>`;
    dashboardListElement.innerHTML = `
      <div class="empty-state">
        <svg class="empty-state-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1" stroke-linecap="round">
          <rect x="3" y="3" width="7" height="7" rx="1.5"/>
          <rect x="14" y="3" width="7" height="7" rx="1.5"/>
          <rect x="3" y="14" width="7" height="7" rx="1.5"/>
          <rect x="14" y="14" width="7" height="7" rx="1.5"/>
        </svg>
        <h3>No dashboards yet</h3>
        ${action}
      </div>`;
    document.getElementById("empty-state-create-btn")?.addEventListener("click", createNewDashboard);
    return;
  }

  for (const dashboard of dashboards) {
    const widgetCount = dashboard.widgets?.length ?? 0;
    const card = document.createElement("article");
    card.className = "dashboard-card";
    const origin = dashboard.readOnly
      ? `<span class="source-badge source-config" title="Declared in the Reaction resource">Configured</span>`
      : `<span class="source-badge source-draft" title="Kept in memory only; lost when the Worker restarts">Draft</span>`;
    const when = dashboard.updatedAt
      ? `<span>${escapeHtml(new Date(dashboard.updatedAt).toLocaleString(undefined, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" }))}</span>`
      : "";
    card.innerHTML = `
      <div class="card-title-row"><h3>${escapeHtml(dashboard.name)}</h3>${origin}</div>
      <div class="meta">
        ${when}
        <span class="widget-count-badge">
          <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/></svg>
          ${widgetCount} widget${widgetCount !== 1 ? "s" : ""}
        </span>
      </div>
      <div class="actions">
        <button type="button" class="btn btn-ghost" data-action="open">Open</button>
        ${dashboard.readOnly && draftsEnabled() ? `<button type="button" class="btn btn-ghost" data-action="copy">Copy to Draft</button>` : ""}
        ${dashboard.readOnly ? "" : `<button type="button" class="btn btn-ghost btn-danger-text" data-action="delete">Delete</button>`}
      </div>
    `;

    card.querySelector('[data-action="open"]').addEventListener("click", () => openDashboard(dashboard.id));
    card.querySelector('[data-action="copy"]')?.addEventListener("click", () => copyToDraft(dashboard));
    card.querySelector('[data-action="delete"]')?.addEventListener("click", async () => {
      const ok = await confirmModal({
        title: "Delete Draft",
        message: `Delete the draft "${dashboard.name}"? Drafts are not stored anywhere else.`,
        confirmLabel: "Delete",
        confirmVariant: "danger",
      });
      if (!ok) return;
      try {
        await apiJson(`/api/dashboards/${encodeURIComponent(dashboard.id)}`, { method: "DELETE" });
        showToast("Draft deleted", "info");
        await refreshDashboards();
      } catch (e) {
        showToast(`Delete failed: ${e.message}`, "error");
      }
    });

    dashboardListElement.appendChild(card);
  }
}

async function refreshDashboards() {
  try {
    const dashboards = await apiJson("/api/dashboards", { method: "GET" });
    renderDashboardList(Array.isArray(dashboards) ? dashboards : []);
  } catch (e) {
    showToast(`Failed to load dashboards: ${e.message}`, "error");
  }
}

// ─── Subscriptions ──────────────────────────────────────────
function syncSubscriptions(refreshQueries = []) {
  const next = new Set(designer.subscribedQueries());
  const toSub = new Set([
    ...Array.from(next).filter((q) => !activeSubscriptions.has(q)),
    ...refreshQueries.filter((q) => next.has(q)),
  ]);
  const toUnsub = Array.from(activeSubscriptions).filter((q) => !next.has(q));
  if (toUnsub.length > 0) socket.unsubscribe(toUnsub);
  // Subscribing requests a fresh snapshot for newly loaded or rebound widgets.
  if (toSub.size > 0) socket.subscribe(Array.from(toSub));
  activeSubscriptions = next;
}

// ─── Editor mode ────────────────────────────────────────────
function setEditorMode(dashboard) {
  const readOnly = dashboard.readOnly;
  designer.setReadOnly(readOnly);
  editorTitleInput.value = dashboard.name ?? "Dashboard";
  editorTitleInput.readOnly = readOnly;
  addWidgetButton.hidden = readOnly;
  saveButton.hidden = readOnly;
  duplicateButton.hidden = !readOnly || !draftsEnabled();
  editorBadge.classList.toggle("source-config", readOnly);
  editorBadge.classList.toggle("source-draft", !readOnly);
  editorHint.textContent = readOnly
    ? (draftsEnabled()
      ? "This dashboard is declared in the Reaction resource. Change it there, or copy it to a draft to experiment."
      : "This dashboard is declared in the Reaction resource. Change it there.")
    : "Drag and resize widgets on the grid. Click the ⚙ icon on a widget to configure it. Export the draft to keep it.";
  if (readOnly) {
    editorBadge.textContent = "Configured · read-only";
    editorBadge.title = "Declared in the Reaction resource. Change it there, or copy it to a draft.";
  } else {
    editorBadge.textContent = dashboard.id ? "Draft · not saved to Kubernetes" : "New draft · unsaved";
    editorBadge.title = "Drafts are kept only in the dashboard's memory and are lost when the Worker restarts. Export the definition and add it to the Reaction resource to keep it.";
  }
}

editorTitleInput?.addEventListener("input", () => {
  if (currentDashboard && !currentDashboard.readOnly) {
    currentDashboard.name = editorTitleInput.value;
    designer.setDashboardName(editorTitleInput.value);
  }
});

// ─── Dashboard CRUD ─────────────────────────────────────────
function showDashboard(dashboard) {
  currentDashboard = normalizeDashboard(dashboard);
  designer.loadDashboard(currentDashboard);
  setEditorMode(currentDashboard);
  syncSubscriptions(designer.subscribedQueries());
  showEditorView();
  loadedDefinition = definitionKey(currentDashboard);
  dirty = false;
}

// Reloads everything a browser shows from configuration: settings, queries,
// the dashboard list and the open dashboard. Runs after a reconnect (the sink
// may have been reconfigured or recreated) and when the server reports a
// change. Calls arriving while one runs are coalesced into one more run.
let refreshing = null;
let refreshAgain = false;

async function refreshOnce() {
  info = { ...info, ...(await apiJson("/api/info", { method: "GET" })) };
  newDashboardButton.hidden = !draftsEnabled();
  await refreshQueryList();
  await refreshDashboards();
  const open = currentDashboard;
  if (!editorView.classList.contains("active") || !open?.id) return;
  const response = await fetch(`/api/dashboards/${encodeURIComponent(open.id)}`);
  if (response.status === 404) {
    showToast(`"${open.name}" no longer exists`, "warning");
    showListView();
    return;
  }
  if (!response.ok) throw new Error(`${response.status} ${response.statusText}`);
  const fresh = normalizeDashboard(await response.json());
  if (definitionKey(fresh) === loadedDefinition) {
    setEditorMode(currentDashboard);
    return;
  }
  if (!fresh.readOnly && dirty) {
    showToast("This draft was changed elsewhere. Save to keep your version, or reopen it.", "warning", 6000);
    return;
  }
  showDashboard(fresh);
  showToast(`"${fresh.name}" was updated`, "info");
}

function refreshDefinitions(attempt = 0) {
  if (refreshing) {
    refreshAgain = true;
    return refreshing;
  }
  refreshing = refreshOnce()
    .catch((error) => {
      // The dashboard may be pausing or restarting; try again shortly.
      if (attempt < 5) window.setTimeout(() => refreshDefinitions(attempt + 1), 1000 * (attempt + 1));
      else showToast(`Could not reload dashboards: ${error.message}`, "error");
    })
    .finally(() => {
      refreshing = null;
      if (refreshAgain) {
        refreshAgain = false;
        refreshDefinitions();
      }
    });
  return refreshing;
}

async function openDashboard(id) {
  try {
    showDashboard(await apiJson(`/api/dashboards/${encodeURIComponent(id)}`, { method: "GET" }));
  } catch (e) {
    showToast(`Failed to open dashboard: ${e.message}`, "error");
  }
}

async function createNewDashboard() {
  const name = await promptModal({
    title: "New Draft",
    label: "Dashboard Name",
    placeholder: "e.g. Stock Market Monitor",
    defaultValue: "New Dashboard",
  });
  if (!name) return;
  showDashboard({ id: null, name, source: "draft", readOnly: false, widgets: [] });
}

function draftPayload(dashboard) {
  const payload = { name: dashboard.name, widgets: dashboard.widgets };
  if (dashboard.gridOptions) payload.gridOptions = dashboard.gridOptions;
  return payload;
}

async function copyToDraft(dashboard) {
  try {
    const source = normalizeDashboard(dashboard);
    const saved = await apiJson("/api/dashboards", {
      method: "POST",
      body: JSON.stringify(draftPayload({ ...source, name: `${source.name} (draft)` })),
    });
    showToast("Copied to a draft", "success");
    showDashboard(saved);
    await refreshDashboards();
  } catch (e) {
    showToast(`Copy failed: ${e.message}`, "error");
  }
}

async function saveCurrentDashboard() {
  const dashboard = designer.getDashboard();
  if (!dashboard || currentDashboard?.readOnly) return;
  try {
    const body = JSON.stringify(draftPayload(dashboard));
    const saved = dashboard.id
      ? await apiJson(`/api/dashboards/${encodeURIComponent(dashboard.id)}`, { method: "PUT", body })
      : await apiJson("/api/dashboards", { method: "POST", body });
    // Update the identity without reloading, so rows already shown stay.
    currentDashboard = normalizeDashboard(saved);
    designer.updateDashboardMeta(currentDashboard);
    setEditorMode(currentDashboard);
    loadedDefinition = definitionKey(currentDashboard);
    dirty = false;
    await refreshDashboards();
    showToast("Draft saved in memory — export it to keep it", "success");
  } catch (e) {
    showToast(`Save failed: ${e.message}`, "error");
  }
}

function exportCurrentDashboard() {
  const dashboard = designer.getDashboard();
  if (!dashboard) return;
  const text = JSON.stringify(definitionOf({ ...currentDashboard, ...dashboard }), null, 2);
  const body = document.createElement("div");
  body.className = "modal-form";
  const help = document.createElement("p");
  help.className = "form-help";
  help.textContent = "Add this entry to spec.config.dashboards of the Reaction resource (JSON is valid YAML). Declared dashboards are read-only here and survive restarts.";
  const area = document.createElement("textarea");
  area.className = "form-textarea export-text";
  area.readOnly = true;
  area.value = text;
  body.append(help, area);
  openModal({
    title: "Export Dashboard",
    body,
    size: "lg",
    actions: [
      { label: "Close", variant: "ghost", action: () => closeModal() },
      {
        label: "Copy",
        variant: "primary",
        action: async () => {
          try {
            await navigator.clipboard.writeText(text);
            showToast("Definition copied", "success");
          } catch (error) {
            area.select();
            showToast("Select the text and copy it", "info");
          }
        },
      },
    ],
  });
}

// ─── Event Bindings ─────────────────────────────────────────
function bindEvents() {
  newDashboardButton.addEventListener("click", createNewDashboard);
  backButton.addEventListener("click", async () => {
    showListView();
    await refreshDashboards();
  });
  saveButton.addEventListener("click", saveCurrentDashboard);
  addWidgetButton.addEventListener("click", () => designer.openWidgetPicker());
  duplicateButton.addEventListener("click", () => currentDashboard && copyToDraft(designer.getDashboard()));
  exportButton.addEventListener("click", exportCurrentDashboard);
  signOutButton.addEventListener("click", async () => {
    await fetch("/api/session", { method: "DELETE" }).catch(() => null);
    window.location.reload();
  });

  sidebarCollapseButton.addEventListener("click", () => setSidebarCollapsed(true));
  sidebarExpandButton.addEventListener("click", () => setSidebarCollapsed(false));

  designer.onChanged((dashboard, refreshQueries) => {
    if (!dashboard) return;
    if (!currentDashboard?.readOnly) dirty = true;
    currentDashboard = { ...currentDashboard, ...dashboard };
    syncSubscriptions(refreshQueries);
  });
  designer.onResync((query) => socket.resync(query));
}

// ─── WebSocket ──────────────────────────────────────────────
function bootSocket() {
  socket.setHeartbeatInterval(info.heartbeatIntervalMs);
  socket.onStatus(setSocketStatus);
  socket.onQueryResult((msg) => designer.handleQueryResult(msg));
  socket.onQuerySnapshot((msg) => designer.handleQuerySnapshot(msg));
  socket.onQueryError((msg) => designer.handleQueryError(msg));
  // A refused handshake looks like a closed socket: check the session.
  socket.onClosed(() => apiJson("/api/info", { method: "GET" }).catch(() => null));
  // Definitions may have changed while disconnected, or while connected.
  socket.onReconnected(() => refreshDefinitions());
  socket.onDefinitionsChanged(() => refreshDefinitions());
  socket.start();
}

// ─── Init ───────────────────────────────────────────────────
async function init() {
  designer.init();
  bindEvents();
  initSidebarCollapsed();
  info = { ...info, ...(await apiJson("/api/info", { method: "GET" })) };
  newDashboardButton.hidden = !draftsEnabled();
  signOutButton.hidden = !info.authenticated;
  bootSocket();
  await refreshQueryList();
  await refreshDashboards();
}

init().catch((error) => {
  console.error("Failed to initialize dashboard UI", error);
  showToast(`Initialization failed: ${error.message}`, "error");
});
