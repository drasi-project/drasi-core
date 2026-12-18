// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

import {
  applyResults,
  createDefaultWidget,
  createWidgetRuntime,
  renderWidget,
  detectFields,
  describeGraphRow,
  WIDGET_TYPE_META,
  getDefaultConfig,
  AGGREGATION_MODES,
  resizeAllCharts,
  disposeWidgetChart,
  loadSnapshot,
} from "./widgets.js";
import { openModal, closeModal, showToast } from "./modal.js";

export function escapeHtml(value) {
  return String(value ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

export class DashboardDesigner {
  constructor(gridElementId) {
    this.gridElement = document.getElementById(gridElementId);
    this.grid = null;
    this.dashboard = null;
    // Rows per query (output alias), shared by every widget reading it.
    this.dataByQuery = new Map();
    // Queries without a snapshot: rows are only the changes seen live.
    this.liveOnly = new Set();
    // The latest problem per query, shown on its widgets.
    this.statusByQuery = new Map();
    this.widgetBodyByWidgetId = new Map();
    this.changeHandlers = [];
    this.resyncHandlers = [];
    this.queries = [];
    this.readOnly = false;
  }

  init() {
    this.grid = window.GridStack.init(
      { column: 12, cellHeight: 60, margin: 10, float: true },
      this.gridElement,
    );

    this.grid.on("change", (_event, items) => {
      for (const item of items) {
        const widgetId = item.id ?? item.el?.dataset?.widgetId;
        if (!widgetId) continue;
        const widget = this.getWidget(widgetId);
        if (!widget) continue;
        widget.grid = { x: item.x, y: item.y, w: item.w, h: item.h };
      }
      this.emitChanged();
    });

    // Resize ECharts when widgets are resized by the user
    this.grid.on("resizestop", () => {
      setTimeout(() => resizeAllCharts(), 50);
    });
  }

  setQueries(queries) {
    this.queries = queries || [];
  }

  onChanged(handler) { this.changeHandlers.push(handler); }

  // Called with a query whose rows must be reloaded from a fresh snapshot.
  onResync(handler) { this.resyncHandlers.push(handler); }

  // Declared dashboards are read-only: no dragging, resizing or editing.
  setReadOnly(readOnly) {
    this.readOnly = readOnly;
    this.grid?.setStatic(readOnly);
    this.gridElement.classList.toggle("read-only", readOnly);
  }

  emitChanged(refreshQueryIds = []) {
    for (const h of this.changeHandlers) h(this.getDashboard(), refreshQueryIds);
  }

  loadDashboard(dashboard) {
    this.dashboard = structuredClone(dashboard);
    this.widgetBodyByWidgetId.clear();
    this.grid.removeAll(true);
    const options = this.dashboard.gridOptions ?? {};
    this.grid.cellHeight(options.rowHeight ?? 60);
    this.grid.margin(options.margin ?? 10);
    const used = new Set(this.subscribedQueries());
    for (const query of Array.from(this.dataByQuery.keys())) {
      if (!used.has(query)) this.dataByQuery.delete(query);
    }

    for (const widget of this.dashboard.widgets) {
      this.addWidgetToGrid(widget);
      try {
        this.renderWidget(widget.id);
      } catch (err) {
        console.error(`Failed to render widget ${widget.id}`, err);
      }
    }

    // Let gridstack finish layout, then resize charts to match actual container dimensions
    setTimeout(() => resizeAllCharts(), 200);
  }

  getDashboard() {
    if (!this.dashboard) return null;
    const dashboard = structuredClone(this.dashboard);
    for (const widget of dashboard.widgets) {
      const { x = 0, y = 0, w = 4, h = 3 } = widget.grid ?? {};
      widget.grid = { x, y, w, h };
    }
    return dashboard;
  }

  // Update dashboard metadata (id, name) without reloading widgets or wiping runtime data
  updateDashboardMeta(dashboard) {
    if (!this.dashboard) return;
    this.dashboard.id = dashboard.id;
    this.dashboard.name = dashboard.name;
  }

  setDashboardName(name) {
    if (!this.dashboard) return;
    this.dashboard.name = name;
    this.emitChanged();
  }

  // ─── Widget Picker Modal ────────────────────────────────

  openWidgetPicker() {
    if (!this.dashboard) return;

    const grid = document.createElement("div");
    grid.className = "widget-picker-grid";

    for (const [type, meta] of Object.entries(WIDGET_TYPE_META)) {
      const card = document.createElement("div");
      card.className = "widget-picker-card";
      card.innerHTML = `
        <div class="widget-picker-icon" style="color:${meta.color}">${meta.icon}</div>
        <div class="widget-picker-name">${meta.name}</div>
        <div class="widget-picker-desc">${meta.description}</div>
      `;
      card.addEventListener("click", () => {
        closeModal();
        this.openConfigPanel(type, null);
      });
      grid.appendChild(card);
    }

    openModal({ title: "Add Widget", body: grid, size: "lg" });
  }

  // ─── Config Panel Modal ─────────────────────────────────

  openConfigPanel(widgetType, existingWidget) {
    const isEdit = !!existingWidget;
    const config = isEdit
      ? structuredClone(existingWidget.config ?? {})
      : getDefaultConfig(widgetType);
    const title = isEdit ? existingWidget.title : (WIDGET_TYPE_META[widgetType]?.name ?? widgetType);

    const runtime = isEdit
      ? this.dataByQuery.get(existingWidget.config?.query)
      : null;
    const detectedFields = runtime ? detectFields(runtime) : [];

    const form = document.createElement("div");
    form.className = "modal-form";

    // Title field
    form.appendChild(this._formGroup("Title", this._textInput("cfg-title", title)));

    // Query selector
    const querySelect = this._selectInput("cfg-query", this.queries, config.query ?? "");
    form.appendChild(this._formGroup("Query", querySelect));

    // Type-specific fields
    this._buildTypeConfig(form, widgetType, config, detectedFields);

    // Auto-detect fields from snapshot when creating new widgets
    const updateFieldSelects = (fields) => {
      const opts = fields.length > 0 ? fields : ["(type data first)"];
      form.querySelectorAll("select.field-select").forEach((sel) => {
        const current = sel.value;
        const emptyLabel = sel.dataset.emptyLabel;
        sel.innerHTML = "";
        if (emptyLabel != null) {
          const blank = document.createElement("option");
          blank.value = "";
          blank.textContent = emptyLabel;
          sel.appendChild(blank);
        }
        for (const f of opts) {
          if (f === "") continue;
          const opt = document.createElement("option");
          opt.value = f;
          opt.textContent = f;
          sel.appendChild(opt);
        }
        const values = [...sel.options].map((o) => o.value);
        sel.value = values.includes(current) ? current : (values[0] ?? "");
      });
      form.__refreshGraphPreview?.();
    };

    const fetchFieldsForQuery = async (query) => {
      if (!query) return;
      try {
        const resp = await fetch(`/api/queries/${encodeURIComponent(query)}/snapshot`);
        if (!resp.ok) return;
        const snapshot = await resp.json();
        const rows = (Array.isArray(snapshot.rows) ? snapshot.rows : [])
          .map((entry) => entry?.v)
          .filter((row) => row && typeof row === "object");
        form.__sampleRows = rows;
        if (rows.length > 0) {
          updateFieldSelects(Object.keys(rows[0]).sort());
        } else {
          form.__refreshGraphPreview?.();
        }
      } catch (_) { /* ignore */ }
    };

    // Listen for query changes to re-detect fields
    querySelect.addEventListener("change", () => fetchFieldsForQuery(querySelect.value));

    // Graph widgets always fetch a sample row so the mapping preview can show a real example.
    if (detectedFields.length === 0 || widgetType === "graph") {
      const initialQuery = config.query || this.queries[0] || "";
      fetchFieldsForQuery(initialQuery);
    }

    openModal({
      title: isEdit ? `Configure: ${title}` : `New ${WIDGET_TYPE_META[widgetType]?.name ?? widgetType}`,
      body: form,
      size: "md",
      actions: [
        { label: "Cancel", variant: "ghost", action: () => closeModal() },
        {
          label: isEdit ? "Apply" : "Add",
          variant: "primary",
          action: () => {
            const finalTitle = form.querySelector("#cfg-title")?.value?.trim() || title;
            const finalQueryId = form.querySelector("#cfg-query")?.value || "";
            const finalConfig = this._readTypeConfig(form, widgetType, { ...config, query: finalQueryId });

            if (isEdit) {
              const previousQueryId = existingWidget.config?.query;
              existingWidget.title = finalTitle;
              existingWidget.config = finalConfig;
              this.updateWidgetHeader(existingWidget.id, finalTitle, existingWidget.type);
              this.renderWidget(existingWidget.id);
              this.emitChanged(previousQueryId === finalQueryId ? [] : [finalQueryId]);
            } else {
              const widget = createDefaultWidget(widgetType, this.dashboard.widgets.length);
              widget.title = finalTitle;
              widget.config = finalConfig;
              this.dashboard.widgets.push(widget);
              this.addWidgetToGrid(widget);
              this.renderWidget(widget.id);
              this.emitChanged([finalQueryId]);
            }
            closeModal();
            showToast(isEdit ? "Widget updated" : "Widget added", "success");
          },
        },
      ],
    });
  }

  _buildTypeConfig(form, type, config, fields) {
    const fieldOpts = fields.length > 0 ? fields : ["(type data first)"];

    switch (type) {
      case "line_chart":
        form.appendChild(this._formGroup("X Axis Field", this._fieldSelect("cfg-xField", fieldOpts, config.xField)));
        form.appendChild(this._formGroup("Y Axis Fields (comma separated)", this._textInput("cfg-yFields", (config.yFields || []).join(", "))));
        form.appendChild(this._formGroup("Max Points", this._numberInput("cfg-maxPoints", config.maxPoints ?? 100)));
        break;
      case "bar_chart":
        form.appendChild(this._formGroup("Category Field", this._fieldSelect("cfg-catField", fieldOpts, config.categoryField)));
        form.appendChild(this._formGroup("Value Fields (comma separated)", this._textInput("cfg-valFields", (config.valueFields || []).join(", "))));
        break;
      case "pie_chart":
        form.appendChild(this._formGroup("Name Field", this._fieldSelect("cfg-nameField", fieldOpts, config.nameField)));
        form.appendChild(this._formGroup("Value Field", this._fieldSelect("cfg-valField", fieldOpts, config.valueField)));
        break;
      case "table": {
        form.appendChild(this._formGroup("Columns (comma separated, empty = auto)", this._textInput("cfg-columns", (config.columns || []).join(", "))));
        const sort = document.createElement("div");
        sort.className = "form-row";
        sort.appendChild(this._formGroup("Sort by", this._optionalFieldSelect("cfg-sortField", fieldOpts, config.sortBy?.field ?? "", "(arrival order)")));
        sort.appendChild(this._formGroup("Order", this._labeledSelect("cfg-sortOrder", [
          ["asc", "Ascending"],
          ["desc", "Descending"],
        ], config.sortBy?.order ?? "asc")));
        form.appendChild(sort);
        break;
      }
      case "gauge": {
        const row = document.createElement("div");
        row.className = "form-row";
        row.appendChild(this._formGroup("Min", this._numberInput("cfg-min", config.min ?? 0)));
        row.appendChild(this._formGroup("Max", this._numberInput("cfg-max", config.max ?? 100)));
        form.appendChild(row);
        form.appendChild(this._formGroup("Value Field", this._fieldSelect("cfg-valField", fieldOpts, config.valueField)));
        form.appendChild(this._aggregationGroup(config, fieldOpts));
        break;
      }
      case "kpi":
        form.appendChild(this._formGroup("Value Field", this._fieldSelect("cfg-valField", fieldOpts, config.valueField)));
        form.appendChild(this._formGroup("Label", this._textInput("cfg-label", config.label ?? "KPI")));
        form.appendChild(this._aggregationGroup(config, fieldOpts));
        break;
      case "text": {
        const templateArea = this._textareaInput("cfg-template", config.template ?? "");
        templateArea.style.minHeight = "160px";
        templateArea.style.fontFamily = "monospace";
        templateArea.style.fontSize = "0.8rem";
        templateArea.placeholder = `## My Dashboard Section

**{{count}}** items in result set

{{#each rows}}
- **{{this.name}}**: {{format this.value "currency"}}
{{/each}}

---
**Total**: {{format (sum "value") "currency"}}
**Average**: {{format (avg "value") "currency"}}`;
        form.appendChild(this._formGroup("Handlebars Template (Markdown)", templateArea));

        // Collapsible help section
        const helpDetails = document.createElement("details");
        helpDetails.className = "template-help";
        const summary = document.createElement("summary");
        summary.textContent = "Template Reference";
        helpDetails.appendChild(summary);
        helpDetails.innerHTML += `
          <div class="template-help-body">
            <h4>Context Variables</h4>
            <table class="help-table">
              <tr><td><code>{{rows}}</code></td><td>Array of all result rows</td></tr>
              <tr><td><code>{{count}}</code></td><td>Number of rows</td></tr>
              <tr><td><code>{{latest}}</code></td><td>Most recently changed row</td></tr>
              <tr><td><code>{{latest.fieldName}}</code></td><td>Field from latest row</td></tr>
            </table>
            <h4>Loops &amp; Conditionals</h4>
            <table class="help-table">
              <tr><td><code>{{#each rows}}...{{/each}}</code></td><td>Iterate all rows</td></tr>
              <tr><td><code>{{this.fieldName}}</code></td><td>Access field inside loop</td></tr>
              <tr><td><code>{{#if condition}}...{{/if}}</code></td><td>Conditional block</td></tr>
              <tr><td><code>{{#if (gt this.price 100)}}...{{/if}}</code></td><td>Comparison in condition</td></tr>
            </table>
            <h4>Aggregation Helpers</h4>
            <table class="help-table">
              <tr><td><code>{{sum "field"}}</code></td><td>Sum of field across all rows</td></tr>
              <tr><td><code>{{avg "field"}}</code></td><td>Average value</td></tr>
              <tr><td><code>{{min "field"}}</code></td><td>Minimum value</td></tr>
              <tr><td><code>{{max "field"}}</code></td><td>Maximum value</td></tr>
              <tr><td><code>{{count}}</code></td><td>Number of rows</td></tr>
            </table>
            <h4>Formatting Helpers</h4>
            <table class="help-table">
              <tr><td><code>{{format val "currency"}}</code></td><td>$1,234.56</td></tr>
              <tr><td><code>{{format val "percent"}}</code></td><td>12.34%</td></tr>
              <tr><td><code>{{format val "compact"}}</code></td><td>1.2M, 3.4K</td></tr>
            </table>
            <h4>Comparison Helpers</h4>
            <table class="help-table">
              <tr><td><code>{{eq a b}}</code></td><td>Equal</td></tr>
              <tr><td><code>{{gt a b}}</code> / <code>{{lt a b}}</code></td><td>Greater / Less than</td></tr>
              <tr><td><code>{{gte a b}}</code> / <code>{{lte a b}}</code></td><td>Greater/Less or equal</td></tr>
            </table>
            <h4>Links, Sorting &amp; HTML</h4>
            <table class="help-table">
              <tr><td><code>{{link url "text"}}</code></td><td>Hyperlink opening in new tab</td></tr>
              <tr><td><code>{{#sortBy rows "field"}}...{{/sortBy}}</code></td><td>Sort rows ascending</td></tr>
              <tr><td><code>{{#sortBy rows "field" "desc"}}...{{/sortBy}}</code></td><td>Sort rows descending</td></tr>
              <tr><td><code>{{#groupBy rows "field"}}{{@key}}...{{/groupBy}}</code></td><td>Group rows by field value</td></tr>
              <tr><td><code>{{replace value "search" "rep"}}</code></td><td>Replace all occurrences of a substring</td></tr>
              <tr><td><code>{{trimPrefix value "prefix"}}</code></td><td>Remove a prefix from the start of a string</td></tr>
              <tr><td><code>{{html myVar}}</code></td><td>Render raw HTML (sanitized by DOMPurify)</td></tr>
            </table>
            <h4>Markdown</h4>
            <p>Supports full Markdown: <code>**bold**</code>, <code>*italic*</code>, headings, lists, tables, code blocks, and horizontal rules.</p>
          </div>`;
        form.appendChild(helpDetails);
        break;
      }
      case "map": {
        const row = document.createElement("div");
        row.className = "form-row";
        row.appendChild(this._formGroup("Lat Field", this._fieldSelect("cfg-latField", fieldOpts, config.latField)));
        row.appendChild(this._formGroup("Lng Field", this._fieldSelect("cfg-lngField", fieldOpts, config.lngField)));
        form.appendChild(row);
        form.appendChild(this._formGroup("Value Field", this._fieldSelect("cfg-valField", fieldOpts, config.valueField)));
        break;
      }
      case "graph": {
        const hint = document.createElement("p");
        hint.className = "form-help";
        hint.textContent = "Every row adds a node. If Connects to has a value, we also draw an arrow. Rows with no neighbor stay on the graph.";
        form.appendChild(hint);

        const connector = document.createElement("div");
        connector.className = "graph-connector";
        connector.appendChild(this._formGroup("Node", this._fieldSelect(
          "cfg-nodeField",
          fieldOpts,
          config.nodeField || "node",
        )));
        const arrow = document.createElement("div");
        arrow.className = "graph-connector-arrow";
        arrow.setAttribute("aria-hidden", "true");
        arrow.textContent = "→";
        connector.appendChild(arrow);
        connector.appendChild(this._formGroup(
          "Connects to",
          this._optionalFieldSelect(
            "cfg-connectsToField",
            fieldOpts,
            config.connectsToField ?? "connects_to",
            "(none)",
          ),
        ));
        form.appendChild(connector);

        const preview = document.createElement("div");
        preview.className = "graph-mapping-preview";
        preview.id = "cfg-graph-preview";
        form.appendChild(preview);

        const extras = document.createElement("details");
        extras.className = "template-help";
        const summary = document.createElement("summary");
        summary.textContent = "Labels, colors, and size";
        extras.appendChild(summary);
        const extraBody = document.createElement("div");
        extraBody.className = "template-help-body";
        const labels = document.createElement("div");
        labels.className = "form-row";
        labels.appendChild(this._formGroup("Node label", this._optionalFieldSelect(
          "cfg-nodeLabelField",
          fieldOpts,
          config.nodeLabelField ?? "",
          "(same as node)",
        )));
        labels.appendChild(this._formGroup("Connects-to label", this._optionalFieldSelect(
          "cfg-connectsToLabelField",
          fieldOpts,
          config.connectsToLabelField ?? "",
          "(same as node)",
        )));
        extraBody.appendChild(labels);
        const cats = document.createElement("div");
        cats.className = "form-row";
        cats.appendChild(this._formGroup("Node color group", this._optionalFieldSelect(
          "cfg-nodeCategoryField",
          fieldOpts,
          config.nodeCategoryField ?? "",
          "(none)",
        )));
        cats.appendChild(this._formGroup("Connects-to color group", this._optionalFieldSelect(
          "cfg-connectsToCategoryField",
          fieldOpts,
          config.connectsToCategoryField ?? "",
          "(none)",
        )));
        extraBody.appendChild(cats);
        const more = document.createElement("div");
        more.className = "form-row";
        more.appendChild(this._formGroup("Connection label", this._optionalFieldSelect("cfg-edgeLabelField", fieldOpts, config.edgeLabelField ?? "", "(none)")));
        more.appendChild(this._formGroup("Size / weight", this._optionalFieldSelect("cfg-valField", fieldOpts, config.valueField ?? "", "(none)")));
        extraBody.appendChild(more);
        extraBody.appendChild(this._formGroup("Layout", this._labeledSelect("cfg-layout", [
          ["force", "Spread out"],
          ["circular", "Circle"],
        ], config.layout ?? "force")));
        extras.appendChild(extraBody);
        form.appendChild(extras);

        form.__refreshGraphPreview = () => {
          this._paintGraphPreview(preview, form.__sampleRows || [], this._readGraphMapping(form));
        };
        form.querySelectorAll("select").forEach((sel) => {
          sel.addEventListener("change", () => form.__refreshGraphPreview?.());
        });
        form.__refreshGraphPreview();
        break;
      }
    }
  }

  _readTypeConfig(form, type, base) {
    const val = (id) => form.querySelector(`#${id}`)?.value ?? "";
    const csv = (id) => val(id).split(",").map((s) => s.trim()).filter(Boolean);

    switch (type) {
      case "line_chart": return { ...base, xField: val("cfg-xField"), yFields: csv("cfg-yFields"), maxPoints: Number(val("cfg-maxPoints")) || 100 };
      case "bar_chart": return { ...base, categoryField: val("cfg-catField"), valueFields: csv("cfg-valFields") };
      case "pie_chart": return { ...base, nameField: val("cfg-nameField"), valueField: val("cfg-valField") };
      case "table": {
        const { sortBy: _previous, ...rest } = base;
        const field = val("cfg-sortField");
        return {
          ...rest,
          columns: csv("cfg-columns"),
          ...(field ? { sortBy: { field, order: val("cfg-sortOrder") || "asc" } } : {}),
        };
      }
      case "gauge": return { ...base, valueField: val("cfg-valField"), min: Number(val("cfg-min")) || 0, max: Number(val("cfg-max")) || 100, aggregation: val("cfg-aggregation") || "last", filterField: val("cfg-filterField"), filterValue: val("cfg-filterValue") };
      case "kpi": return { ...base, valueField: val("cfg-valField"), label: val("cfg-label") || "KPI", aggregation: val("cfg-aggregation") || "last", filterField: val("cfg-filterField"), filterValue: val("cfg-filterValue") };
      case "text": return { ...base, template: val("cfg-template") };
      case "map": return { ...base, latField: val("cfg-latField"), lngField: val("cfg-lngField"), valueField: val("cfg-valField") };
      case "graph": return { ...base, ...this._readGraphMapping(form) };
      default: return base;
    }
  }

  // ─── Form helpers ───────────────────────────────────────

  _formGroup(labelText, inputEl) {
    const group = document.createElement("div");
    group.className = "form-group";
    const label = document.createElement("label");
    label.className = "form-label";
    label.textContent = labelText;
    group.appendChild(label);
    group.appendChild(inputEl);
    return group;
  }

  _textInput(id, value = "") {
    const input = document.createElement("input");
    input.type = "text";
    input.id = id;
    input.className = "form-input";
    input.value = value;
    return input;
  }

  _numberInput(id, value = 0) {
    const input = document.createElement("input");
    input.type = "number";
    input.id = id;
    input.className = "form-input";
    input.value = value;
    return input;
  }

  _textareaInput(id, value = "") {
    const ta = document.createElement("textarea");
    ta.id = id;
    ta.className = "form-textarea";
    ta.value = value;
    return ta;
  }

  _selectInput(id, options, selected = "") {
    const select = document.createElement("select");
    select.id = id;
    select.className = "form-select";
    for (const opt of options) {
      const option = document.createElement("option");
      option.value = opt;
      option.textContent = opt;
      if (opt === selected) option.selected = true;
      select.appendChild(option);
    }
    return select;
  }

  _fieldSelect(id, fields, selected = "") {
    const el = this._selectInput(id, fields, selected);
    el.classList.add("field-select");
    return el;
  }

  _optionalFieldSelect(id, fields, selected = "", emptyLabel = "(none)") {
    const el = this._fieldSelect(id, ["", ...fields.filter(Boolean)], selected ?? "");
    el.dataset.emptyLabel = emptyLabel;
    const blank = [...el.options].find((o) => o.value === "");
    if (blank) blank.textContent = emptyLabel;
    return el;
  }

  _labeledSelect(id, options, selected = "") {
    const select = document.createElement("select");
    select.id = id;
    select.className = "form-select";
    for (const [value, label] of options) {
      const option = document.createElement("option");
      option.value = value;
      option.textContent = label;
      if (value === selected) option.selected = true;
      select.appendChild(option);
    }
    return select;
  }

  _readGraphMapping(form) {
    const val = (id) => form.querySelector(`#${id}`)?.value ?? "";
    return {
      nodeField: val("cfg-nodeField") || "node",
      connectsToField: val("cfg-connectsToField") || "",
      nodeLabelField: val("cfg-nodeLabelField"),
      connectsToLabelField: val("cfg-connectsToLabelField"),
      nodeCategoryField: val("cfg-nodeCategoryField"),
      connectsToCategoryField: val("cfg-connectsToCategoryField"),
      edgeLabelField: val("cfg-edgeLabelField"),
      valueField: val("cfg-valField"),
      layout: val("cfg-layout") || "force",
    };
  }

  _paintGraphPreview(el, rows, config) {
    el.replaceChildren();
    const caption = document.createElement("div");
    caption.className = "graph-mapping-preview-caption";
    const sample = Array.isArray(rows) && rows.length > 0 ? rows[0] : null;
    const desc = sample ? describeGraphRow(sample, config) : null;

    if (!sample) {
      caption.textContent = "Every row adds a node. Use OPTIONAL MATCH so sensors without a neighbor still appear:";
      const code = document.createElement("code");
      code.textContent = "MATCH (a) OPTIONAL MATCH (a)-[r]->(b) RETURN a.id AS node, b.id AS connects_to";
      el.append(caption, code);
      return;
    }
    if (!desc.ok) {
      caption.textContent = "This query row has no node id. Choose the Node column.";
      el.append(caption);
      return;
    }

    const path = document.createElement("div");
    path.className = "graph-mapping-path";
    const from = document.createElement("span");
    from.className = "graph-mapping-node";
    from.textContent = desc.fromLabel;
    path.append(from);

    if (desc.kind === "edge") {
      caption.textContent = rows.length === 1
        ? "This query row becomes a connection:"
        : `First of ${rows.length} rows — this one is a connection:`;
      const link = document.createElement("span");
      link.className = "graph-mapping-link";
      link.textContent = desc.edgeLabel ?? (desc.weight != null ? String(desc.weight) : "connects to");
      const to = document.createElement("span");
      to.className = "graph-mapping-node";
      to.textContent = desc.toLabel;
      path.append(link, to);
    } else {
      caption.textContent = rows.length === 1
        ? "This query row becomes a disconnected node:"
        : `First of ${rows.length} rows — this one is a disconnected node:`;
    }

    const note = document.createElement("div");
    note.className = "graph-mapping-note";
    note.textContent = "The same name is the same circle. A missing Connects to value leaves the node on the graph.";
    el.append(caption, path, note);
  }

  _aggregationGroup(config, fieldOpts) {
    const wrapper = document.createElement("div");
    wrapper.className = "aggregation-group";

    // Aggregation mode labels for display
    const modeLabels = {
      last: "Last Updated Row",
      first: "First Row",
      sum: "Sum of All Rows",
      avg: "Average of All Rows",
      count: "Row Count",
      min: "Minimum Value",
      max: "Maximum Value",
      filter: "Filter by Field Value",
    };

    const modeSelect = document.createElement("select");
    modeSelect.id = "cfg-aggregation";
    modeSelect.className = "form-select";
    for (const mode of AGGREGATION_MODES) {
      const opt = document.createElement("option");
      opt.value = mode;
      opt.textContent = modeLabels[mode] || mode;
      if (mode === (config.aggregation || "last")) opt.selected = true;
      modeSelect.appendChild(opt);
    }
    wrapper.appendChild(this._formGroup("Reduce Mode", modeSelect));

    // Filter fields (shown only when mode is "filter")
    const filterRow = document.createElement("div");
    filterRow.className = "form-row filter-fields";
    filterRow.style.display = (config.aggregation === "filter") ? "" : "none";
    filterRow.appendChild(this._formGroup("Filter Field", this._fieldSelect("cfg-filterField", fieldOpts, config.filterField ?? "")));
    filterRow.appendChild(this._formGroup("Filter Value", this._textInput("cfg-filterValue", config.filterValue ?? "")));
    wrapper.appendChild(filterRow);

    // Toggle filter fields visibility
    modeSelect.addEventListener("change", () => {
      filterRow.style.display = modeSelect.value === "filter" ? "" : "none";
    });

    // Help text
    const helpText = document.createElement("div");
    helpText.className = "form-help";
    helpText.textContent = "Controls how multiple result rows are reduced to a single value.";
    wrapper.appendChild(helpText);

    return wrapper;
  }

  // ─── Widget CRUD ────────────────────────────────────────

  addWidget(widgetType) {
    this.openWidgetPicker();
  }

  removeWidget(widgetId) {
    if (!this.dashboard) return;
    const idx = this.dashboard.widgets.findIndex((w) => w.id === widgetId);
    if (idx < 0) return;

    this.dashboard.widgets.splice(idx, 1);

    // Dispose any ECharts instance before removing the DOM element
    const body = this.widgetBodyByWidgetId.get(widgetId);
    if (body) disposeWidgetChart(body);
    this.widgetBodyByWidgetId.delete(widgetId);

    const el = this.gridElement.querySelector(`[data-widget-id="${widgetId}"]`)
      || this.grid.engine.nodes.find((n) => n.id === widgetId)?.el;
    if (el) this.grid.removeWidget(el, true);

    this.emitChanged();
    showToast("Widget removed", "info");
  }

  configureWidget(widgetId) {
    const widget = this.getWidget(widgetId);
    if (!widget) return;
    this.openConfigPanel(widget.type, widget);
  }

  renderQuery(query) {
    if (!this.dashboard) return;
    for (const widget of this.dashboard.widgets) {
      if ((widget.config?.query ?? "") === query) this.renderWidget(widget.id);
    }
  }

  handleQuerySnapshot(message) {
    const runtime = createWidgetRuntime();
    // A snapshot is authoritative, including an empty one after a reconnect.
    loadSnapshot(runtime, message.rows);
    this.dataByQuery.set(message.query, runtime);
    this.liveOnly.delete(message.query);
    this.statusByQuery.delete(message.query);
    this.renderQuery(message.query);
    setTimeout(() => resizeAllCharts(), 100);
  }

  handleQueryResult(message) {
    if (!Array.isArray(message.results)) return;
    const query = message.query;
    const liveOnly = this.liveOnly.has(query);
    const runtime = this.dataByQuery.get(query);
    if (!runtime && !liveOnly) return; // its snapshot is on the way
    const target = runtime ?? createWidgetRuntime();
    this.dataByQuery.set(query, target);
    if (!applyResults(target, message.results, liveOnly)) {
      // A patch for a row we do not hold: reload the query.
      for (const handler of this.resyncHandlers) handler(query);
    }
    this.renderQuery(query);
  }

  handleQueryError(message) {
    const query = message.query;
    if (message.code === "SNAPSHOT_UNSUPPORTED") {
      // Start over from the changes that arrive from now on.
      this.liveOnly.add(query);
      this.dataByQuery.set(query, createWidgetRuntime());
    }
    this.statusByQuery.set(query, {
      code: message.code,
      message: message.message,
      retryable: !!message.retryable,
    });
    this.renderQuery(query);
  }

  subscribedQueries() {
    if (!this.dashboard) return [];
    const set = new Set();
    for (const w of this.dashboard.widgets) {
      const q = w.config?.query;
      if (typeof q === "string" && q.trim()) set.add(q.trim());
    }
    return Array.from(set);
  }

  getWidget(id) {
    return this.dashboard?.widgets.find((w) => w.id === id) ?? null;
  }

  // ─── Grid rendering ────────────────────────────────────

  addWidgetToGrid(widget) {
    const opts = {
      id: widget.id,
      x: widget.grid?.x ?? 0,
      y: widget.grid?.y ?? 0,
      w: widget.grid?.w ?? 4,
      h: widget.grid?.h ?? 3,
      content: this.widgetMarkup(widget),
    };
    if (widget.grid?.autoPosition) opts.autoPosition = true;
    const el = this.grid.addWidget(opts);

    el.dataset.widgetId = widget.id;
    const body = el.querySelector(".widget-body");
    if (body) this.widgetBodyByWidgetId.set(widget.id, body);

    el.querySelector(`[data-action="configure"]`)?.addEventListener("click", () => this.configureWidget(widget.id));
    el.querySelector(`[data-action="remove"]`)?.addEventListener("click", () => this.removeWidget(widget.id));

    // Sync actual position back after auto-placement
    const node = el.gridstackNode;
    if (node) {
      widget.grid = { x: node.x, y: node.y, w: node.w, h: node.h };
    }
  }

  widgetMarkup(widget) {
    const meta = WIDGET_TYPE_META[widget.type] || {};
    return `
      <div class="widget-header">
        <div style="display:flex;align-items:center">
          <div class="widget-type-indicator type-${escapeHtml(widget.type)}"></div>
          <span data-role="title">${escapeHtml(widget.title)}</span>
        </div>
        <div class="widget-actions">
          <button type="button" class="btn-icon" data-action="configure" title="Configure">
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83-2.83l.06-.06A1.65 1.65 0 0 0 4.68 15a1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 2.83-2.83l.06.06A1.65 1.65 0 0 0 9 4.68a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 2.83l-.06.06A1.65 1.65 0 0 0 19.4 9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg>
          </button>
          <button type="button" class="btn-icon" data-action="remove" title="Remove">
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>
          </button>
        </div>
      </div>
      <div class="widget-status" data-role="status" hidden></div>
      <div class="widget-body"></div>
    `;
  }

  updateWidgetHeader(widgetId, title, type) {
    const node = this.grid.engine.nodes.find((n) => n.id === widgetId);
    const titleEl = node?.el?.querySelector('[data-role="title"]');
    if (titleEl) titleEl.textContent = title;
  }

  renderWidget(widgetId) {
    const widget = this.getWidget(widgetId);
    const body = this.widgetBodyByWidgetId.get(widgetId);
    if (!widget || !body) return;
    const query = widget.config?.query ?? "";
    const runtime = this.dataByQuery.get(query) ?? createWidgetRuntime();
    const status = body.parentElement?.querySelector('[data-role="status"]');
    if (status) {
      const problem = this.statusByQuery.get(query);
      const text = problem
        ? (problem.retryable ? `${problem.message} — retrying…` : problem.message)
        : "";
      status.textContent = text;
      status.hidden = !text;
      status.classList.toggle("widget-status-error", !!problem && !problem.retryable && problem.code !== "SNAPSHOT_UNSUPPORTED");
    }
    renderWidget(widget, runtime, body);
  }
}
