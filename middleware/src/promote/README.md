# Promote Middleware

## Overview

The **promote** middleware processes `SourceChange` events (`Insert` and `Update`) to copy values from deep‑nested locations inside an element’s `properties` map to new **top‑level** properties.  
Selection is performed with JSONPath expressions; each promoted value is written under an explicit `targetName`.

## Functionality

1. **Identify Target Changes**  
   Only `Insert` and `Update` changes are processed. `Delete` and `Future` changes pass through unchanged.

2. **Prepare Data**  
   The element’s `ElementPropertyMap` is converted to a `serde_json::Value` so that JSONPath can be evaluated.

3. **Iterate Mappings**  
   For each mapping in `mappings`:
   - Evaluate `path` (JSONPath) and **require exactly one match**.  
     - `0` or `>1` results are treated as errors governed by `onError`.
   - Convert the selected `serde_json::Value` to an `ElementValue`.
   - Check for name conflicts on `targetName`; resolve per `onConflict`.
   - Insert (or overwrite) the property when allowed.

4. **Error Handling**  
   Errors (invalid path, wrong type, conflict with `fail`, etc.) are handled according to `onError`.

## Property Removals and Replacements

An update names the properties it sets and, separately, the properties it removes
(`removed_properties`); every other property is left unchanged. A replacement
supplies the complete element, and omitted properties are dropped. This middleware
forwards both unchanged: a removal stays a removal and a replacement stays a
replacement. A promoted property is set by the update, so it is not also removed.

## Configuration Options

| Field         | Type & Allowed Values                              | Required | Default       | Description                                                                                |
|---------------|----------------------------------------------------|----------|---------------|--------------------------------------------------------------------------------------------|
| `mappings`    | **Array** of *Mapping* objects                     | **Yes**  | –             | Promotion rules (must contain at least one entry).                                         |
| `onConflict` | `"overwrite" \| "skip" \| "fail"`                  | No       | `"overwrite"` | What to do if `targetName` already exists in the top‑level properties.                    |
| `onError`    | `"skip" \| "fail"`                                 | No       | `"fail"`      | Behaviour when a mapping errors (path selects 0 or >1 items, conversion fails, etc.).       |

### Mapping Object

| Field         | Type   | Required | Description                                                   |
|---------------|--------|----------|---------------------------------------------------------------|
| `path`        | String | **Yes**  | JSONPath expression that selects exactly one value.           |
| `targetName` | String | **Yes**  | Name of the new top‑level property that will receive the value.|

## Example Configuration

```json
{
  "name": "promote_user_and_order_data",
  "kind": "promote",
  "config": {
    "mappings": [
      { "path": "$.user.id",              "targetName": "userId"     },
      { "path": "$.user.location.city",   "targetName": "city"       },
      { "path": "$.order.total",          "targetName": "orderTotal" },
      { "path": "$.metadata",             "targetName": "meta"       }
    ],
    "onConflict": "skip",
    "onError": "skip"
  }
}
```

When using the middleware as part of the query spec, we can use the middleware like shown below:

```yaml
# spec.sources.middleware
- name: promote_user_and_order_data
  kind: promote
  config:
    mappings:
      - path: "$.user.id"
        targetName: "userId"
      - path: "$.user.location.city"
        targetName: "city"
      - path: "$.order.total"
        targetName: "orderTotal"
      - path: "$.metadata"
        targetName: "meta"
    onConflict: skip   # keep existing values on conflicts
    onError:    skip   # skip mappings that error
```

## Transformation Examples

### 1. Basic Promotion

- **Config**
```json
{
  "mappings": [
    { "path": "$.device.id",           "targetName": "deviceId"   },
    { "path": "$.payload.temperature", "targetName": "temperature"}
  ]
}
```

This can be specified in the query YAML like:
```yaml
# spec.sources.middleware.config
mappings:
  - path: "$.device.id"
    targetName: "deviceId"
  - path: "$.payload.temperature"
    targetName: "temperature"
```

