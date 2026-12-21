//! Builder for `sui/1` documents and patches (see `rust-core/include/sui-1.md`).
//!
//! ```
//! use swimble_plugin::sui;
//! let doc = sui::doc(
//!     sui::form()
//!         .child(sui::section("Playback").child(sui::toggle("autoplay", "Autoplay", true)))
//!         .child(sui::button("play", "Play").symbol("play.fill").style("glass")),
//! );
//! assert!(doc.to_json().contains(r#""v":"sui/1""#));
//! ```
//!
//! The builder does not validate; the host validates every document and
//! reports problems as `Error::InvalidArg` / `Error::TooLarge`.

use crate::ConnId;
use serde_json::{json, Map, Value};
use std::fmt;

/// Version tag of every document and patch.
pub const VERSION: &str = "sui/1";

/// A UI slot (`swimble.ui`). Displays as the slot name the host expects, so
/// it can be passed wherever a slot name is taken.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    /// The plugin's page in Settings › Plugins.
    Settings,
    /// A plugin window (`window:<id>`, id `[A-Za-z0-9_.-]{1,64}`).
    Window(String),
    /// Floating voice HUD of a server window.
    Hud(ConnId),
    /// Items appended to the user context menu.
    UserMenu,
    /// Items appended to the channel context menu.
    ChannelMenu,
    /// The Plugins menu.
    AppMenu,
    /// Side panel of a server window.
    Inspector(ConnId),
    /// Area above the chat of a server window.
    Stage(ConnId),
    /// Badges next to channels in the tree.
    ChannelDecoration,
    /// Badges next to users in the tree.
    UserDecoration,
    /// Toolbar of a server window.
    Toolbar(ConnId),
    /// MenuBarExtra items.
    Menubar,
    /// Window status chips.
    Status,
    /// Floating speaker overlay (usually set through `swimble.overlay`).
    Overlay,
}

impl fmt::Display for Slot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Slot::Settings => f.write_str("settings"),
            Slot::Window(id) => write!(f, "window:{id}"),
            Slot::Hud(c) => write!(f, "hud:{c}"),
            Slot::UserMenu => f.write_str("user_menu"),
            Slot::ChannelMenu => f.write_str("channel_menu"),
            Slot::AppMenu => f.write_str("app_menu"),
            Slot::Inspector(c) => write!(f, "inspector:{c}"),
            Slot::Stage(c) => write!(f, "stage:{c}"),
            Slot::ChannelDecoration => f.write_str("channel_decoration"),
            Slot::UserDecoration => f.write_str("user_decoration"),
            Slot::Toolbar(c) => write!(f, "toolbar:{c}"),
            Slot::Menubar => f.write_str("menubar"),
            Slot::Status => f.write_str("status"),
            Slot::Overlay => f.write_str("overlay"),
        }
    }
}

/// One node of a tree.
#[derive(Clone, Debug, PartialEq)]
pub struct Node(Map<String, Value>);

impl Node {
    /// A node of any `type` (also unknown ones, which render as nothing).
    pub fn new(ty: &str) -> Node {
        let mut m = Map::new();
        m.insert("type".into(), Value::from(ty));
        Node(m)
    }

    /// Set any property.
    pub fn prop(mut self, key: &str, value: impl Into<Value>) -> Node {
        self.0.insert(key.into(), value.into());
        self
    }

    /// `id` (required for controls, unique in the document).
    pub fn id(self, id: &str) -> Node {
        self.prop("id", id)
    }

    /// Append one child.
    pub fn child(mut self, child: Node) -> Node {
        match self
            .0
            .entry("children")
            .or_insert_with(|| Value::Array(Vec::new()))
        {
            Value::Array(a) => a.push(child.into_value()),
            other => *other = Value::Array(vec![child.into_value()]),
        }
        self
    }

    /// Append several children.
    pub fn children(self, children: impl IntoIterator<Item = Node>) -> Node {
        children
            .into_iter()
            .fold(self.prop("children", Value::Array(Vec::new())), Node::child)
    }

    /// Append a child only when `Some`.
    pub fn child_opt(self, child: Option<Node>) -> Node {
        match child {
            Some(c) => self.child(c),
            None => self,
        }
    }

    /// SF Symbol name.
    pub fn symbol(self, symbol: &str) -> Node {
        self.prop("symbol", symbol)
    }

