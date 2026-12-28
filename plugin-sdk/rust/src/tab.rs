//! What a plugin's tab in Settings shows, as data. The backend draws it with one component, so a plugin needs no UI code: it
//! says what is on the page for the user who opened it, and answers what the user does there with the page as it is after.

use std::collections::HashMap;

use crate::EnumOption;
use serde::Serialize;
use serde_json::Value;

/// Everything the tab shows one user
#[derive(Clone, Debug, Default, Serialize)]
pub struct Tab {
    sections: Vec<Section>,
    /// A line after an action: what was done, or why it was not
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    /// A text shown in a popup
    #[serde(skip_serializing_if = "Option::is_none")]
    popup: Option<Popup>,
}

impl Tab {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn section(mut self, section: Section) -> Self {
        self.sections.push(section);
        self
    }

    pub fn message(mut self, message: impl Into<String>) -> Self {
        self.message = Some(message.into());
        self
    }

    pub fn popup(mut self, title: impl Into<String>, text: impl Into<String>) -> Self {
        self.popup = Some(Popup { title: title.into(), text: text.into() });
        self
    }
}

#[derive(Clone, Debug, Serialize)]
struct Popup {
    title: String,
    text: String,
}

/// A titled group of blocks
#[derive(Clone, Debug, Default, Serialize)]
pub struct Section {
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    blocks: Vec<Block>,
}

impl Section {
    pub fn new(title: impl Into<String>) -> Self {
        Self { title: Some(title.into()), blocks: vec![] }
    }

    /// A section with no title
    pub fn untitled() -> Self {
        Self::default()
    }

    pub fn block(mut self, block: Block) -> Self {
        self.blocks.push(block);
        self
    }
}

/// One thing in a section. Every control carries an `action`, the word it sends back in `tab_action` (or `tab_upload`).
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    /// A line of text; `dim` draws it as a hint
    Text { text: String, dim: bool },
    /// Sends the stable value, even when two labels are identical.
    Select {
        action: String,
        label: String,
        value: String,
        options: Vec<EnumOption>,
        #[serde(skip_serializing_if = "Option::is_none")]
        help: Option<String>,
    },
    /// A labeled switch. Sends its `action` with `{"on": bool}`.
    Switch {
        action: String,
        label: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        help: Option<String>,
        on: bool,
    },
    /// Saves on button click or Enter; sends args with value set to the entered string.
    Input {
        action: String,
        label: String,
        value: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        help: Option<String>,
        password: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        submit_label: Option<String>,
        args: HashMap<String, Value>,
    },
    /// A list of rows; `empty` is said when there are none
    Items { empty: String, rows: Vec<Row> },
    /// A drop zone for files and folders; `accept` lists the endings it takes (`.zip`), all when empty
    Drop {
        action: String,
        label: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        help: Option<String>,
        accept: Vec<String>,
    },
}

impl Block {
    pub fn text(text: impl Into<String>) -> Self {
        Block::Text { text: text.into(), dim: false }
    }

    /// A line drawn as a hint
    pub fn hint(text: impl Into<String>) -> Self {
        Block::Text { text: text.into(), dim: true }
    }

    pub fn select(action: impl Into<String>, label: impl Into<String>, value: impl Into<String>, options: Vec<EnumOption>) -> Self {
        Block::Select { action: action.into(), label: label.into(), value: value.into(), options, help: None }
    }

    pub fn switch(action: impl Into<String>, label: impl Into<String>, on: bool) -> Self {
        Block::Switch { action: action.into(), label: label.into(), help: None, on }
    }

    pub fn input(action: impl Into<String>, label: impl Into<String>, value: impl Into<String>) -> Self {
        Block::Input { action: action.into(), label: label.into(), value: value.into(), placeholder: None,
            help: None, password: false, submit_label: None, args: HashMap::new() }
    }

    pub fn placeholder(mut self, text: impl Into<String>) -> Self {
        if let Block::Input { placeholder, .. } = &mut self { *placeholder = Some(text.into()); }
        self
    }

    pub fn password(mut self) -> Self {
        if let Block::Input { password, .. } = &mut self { *password = true; }
        self
    }

    pub fn submit_label(mut self, text: impl Into<String>) -> Self {
        if let Block::Input { submit_label, .. } = &mut self { *submit_label = Some(text.into()); }
        self
    }

    pub fn arg(mut self, name: impl Into<String>, value: impl Into<Value>) -> Self {
        if let Block::Input { args, .. } = &mut self { args.insert(name.into(), value.into()); }
        self
    }

    pub fn items(empty: impl Into<String>, rows: Vec<Row>) -> Self {
        Block::Items { empty: empty.into(), rows }
    }

