//! Forms: which controls belong to which `<form>`, their current values,
//! and the query a submission sends (application/x-www-form-urlencoded).
//!
//! The app keeps what the user typed in the `value` attribute of inputs
//! and textareas, ticks checkboxes and radios with `checked`, and marks the
//! chosen option with `selected`; this module only reads the tree.

use crate::dom::{Dom, NodeId, DOCUMENT};
use crate::url::encode_query;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    /// text, search, email, url, tel, number, date... and unknown types.
    Text,
    Password,
    Hidden,
    Checkbox,
    Radio,
    /// `<input type=submit>` or a `<button>` (type submit, the default).
    Submit,
    /// `<input type=image>`: a submit button that sends `name.x`/`name.y`.
    Image,
    Reset,
    /// `<button type=button>`, `<input type=button>`: does nothing here.
    Button,
    File,
    Textarea,
    Select,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub node: NodeId,
    pub kind: FieldKind,
    pub name: String,
    /// Inputs: the `value` attribute ("on" for a checkbox or radio without
    /// one); textarea: its `value` attribute if the app set one, else its
    /// text; select: the chosen option's value.
    pub value: String,
    /// Checkbox and radio: ticked.
    pub checked: bool,
    /// `disabled`, or inside a disabled `<fieldset>`: never submitted.
    pub disabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Form {
    pub node: NodeId,
    /// The `action` attribute as written (trimmed), "" for none: the
    /// page's own URL.
    pub action: String,
    /// "GET" or "POST".
    pub method: String,
    /// Its controls in document order.
    pub fields: Vec<Field>,
}

impl Form {
    /// The first submit button: what pressing Enter in a field clicks.
    pub fn default_button(&self) -> Option<NodeId> {
        self.fields.iter().find(|f| matches!(f.kind, FieldKind::Submit | FieldKind::Image)).map(|f| f.node)
    }
}

fn is_control(dom: &Dom, id: NodeId) -> bool {
    matches!(dom.name(id), Some("input" | "button" | "select" | "textarea"))
}

/// Every form of the page with its fields.
pub fn forms(dom: &Dom) -> Vec<Form> {
    let all = dom.descendants(DOCUMENT);
    let mut out: Vec<Form> = all
        .iter()
        .filter(|&&n| dom.name(n) == Some("form"))
        .map(|&n| {
            let method = match dom.attr(n, "method") {
                Some(m) if m.trim().eq_ignore_ascii_case("post") => "POST",
                _ => "GET",
            };
            Form {
                node: n,
                action: String::from(dom.attr(n, "action").unwrap_or("").trim()),
                method: String::from(method),
                fields: Vec::new(),
            }
        })
        .collect();
    let form_ids: Vec<NodeId> = out.iter().map(|f| f.node).collect();
    let mut last_form = None;
    for &n in &all {
        if dom.name(n) == Some("form") {
            last_form = Some(n);
        }
        if !is_control(dom, n) {
            continue;
        }
        if let Some(f) = owner(dom, n, &form_ids, last_form) {
            if let Some(form) = out.iter_mut().find(|x| x.node == f) {
                form.fields.push(field(dom, n));
            }
        }
    }
    out
}

/// The form a control belongs to: the one its `form` attribute names, the
/// one around it, or, for a form the parser had to leave empty inside a
/// table (`<table><form><tr><td><input>`), the one before it in that table.
pub fn form_of(dom: &Dom, control: NodeId) -> Option<NodeId> {
    if (control as usize) >= dom.len() || !is_control(dom, control) {
        return None;
    }
    let all = dom.descendants(DOCUMENT);
    let at = all.iter().position(|&n| n == control)?;
    let form_ids: Vec<NodeId> = all.iter().copied().filter(|&n| dom.name(n) == Some("form")).collect();
    let last_form = all[..at].iter().rev().copied().find(|&n| dom.name(n) == Some("form"));
    owner(dom, control, &form_ids, last_form)
}

