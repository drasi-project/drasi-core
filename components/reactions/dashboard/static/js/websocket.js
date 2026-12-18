// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

// The dashboard WebSocket protocol.
//
// Client → server: {"type":"subscribe","queries":[...]} (re)synchronizes each
// query from a fresh snapshot; {"type":"unsubscribe","queries":[...]}.
// Server → client: query_snapshot (authoritative rows), query_result (row
// operations), query_error, dashboards_changed (reload the definitions),
// heartbeat and error. Queries are the dashboard
// sink's output aliases. Authentication uses the session cookie, which the
// browser sends with the handshake.

export class DashboardSocket {
  constructor(path = "/ws") {
    this.path = path;
    this.socket = null;
    this.subscriptions = new Set();
    this.handlers = {
      snapshot: [], result: [], queryError: [], status: [], closed: [], reconnected: [], definitions: [],
    };
    this.openedBefore = false;
    this.pendingSnapshots = new Set();
    this.reconnectDelayMs = 1000;
    this.reconnectTimer = null;
    this.watchdogTimer = null;
    this.heartbeatIntervalMs = 30000;
    this.stopped = true;
  }

  onQuerySnapshot(handler) { this.handlers.snapshot.push(handler); }
  onQueryResult(handler) { this.handlers.result.push(handler); }
  onQueryError(handler) { this.handlers.queryError.push(handler); }
  onStatus(handler) { this.handlers.status.push(handler); }
  // Called when a connection closes; the app may check authentication.
  onClosed(handler) { this.handlers.closed.push(handler); }
  // Called when a later connection opens: anything may have changed meanwhile.
  onReconnected(handler) { this.handlers.reconnected.push(handler); }
  // Called when the server reports that dashboard definitions changed.
  onDefinitionsChanged(handler) { this.handlers.definitions.push(handler); }

  setHeartbeatInterval(ms) {
    if (Number.isFinite(ms) && ms > 0) this.heartbeatIntervalMs = ms;
  }

  start() {
    if (!this.stopped && this.socket) return;
    this.stopped = false;
    this.connect();
  }

  stop() {
    this.stopped = true;
    window.clearTimeout(this.reconnectTimer);
    window.clearTimeout(this.watchdogTimer);
    this.reconnectTimer = null;
    const socket = this.socket;
    this.socket = null;
    this.pendingSnapshots.clear();
    if (socket) socket.close();
    this.notifyStatus("Disconnected");
  }

  subscribe(queries) {
    const requested = queries.filter((query) => typeof query === "string" && query.trim().length > 0);
    for (const query of requested) this.subscriptions.add(query);
    this.request(requested);
  }

  // Replaces a query's rows from a fresh snapshot.
  resync(query) {
    if (this.subscriptions.has(query)) this.request([query]);
  }

  unsubscribe(queries) {
    for (const query of queries) {
      this.subscriptions.delete(query);
      this.pendingSnapshots.delete(query);
    }
    this.send({ type: "unsubscribe", queries });
    if (this.socket?.readyState === WebSocket.OPEN && this.pendingSnapshots.size === 0) {
      this.notifyStatus("Connected");
    }
  }

  request(queries) {
    if (this.socket?.readyState !== WebSocket.OPEN || queries.length === 0) return;
    for (const query of queries) this.pendingSnapshots.add(query);
    this.notifyStatus("Synchronizing");
    this.send({ type: "subscribe", queries });
  }

  armWatchdog(socket) {
    window.clearTimeout(this.watchdogTimer);
    // Heartbeats pause while the dashboard is paused; allow for that.
    this.watchdogTimer = window.setTimeout(() => {
      if (this.socket === socket) socket.close();
    }, this.heartbeatIntervalMs * 3 + 5000);
  }

  connect() {
    if (this.stopped) return;
    window.clearTimeout(this.reconnectTimer);
    this.reconnectTimer = null;
    const protocol = window.location.protocol === "https:" ? "wss" : "ws";
    const socket = new WebSocket(`${protocol}://${window.location.host}${this.path}`);
    this.socket = socket;
    const isCurrent = () => !this.stopped && this.socket === socket;
    this.notifyStatus("Connecting");

    socket.onopen = () => {
      if (!isCurrent()) return;
      this.reconnectDelayMs = 1000;
      this.pendingSnapshots.clear();
      this.armWatchdog(socket);
      if (this.subscriptions.size > 0) this.request(Array.from(this.subscriptions));
      else this.notifyStatus("Connected");
      if (this.openedBefore) {
        for (const handler of this.handlers.reconnected) handler();
      }
      this.openedBefore = true;
    };

    socket.onmessage = (event) => {
      if (!isCurrent()) return;
      this.armWatchdog(socket);
      let payload;
      try {
        payload = JSON.parse(event.data);
      } catch (error) {
        console.warn("Ignoring invalid websocket payload", error);
        return;
      }
      switch (payload.type) {
        case "query_snapshot":
          for (const handler of this.handlers.snapshot) handler(payload);
          this.settle(payload.query);
          break;
        case "query_result":
          for (const handler of this.handlers.result) handler(payload);
          break;
        case "query_error":
          for (const handler of this.handlers.queryError) handler(payload);
          if (!payload.retryable) this.settle(payload.query);
          break;
        case "dashboards_changed":
          for (const handler of this.handlers.definitions) handler();
          break;
        case "error":
          console.warn("Dashboard server:", payload.message);
          break;
        default:
          break;
      }
    };

    socket.onclose = () => {
      if (!isCurrent()) return;
      window.clearTimeout(this.watchdogTimer);
      this.socket = null;
      this.notifyStatus("Disconnected");
      for (const handler of this.handlers.closed) handler();
      const timer = window.setTimeout(() => {
        if (this.reconnectTimer !== timer || this.stopped || this.socket) return;
        this.reconnectTimer = null;
        this.connect();
      }, this.reconnectDelayMs);
      this.reconnectTimer = timer;
      this.reconnectDelayMs = Math.min(this.reconnectDelayMs * 2, 30000);
    };

    socket.onerror = () => {
      if (!isCurrent()) return;
      this.notifyStatus("Error");
    };
  }

  settle(query) {
    this.pendingSnapshots.delete(query);
    if (this.pendingSnapshots.size === 0) this.notifyStatus("Connected");
  }

  send(payload) {
    if (!this.socket || this.socket.readyState !== WebSocket.OPEN) return;
    this.socket.send(JSON.stringify(payload));
  }

  notifyStatus(status) {
    for (const handler of this.handlers.status) handler(status);
  }
}