    pub fn drop_zone(action: impl Into<String>, label: impl Into<String>, accept: &[&str]) -> Self {
        Block::Drop { action: action.into(), label: label.into(), help: None, accept: accept.iter().map(|a| a.to_string()).collect() }
    }

    /// A line of help under an input, select, switch or drop zone; nothing for the other blocks
    pub fn help(mut self, text: impl Into<String>) -> Self {
        if let Block::Select { help, .. } | Block::Switch { help, .. } | Block::Drop { help, .. } | Block::Input { help, .. } = &mut self {
            *help = Some(text.into());
        }
        self
    }
}

/// A row of an `Items` block, identified by `id` in what its controls send back
#[derive(Clone, Debug, Serialize)]
pub struct Row {
    id: String,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    subtitle: Option<String>,
    /// A short label beside the title
    #[serde(skip_serializing_if = "Option::is_none")]
    badge: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    switch: Option<RowSwitch>,
    buttons: Vec<RowButton>,
}

#[derive(Clone, Debug, Serialize)]
struct RowSwitch {
    action: String,
    on: bool,
}

#[derive(Clone, Debug, Serialize)]
struct RowButton {
    action: String,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    confirm: Option<String>,
    upload: bool,
}

impl Row {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self { id: id.into(), title: title.into(), subtitle: None, badge: None, switch: None, buttons: vec![] }
    }

    pub fn subtitle(mut self, text: impl Into<String>) -> Self {
        self.subtitle = Some(text.into());
        self
    }

    pub fn badge(mut self, text: impl Into<String>) -> Self {
        self.badge = Some(text.into());
        self
    }

    /// A switch on the row; sends its `action` with `{"row": id, "on": bool}`
    pub fn switch(mut self, action: impl Into<String>, on: bool) -> Self {
        self.switch = Some(RowSwitch { action: action.into(), on });
        self
    }

    /// A button; sends its `action` with `{"row": id}`
    pub fn button(mut self, action: impl Into<String>, label: impl Into<String>) -> Self {
        self.buttons.push(RowButton { action: action.into(), label: label.into(), confirm: None, upload: false });
        self
    }

    /// A button that asks `question` in a popup before it sends anything
    pub fn confirm_button(mut self, action: impl Into<String>, label: impl Into<String>, question: impl Into<String>) -> Self {
        self.buttons.push(RowButton { action: action.into(), label: label.into(), confirm: Some(question.into()), upload: false });
        self
    }

    /// A button that opens a file picker; the files arrive in `tab_upload` with this row's id
    pub fn upload_button(mut self, action: impl Into<String>, label: impl Into<String>) -> Self {
        self.buttons.push(RowButton { action: action.into(), label: label.into(), confirm: None, upload: true });
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn select_keeps_an_unavailable_value() {
        let block = Block::select("mode", "Mode", "old", vec![EnumOption::new("auto", "Automatic")]);
        assert_eq!(json!(block), json!({"type":"select","action":"mode","label":"Mode","value":"old",
            "options":[{"value":"auto","label":"Automatic"}]}));
    }

    #[test]
    fn input_parameters_and_action_context_are_preserved() {
        let block = Block::input("save_url", "Server URL", "initial").placeholder("https://server/mcp")
            .help("Connection address").password().submit_label("Apply").arg("row", "server-1");
        assert_eq!(serde_json::to_value(block).unwrap(), json!({"type": "input", "action": "save_url",
            "label": "Server URL", "value": "initial", "placeholder": "https://server/mcp", "help": "Connection address",
            "password": true, "submit_label": "Apply", "args": {"row": "server-1"}}));
        assert_eq!(serde_json::to_value(Block::input("save", "Name", "")).unwrap(), json!({"type": "input",
            "action": "save", "label": "Name", "value": "", "password": false, "args": {}}));
    }

    #[test]
    fn a_tab_is_sent_in_the_shape_the_backend_reads() {
        let tab = Tab::new()
            .section(Section::new("Hello").block(Block::hint("a hint")).block(Block::switch("loud", "Loud", true).help("why")).block(Block::items(
                "none",
                vec![Row::new("r1", "Row").button("greet", "Greet").upload_button("add", "Add")],
            )))
            .message("done");
        let sent = serde_json::to_value(&tab).unwrap();
        assert_eq!(sent["message"], "done");
        assert!(sent.get("popup").is_none());
        let blocks = &sent["sections"][0]["blocks"];
        assert_eq!(blocks[0], json!({"type": "text", "text": "a hint", "dim": true}));
        assert_eq!(blocks[1], json!({"type": "switch", "action": "loud", "label": "Loud", "help": "why", "on": true}));
        assert_eq!(blocks[2]["rows"][0]["buttons"][1], json!({"action": "add", "label": "Add", "upload": true}));
    }
}
