# `sui/1` — Swimble declarative UI

Extension plugins describe UI as JSON; Swimble renders it with native SwiftUI
(Liquid Glass) controls. Plugins never ship views or touch AppKit.

## Documents

```json
{ "v": "sui/1", "root": { "type": "vstack", "children": [ ... ] } }
```

Send with `ui->set_tree(host, slot, json)`. Update parts with
`ui->patch_tree(host, slot, patch)` (see [Patches](#patches)). The host
validates every document and forwards complete trees to the UI.

### Limits

| Limit | Value | Error |
|---|---|---|
| JSON size (document or patch) | 256 KiB | `SWIMBLE_TOO_LARGE` |
| Nesting depth (root = 1) | 32 | `SWIMBLE_TOO_LARGE` |
| Nodes per document | 4096 | `SWIMBLE_TOO_LARGE` |
| Any single string | 64 KiB | `SWIMBLE_TOO_LARGE` |
| Ops per patch | 256 | `SWIMBLE_TOO_LARGE` |

### Forward compatibility

* Unknown node `type`s render as nothing (they are kept in the tree).
* Unknown fields are ignored.
* Required fields of known types are enforced (`SWIMBLE_INVALID_ARG`).

## Slots

| Slot | Where | Notes |
|---|---|---|
| `settings` | Settings › Plugins › ‹plugin› | Below the native settings-schema form. |
| `window:<id>` | A plugin window | `id` is `[A-Za-z0-9_.-]{1,64}`; open with `ui->open_window`. |
| `hud:<conn>` | Floating voice HUD of a server window | |
| `inspector:<conn>` | Side panel of a server window | |
| `stage:<conn>` | Area above the chat | Video tiles go here. |
| `toolbar:<conn>` | Toolbar of a server window | Buttons/menus only. |
| `user_menu` | User context menu | Events carry `context.conn`, `context.session`. |
| `channel_menu` | Channel context menu | Events carry `context.conn`, `context.channel`. |
| `app_menu` | The Plugins menu | |
| `menubar` | MenuBarExtra | |
| `channel_decoration` / `user_decoration` | Badges/icons in the channel tree | Root children carry `"for": <channel id / session>` and `"conn"`. A `badge`/`image` with an `"id"` is clickable (v2, see [Clickable decorations](#clickable-decorations-swimbleui-v2)). |
| `status` | Window status chips | |
| `overlay` | Floating speaker overlay | Usually via `swimble.overlay`. |

Menu-like slots (`user_menu`, `channel_menu`, `app_menu`, `menubar`) render
`button`, `toggle`, `menu`, `divider` and `label`; other nodes are ignored
there. `<conn>` is a `mumble_connection_t` visible to the plugin.

## Nodes

Every node is an object with `"type"`. `"id"` (string, ≤ 128 bytes, unique in
the document) is optional except for interactive nodes, where it is required
and is what events report.

### Layout

| Type | Fields |
|---|---|
| `vstack`, `hstack` | `children`, `spacing?` |
| `zstack`, `scroll`, `form`, `list` | `children` |
| `section` | `title?`, `footer?`, `children` |
| `menu` | `label`, `symbol?`, `children` (submenu / pull-down) |
| `spacer` | `min?` |
| `divider` | — |

### Content

| Type | Fields |
|---|---|
| `label` | `text`, `style?` (`body`, `headline`, `caption`, `title`, `monospaced`), `symbol?`, `color?` |
| `markdown` | `text` (CommonMark subset: emphasis, code, links) |
| `image` | `symbol` (SF Symbol name), `color?`, `size?` |
| `badge` | `text`, `color?`, `symbol?`, `style?` (`tinted` = default tinted capsule, `filled` = solid `color` background with white bold text; v2) |
| `progress` | `value?` (absent = indeterminate), `total?` (default 1), `label?` |
| `link` | `label`, `url` (`http`, `https`, `mailto` only) |
| `video` | `surface_id` (from `video->create_surface`), `aspect?`, `fit?` (`fit`/`fill`); player fields below (v2) |

### Controls (require `id`)

| Type | Fields | Event `action` / `value` |
|---|---|---|
| `button` | `label`, `symbol?`, `role?` (`destructive`, `cancel`), `style?` (`borderedProminent`, `bordered`, `plain`, `glass`), `disabled?` | `click` / — |
| `toggle` | `label`, `value`, `disabled?` | `change` / bool |
| `picker` | `label?`, `options: [{value, label}]`, `value?`, `style?` (`menu`, `segmented`, `radio`), `disabled?` | `change` / option value |
| `slider` | `label?`, `min`, `max`, `step?`, `value`, `disabled?` | `change` / number (sent on release) |
| `stepper` | `label`, `min`, `max`, `step?`, `value`, `disabled?` | `change` / number |
| `text_field` | `label?`, `placeholder?`, `value?`, `disabled?` | `submit` / string (on Return) |
| `secure_field` | `label?`, `placeholder?`, `disabled?` | `submit` / string |

Controls are not two-way bound: the host shows the user's change immediately
and the plugin confirms (or reverts) it by updating the tree.

## `swimble.ui` version 2 additions

These fields are part of `sui/1` (documents keep `"v": "sui/1"`). Hosts
offering `swimble.ui` version 1 ignore them, so use them only when
`get_service` reported version 2 or later. Badge `style` values are checked
(`tinted`, `filled`; anything else is `SWIMBLE_INVALID_ARG`).

### Native player controls (`swimble.ui` v2)

A `video` node with `"controls": true` gets native player chrome drawn by
Swimble over the video. Without `controls` (default `false`) the video is
shown plain, exactly as before.

| Field | Type | Meaning |
|---|---|---|
| `controls` | bool, default `false` | Draw the player chrome. |
| `title` | string | Overlay title (top left). |
| `subtitle` | string | Small secondary text under the title (e.g. status). |
| `live` | bool | Red "LIVE" pill in the overlay. |
| `volume` | number ≥ 0 | Current volume. Its presence shows the volume control. |
| `volume_max` | number > 0, default 1 | Slider maximum (e.g. `2` = 200 %). |
| `muted` | bool | Mute state. |
| `stats` | `[{"label": string, "value": string}]`, at most 32 (label ≤ 128 B, value ≤ 1 KiB) | The Info button toggles a translucent monospaced overlay listing them. |
| `menu` | array of nodes | Items of the gear pull-down: only `button`, `toggle`, `picker`, `divider` and `menu` (nested menus follow the same rule). |
| `actions` | array of `button` nodes (max 4) | Shown as icon buttons in the control bar (`symbol`; `label` is the tooltip; `role: "destructive"` draws it red). Use for the main action, e.g. Stop watching. Their `click` events use their own ids. |

* A `video` with `controls: true` **and** `volume` needs an `id`; volume and
  mute events are reported on it:

  | `action` | `value` |
  |---|---|
  | `volume` | number (sent when the slider is released) |
  | `mute` | bool |

* Items of `menu` are ordinary nodes: they need their own unique `id`s, report
  their usual events with their own ids, count toward the node and depth
  limits, and can be addressed by patches.
* Fullscreen (button, double-click, Esc to leave) is handled by the host and
  sends no events. The chrome is compact and hides itself shortly after the
  pointer stops moving over the video.
* Controls are not two-way bound here either: after a `volume`/`mute` event,
  update `volume`/`muted` in the tree.

```json
{ "type": "video", "id": "tile.1.video", "surface_id": 3, "controls": true,
  "title": "Alice", "subtitle": "Watching", "live": true,
  "volume": 1.0, "volume_max": 2, "muted": false,
  "stats": [ { "label": "Resolution", "value": "1920×1080" }, { "label": "FPS", "value": "60" } ],
  "menu": [ { "type": "button", "id": "tile.1.stop", "label": "Stop Watching", "role": "destructive" } ] }
```

### Clickable decorations (`swimble.ui` v2)

In `user_decoration` and `channel_decoration`, a `badge` or `image` with an
`"id"` is a button: clicking it sends `action: "click"`, `node: <id>` with the
decoration's context (`{"conn","session"}` for users, `{"conn","channel"}` for
channels). The row's own selection and context menu keep working. Without an
`id` nothing changes.

```json
{ "type": "badge", "id": "live.17", "for": 17, "conn": 0,
  "text": "LIVE", "symbol": "display", "color": "red", "style": "filled" }
```

### Window presentation (`swimble.ui` v2)

`ui->open_window(host, id, options)` accepts `"presentation"`:
`"window"` (default) or `"stage"`. A stage window is dockable: by default it is
docked above the chat of the server window the plugin is bound to, and the user
can minimize it to an in-window picture-in-picture panel or pop it out into a
separate window. The host remembers the user's choice per window id.
`close_window` closes it in any mode.

When the user closes a plugin window (any presentation, any window), a v2 host
sends a UI event with `"slot": "window:<id>"`, `"node": "window"`,
`"action": "close"`. Switching between docked, PiP and window mode sends
nothing.

## Events

Interaction arrives as `SWIMBLE_EV_UI` on plugin-main. `SwimbleEvent.json`:

```json
{
  "slot": "user_menu",
  "node": "kick",
  "action": "click",
  "value": null,
  "context": { "conn": 0, "session": 17 }
}
```

`SwimbleEvent.connection` is the context connection, or -1.

## Patches

```json
{ "v": "sui/1", "ops": [
  { "op": "update",  "id": "status", "props": { "text": "Live" } },
  { "op": "replace", "id": "tiles",  "node": { "type": "hstack", "id": "tiles", "children": [] } },
  { "op": "insert",  "parent": "tiles", "index": 0, "node": { "type": "video", "id": "t1", "surface_id": 3 } },
  { "op": "remove",  "id": "spinner" }
]}
```

* `update` merges `props` into the node (`type` and `children` cannot be changed).
* `replace` swaps the node and its subtree.
* `insert` adds to `parent.children` at `index` (default: end).
* `remove` deletes a node (not the root).
* Ids are found among `children` and, for `video` nodes, `menu` items.

Ops apply in order; the result is validated again. If any op fails, the
whole patch is rejected and the tree is unchanged.

## Example: settings page plus HUD button

```json
{ "v": "sui/1", "root": { "type": "form", "children": [
  { "type": "section", "title": "Playback", "children": [
    { "type": "toggle", "id": "autoplay", "label": "Play clips automatically", "value": true },
    { "type": "slider", "id": "gain", "label": "Volume", "min": 0, "max": 1, "step": 0.05, "value": 0.8 },
    { "type": "picker", "id": "quality", "label": "Quality", "style": "segmented",
      "options": [ { "value": "low", "label": "Low" }, { "value": "high", "label": "High" } ], "value": "high" }
  ]},
  { "type": "section", "title": "About", "children": [
    { "type": "markdown", "text": "Made by **Example**. [Website](https://example.org)" }
  ]}
]}}
```

```json
{ "v": "sui/1", "root": { "type": "hstack", "children": [
  { "type": "button", "id": "share", "label": "Share Screen", "symbol": "rectangle.on.rectangle", "style": "glass" },
  { "type": "badge", "id": "viewers", "text": "3", "symbol": "eye" }
]}}
```