/// `last_form`: the last form element before the control in document order.
fn owner(dom: &Dom, control: NodeId, form_ids: &[NodeId], last_form: Option<NodeId>) -> Option<NodeId> {
    if let Some(id) = dom.attr(control, "form") {
        if let Some(&f) = form_ids.iter().find(|&&f| dom.attr(f, "id") == Some(id)) {
            return Some(f);
        }
    }
    let mut p = dom.parent(control);
    while let Some(n) = p {
        if dom.name(n) == Some("form") {
            return Some(n);
        }
        p = dom.parent(n);
    }
    // A form left empty in a table: the last such form before the control,
    // if the control is inside the same table.
    let form = last_form?;
    if !dom.children(form).is_empty() {
        return None;
    }
    let table = dom.ancestor_named(dom.parent(form)?, "table")?;
    let mut p = dom.parent(control);
    while let Some(n) = p {
        if n == table {
            return Some(form);
        }
        p = dom.parent(n);
    }
    None
}

fn field(dom: &Dom, n: NodeId) -> Field {
    let name = String::from(dom.attr(n, "name").unwrap_or(""));
    let value_attr = dom.attr(n, "value");
    let (kind, value) = match dom.name(n).unwrap_or("") {
        "input" => {
            let t = dom.attr(n, "type").unwrap_or("text").trim().to_ascii_lowercase();
            let kind = match t.as_str() {
                "password" => FieldKind::Password,
                "hidden" => FieldKind::Hidden,
                "checkbox" => FieldKind::Checkbox,
                "radio" => FieldKind::Radio,
                "submit" => FieldKind::Submit,
                "image" => FieldKind::Image,
                "reset" => FieldKind::Reset,
                "button" => FieldKind::Button,
                "file" => FieldKind::File,
                _ => FieldKind::Text,
            };
            let value = match kind {
                FieldKind::Checkbox | FieldKind::Radio => String::from(value_attr.unwrap_or("on")),
                // Single-line fields hold no line breaks.
                FieldKind::Text | FieldKind::Password => {
                    value_attr.unwrap_or("").chars().filter(|&c| c != '\n' && c != '\r').collect()
                }
                _ => String::from(value_attr.unwrap_or("")),
            };
            (kind, value)
        }
        "button" => {
            let kind = match dom.attr(n, "type").map(|t| t.trim().to_ascii_lowercase()).as_deref() {
                Some("reset") => FieldKind::Reset,
                Some("button") => FieldKind::Button,
                _ => FieldKind::Submit,
            };
            (kind, String::from(value_attr.unwrap_or("")))
        }
        "textarea" => {
            let v = match value_attr {
                Some(v) => String::from(v),
                None => dom.text_content(n),
            };
            (FieldKind::Textarea, v)
        }
        _ => {
            let v = selected_option(dom, n).map(|o| option_value(dom, o)).unwrap_or_default();
            (FieldKind::Select, v)
        }
    };
    Field { node: n, kind, name, value, checked: dom.attr(n, "checked").is_some(), disabled: disabled(dom, n) }
}

fn disabled(dom: &Dom, n: NodeId) -> bool {
    if dom.attr(n, "disabled").is_some() {
        return true;
    }
    // Inside a disabled fieldset, except in its first legend.
    let mut child = n;
    let mut p = dom.parent(n);
    while let Some(a) = p {
        if dom.name(a) == Some("fieldset") && dom.attr(a, "disabled").is_some() {
            let first_legend = dom.children(a).iter().copied().find(|&c| dom.name(c) == Some("legend"));
            if first_legend != Some(child) {
                return true;
            }
        }
        child = a;
        p = dom.parent(a);
    }
    false
}

/// The options of a select (inside optgroups too), in order.
fn options(dom: &Dom, select: NodeId) -> Vec<NodeId> {
    dom.descendants(select).into_iter().filter(|&o| dom.name(o) == Some("option")).collect()
}

/// The option a single-choice select shows: the last one marked
/// `selected`, else the first that is not disabled.
pub fn selected_option(dom: &Dom, select: NodeId) -> Option<NodeId> {
    let opts = options(dom, select);
    opts.iter()
        .rev()
        .copied()
        .find(|&o| dom.attr(o, "selected").is_some())
        .or_else(|| opts.iter().copied().find(|&o| dom.attr(o, "disabled").is_none()))
}