    /// `style` (labels: body/headline/caption/title/monospaced; buttons:
    /// borderedProminent/bordered/plain/glass; pickers: menu/segmented/radio).
    pub fn style(self, style: &str) -> Node {
        self.prop("style", style)
    }

    /// `color` (a named color such as `"red"` or `"accent"`).
    pub fn color(self, color: &str) -> Node {
        self.prop("color", color)
    }

    /// `role` of a button (`destructive`, `cancel`).
    pub fn role(self, role: &str) -> Node {
        self.prop("role", role)
    }

    /// `disabled` of a control.
    pub fn disabled(self, disabled: bool) -> Node {
        self.prop("disabled", disabled)
    }

    /// `spacing` of a stack.
    pub fn spacing(self, spacing: f64) -> Node {
        self.prop("spacing", spacing)
    }

    /// `label` (pickers, sliders, text fields).
    pub fn label(self, label: &str) -> Node {
        self.prop("label", label)
    }

    /// `placeholder` of a text field.
    pub fn placeholder(self, text: &str) -> Node {
        self.prop("placeholder", text)
    }

    /// `value` of a control.
    pub fn value(self, value: impl Into<Value>) -> Node {
        self.prop("value", value)
    }

    /// `step` of a slider/stepper.
    pub fn step(self, step: f64) -> Node {
        self.prop("step", step)
    }

    /// `footer` of a section.
    pub fn footer(self, text: &str) -> Node {
        self.prop("footer", text)
    }

    /// Decoration target: the channel id / session (`"for"`) on `conn`.
    pub fn decorates(self, conn: ConnId, target: i64) -> Node {
        self.prop("for", target).prop("conn", conn)
    }

    /// The node as JSON.
    pub fn into_value(self) -> Value {
        Value::Object(self.0)
    }
}

impl From<Node> for Value {
    fn from(n: Node) -> Value {
        n.into_value()
    }
}

/// A complete document `{"v":"sui/1","root":...}`.
#[derive(Clone, Debug, PartialEq)]
pub struct Document {
    /// The root node.
    pub root: Node,
}

impl Document {
    /// The document as JSON value.
    pub fn to_value(&self) -> Value {
        json!({ "v": VERSION, "root": self.root.clone().into_value() })
    }

    /// The document as JSON text.
    pub fn to_json(&self) -> String {
        self.to_value().to_string()
    }
}

/// Wrap a root node into a document.
pub fn doc(root: Node) -> Document {
    Document { root }
}

/// A patch `{"v":"sui/1","ops":[...]}`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Patch {
    ops: Vec<Value>,
}

impl Patch {
    /// An empty patch.
    pub fn new() -> Patch {
        Patch::default()
    }

    /// Merge `props` into node `id` (`type` and `children` cannot change).
    pub fn update(mut self, id: &str, props: Value) -> Patch {
        self.ops
            .push(json!({"op": "update", "id": id, "props": props}));
        self
    }

    /// Replace node `id` and its subtree.
    pub fn replace(mut self, id: &str, node: Node) -> Patch {
        self.ops
            .push(json!({"op": "replace", "id": id, "node": node.into_value()}));
        self
    }

    /// Insert into `parent.children` at `index` (end when `None`).
    pub fn insert(mut self, parent: &str, index: Option<usize>, node: Node) -> Patch {
        let mut op = json!({"op": "insert", "parent": parent, "node": node.into_value()});
        if let Some(i) = index {
            op["index"] = Value::from(i);
        }
        self.ops.push(op);
        self
    }

    /// Remove node `id` (not the root).
    pub fn remove(mut self, id: &str) -> Patch {
        self.ops.push(json!({"op": "remove", "id": id}));
        self
    }

    /// The patch as JSON text.
    pub fn to_json(&self) -> String {
        json!({ "v": VERSION, "ops": self.ops }).to_string()
    }
}