- **Input**
```rust
SourceChange::Insert {
    element: Element::Node {
        metadata: /* ... */,
        properties: {
            "device": ElementValue::Object(
                json!({"id": "sensor-A1", "type": "temp"}).into()
            ),
            "payload": ElementValue::Object(
                json!({"temperature": 25.5}).into()
            )
        }.into(),
    },
}
```

- **Output**
```rust
SourceChange::Insert {
    element: Element::Node {
        metadata: /* ... */,
        properties: {
            "device": ElementValue::Object(/* unchanged */),
            "payload": ElementValue::Object(/* unchanged */),
            "deviceId": ElementValue::String("sensor-A1".into()),
            "temperature": ElementValue::Float(OrderedFloat(25.5))
        }.into(),
    },
}
```

---

### 2. Conflict Handling (`skip`)

- **Config**
```json
{
  "mappings": [
    { "path": "$.config.priority", "targetName": "level"     },
    { "path": "$.status.code",     "targetName": "statusCode"}
  ],
  "onConflict": "skip"
}
```

This can be specified in the query YAML like:
```yaml
# spec.sources.middleware.config
mappings:
  - path: "$.config.priority"
    targetName: "level"
  - path: "$.status.code"
    targetName: "statusCode"
onConflict: skip
```

- **Input**
```rust
SourceChange::Update {
    element: Element::Node {
        metadata: /* ... */,
        properties: {
            "level": ElementValue::String("INFO".into()),
            "config": ElementValue::Object(json!({"priority": "HIGH"}).into()),
            "status": ElementValue::Object(json!({"code": 200}).into())
        }.into(),
    },
}
```

- **Output**  
`level` is kept unchanged due to `skip`; `statusCode` is promoted.
```rust
SourceChange::Update {
    element: Element::Node {
        metadata: /* ... */,
        properties: {
            "level": ElementValue::String("INFO".into()),
            "config": ElementValue::Object(/* unchanged */),
            "status": ElementValue::Object(/* unchanged */),
            "statusCode": ElementValue::Integer(200)
        }.into(),
    },
}
```

---

### 3. Error Handling (`skip`)

- **Config**
```json
{
  "mappings": [
    { "path": "$.user.name",        "targetName": "userName" },
    { "path": "$.nonexistent.value","targetName": "someValue"}
  ],
  "onError": "skip"
}
```

- **Input**
```rust
SourceChange::Insert {
    element: Element::Node {
        metadata: /* ... */,
        properties: {
            "user": ElementValue::Object(json!({"name": "Bob", "id": 789}).into())
        }.into(),
    },
}
```

- **Output**  
Second mapping is skipped because the path matches nothing.
```rust
SourceChange::Insert {
    element: Element::Node {
        metadata: /* ... */,
        properties: {
            "user": ElementValue::Object(/* unchanged */),
            "userName": ElementValue::String("Bob".into())
        }.into(),
    },
}
```

---

### 4. Promoting an Object

- **Config**
```json
{ "mappings": [ { "path": "$.event.details", "targetName": "eventDetails" } ] }
```

- **Input**
```rust
SourceChange::Insert {
    element: Element::Node {
        metadata: /* ... */,
        properties: {
            "eventId": ElementValue::String("evt-001".into()),
            "event": ElementValue::Object(json!({
                "type": "LOGIN",
                "details": { "ip": "192.168.1.100", "success": true }
            }).into())
        }.into(),
    },
}
```

- **Output**
```rust
SourceChange::Insert {
    element: Element::Node {
        metadata: /* ... */,
        properties: {
            "eventId": ElementValue::String("evt-001".into()),
            "event": ElementValue::Object(/* unchanged */),
            "eventDetails": ElementValue::Object(
                json!({ "ip": "192.168.1.100", "success": true }).into()
            )
        }.into(),
    },
}
```