/// An option's value: its `value` attribute, else its text with
/// whitespace collapsed.
pub fn option_value(dom: &Dom, option: NodeId) -> String {
    match dom.attr(option, "value") {
        Some(v) => String::from(v),
        None => {
            let t = dom.text_content(option);
            let words: Vec<&str> = t.split_ascii_whitespace().collect();
            words.join(" ")
        }
    }
}

/// What submitting `form_node` sends: (method "GET" or "POST", the action
/// as written, "" meaning the page URL, to resolve with
/// [`crate::url::Url::join`]; the encoded query). `submitter` is the button
/// clicked, if any: its name=value is sent and its `formaction` /
/// `formmethod` win. Disabled and unnamed controls, unticked boxes,
/// other buttons, file inputs are left out; textarea line breaks are sent
/// as CR LF.
pub fn submission(dom: &Dom, form_node: NodeId, submitter: Option<NodeId>) -> (String, String, String) {
    let all = forms(dom);
    let Some(form) = all.into_iter().find(|f| f.node == form_node) else {
        return (String::from("GET"), String::new(), String::new());
    };
    let mut method = form.method.clone();
    let mut action = form.action.clone();
    let sub = submitter.and_then(|s| {
        form.fields.iter().find(|f| f.node == s && !f.disabled && matches!(f.kind, FieldKind::Submit | FieldKind::Image))
    });
    if let Some(s) = sub {
        if let Some(a) = dom.attr(s.node, "formaction") {
            action = String::from(a.trim());
        }
        if let Some(m) = dom.attr(s.node, "formmethod") {
            method = String::from(if m.trim().eq_ignore_ascii_case("post") { "POST" } else { "GET" });
        }
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    for f in &form.fields {
        if f.disabled {
            continue;
        }
        let is_sub = sub.is_some_and(|s| s.node == f.node);
        if f.kind == FieldKind::Image && is_sub {
            let prefix = if f.name.is_empty() { String::new() } else { f.name.clone() + "." };
            pairs.push((prefix.clone() + "x", String::from("0")));
            pairs.push((prefix + "y", String::from("0")));
            continue;
        }
        if f.name.is_empty() {
            continue;
        }
        match f.kind {
            FieldKind::Checkbox | FieldKind::Radio => {
                if f.checked {
                    pairs.push((f.name.clone(), f.value.clone()));
                }
            }
            FieldKind::Submit => {
                if is_sub {
                    pairs.push((f.name.clone(), f.value.clone()));
                }
            }
            FieldKind::Image | FieldKind::Reset | FieldKind::Button | FieldKind::File => {}
            FieldKind::Select => {
                if dom.attr(f.node, "multiple").is_some() {
                    for o in options(dom, f.node) {
                        if dom.attr(o, "selected").is_some() && dom.attr(o, "disabled").is_none() {
                            pairs.push((f.name.clone(), option_value(dom, o)));
                        }
                    }
                } else if selected_option(dom, f.node).is_some() {
                    pairs.push((f.name.clone(), f.value.clone()));
                }
            }
            FieldKind::Textarea => {
                let mut v = String::with_capacity(f.value.len());
                let mut chars = f.value.chars().peekable();
                while let Some(c) = chars.next() {
                    match c {
                        '\r' => {
                            if chars.peek() == Some(&'\n') {
                                chars.next();
                            }
                            v.push_str("\r\n");
                        }
                        '\n' => v.push_str("\r\n"),
                        c => v.push(c),
                    }
                }
                pairs.push((f.name.clone(), v));
            }
            FieldKind::Hidden if f.name.eq_ignore_ascii_case("_charset_") => {
                pairs.push((f.name.clone(), String::from("UTF-8")));
            }
            FieldKind::Text | FieldKind::Password | FieldKind::Hidden => {
                pairs.push((f.name.clone(), f.value.clone()));
            }
        }
    }
    let mut query = String::new();
    for (i, (k, v)) in pairs.iter().enumerate() {
        if i > 0 {
            query.push('&');
        }
        query.push_str(&encode_query(k));
        query.push('=');
        query.push_str(&encode_query(v));
    }
    (method, action, query)
}