macro_rules! container {
    ($($(#[$m:meta])* $name:ident => $ty:literal),* $(,)?) => {
        $( $(#[$m])* pub fn $name() -> Node { Node::new($ty).prop("children", Value::Array(Vec::new())) } )*
    };
}

container!(
    /// Vertical stack.
    vstack => "vstack",
    /// Horizontal stack.
    hstack => "hstack",
    /// Overlapping stack.
    zstack => "zstack",
    /// Scroll view.
    scroll => "scroll",
    /// Settings-style form.
    form => "form",
    /// List.
    list => "list",
);

/// Section with a title.
pub fn section(title: &str) -> Node {
    Node::new("section")
        .prop("title", title)
        .prop("children", Value::Array(Vec::new()))
}

/// Submenu / pull-down.
pub fn menu(label: &str) -> Node {
    Node::new("menu")
        .prop("label", label)
        .prop("children", Value::Array(Vec::new()))
}

/// Flexible space.
pub fn spacer() -> Node {
    Node::new("spacer")
}

/// Divider line.
pub fn divider() -> Node {
    Node::new("divider")
}

/// Text label.
pub fn label(text: &str) -> Node {
    Node::new("label").prop("text", text)
}

/// Markdown text (CommonMark subset).
pub fn markdown(text: &str) -> Node {
    Node::new("markdown").prop("text", text)
}

/// SF Symbol image.
pub fn image(symbol: &str) -> Node {
    Node::new("image").prop("symbol", symbol)
}

/// Badge.
pub fn badge(text: &str) -> Node {
    Node::new("badge").prop("text", text)
}

/// Progress bar; `None` = indeterminate.
pub fn progress(value: Option<f64>) -> Node {
    let n = Node::new("progress");
    match value {
        Some(v) => n.prop("value", v),
        None => n,
    }
}

/// Link (http, https or mailto).
pub fn link(label: &str, url: &str) -> Node {
    Node::new("link").prop("label", label).prop("url", url)
}

/// Video surface from `video.create_surface`.
pub fn video(surface_id: u64) -> Node {
    Node::new("video").prop("surface_id", surface_id)
}

/// Button (event action `click`).
pub fn button(id: &str, label: &str) -> Node {
    Node::new("button").id(id).prop("label", label)
}

/// Toggle (event action `change`, bool value).
pub fn toggle(id: &str, label: &str, value: bool) -> Node {
    Node::new("toggle")
        .id(id)
        .prop("label", label)
        .prop("value", value)
}

/// Picker over `(value, label)` options.
pub fn picker<V: Into<Value> + Clone>(id: &str, options: &[(V, &str)], value: V) -> Node {
    let opts: Vec<Value> = options
        .iter()
        .map(|(v, l)| json!({"value": v.clone().into(), "label": l}))
        .collect();
    Node::new("picker")
        .id(id)
        .prop("options", opts)
        .prop("value", value.into())
}

/// Slider (event `change` with a number, sent on release).
pub fn slider(id: &str, min: f64, max: f64, value: f64) -> Node {
    Node::new("slider")
        .id(id)
        .prop("min", min)
        .prop("max", max)
        .prop("value", value)
}

/// Stepper.
pub fn stepper(id: &str, label: &str, min: f64, max: f64, value: f64) -> Node {
    Node::new("stepper")
        .id(id)
        .prop("label", label)
        .prop("min", min)
        .prop("max", max)
        .prop("value", value)
}

/// Text field (event `submit` with the string on Return).
pub fn text_field(id: &str) -> Node {
    Node::new("text_field").id(id)
}

/// Secure text field.
pub fn secure_field(id: &str) -> Node {
    Node::new("secure_field").id(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_documents_and_patches() {
        let d = doc(hstack()
            .child(button("b", "Go").symbol("play").style("glass"))
            .child(badge("3").id("n")));
        assert_eq!(
            d.to_value(),
            json!({"v":"sui/1","root":{"type":"hstack","children":[
                {"type":"button","id":"b","label":"Go","symbol":"play","style":"glass"},
                {"type":"badge","text":"3","id":"n"}]}})
        );
        let p = Patch::new()
            .update("n", json!({"text":"4"}))
            .insert("root", None, label("x"))
            .remove("b");
        let v: Value = serde_json::from_str(&p.to_json()).unwrap();
        assert_eq!(v["ops"].as_array().unwrap().len(), 3);
        assert_eq!(v["ops"][1].get("index"), None);
        assert_eq!(
            picker("q", &[("lo", "Low"), ("hi", "High")], "hi").into_value()["options"][1],
            json!({"value":"hi","label":"High"})
        );
        assert_eq!(Slot::Hud(3).to_string(), "hud:3");
        assert_eq!(Slot::Window("main".into()).to_string(), "window:main");
    }
}
