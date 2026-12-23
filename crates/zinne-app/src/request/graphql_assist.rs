//! Suggestions and hover docs in the GraphQL query editor. What to show is
//! worked out by `zinne-graphql`; this turns it into the editor's types.

use std::rc::Rc;

use anyhow::Result;
use gpui_kit::component::input::{
    CompletionProvider, EditorState, HoverProvider, Rope, RopeExt as _, ShowCompletions,
};
use gpui_kit::{App, Entity, KeyBinding, Task, Window, px};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    CompletionTriggerKind, Documentation, Hover, HoverContents, MarkupContent, MarkupKind, Range,
    TextEdit,
};
use zinne_graphql::{Item, ItemKind, analyze, complete};

use super::graphql_schema::SchemaBar;

/// The editor's own context: gpui-kit binds no key to its suggestions.
const CONTEXT: &str = "Input && mode == editor";

pub fn key_bindings() -> Vec<KeyBinding> {
    let mut keys = vec![KeyBinding::new(
        "ctrl-space",
        ShowCompletions,
        Some(CONTEXT),
    )];
    if cfg!(target_os = "macos") {
        // macOS itself takes ctrl-space when there are several keyboards.
        keys.push(KeyBinding::new("cmd-i", ShowCompletions, Some(CONTEXT)));
    }
    keys
}

/// Give `query` suggestions and docs from the schema `bar` shows.
pub fn install(query: &Entity<EditorState>, bar: &Entity<SchemaBar>, cx: &mut App) {
    let assist = Rc::new(Assist { bar: bar.clone() });
    query.update(cx, |state, _| {
        let lsp = state.lsp_mut();
        lsp.completion_provider = Some(assist.clone());
        lsp.hover_provider = Some(assist);
        // Room for a field and its type.
        lsp.completion_menu.max_width = px(400.);
    });
}

struct Assist {
    bar: Entity<SchemaBar>,
}

impl CompletionProvider for Assist {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let cached = self.bar.read(cx).schema();
        let query = text.to_string();
        let found = complete(cached.as_deref().map(|c| &c.schema), &query, offset);
        let word = &query[found.replace.clone()];
        // Unasked, the menu opens for a word, or where one has to come.
        // Elsewhere it would take the Enter meant for a new line.
        let wanted = trigger.trigger_kind == CompletionTriggerKind::INVOKED
            || match word.chars().next() {
                Some(first) => !first.is_ascii_digit(),
                None => {
                    let before = &query[..offset];
                    found.wants_word || before.ends_with('(') || before.ends_with("...")
                }
            };
        if !wanted {
            return Task::ready(Ok(CompletionResponse::Array(Vec::new())));
        }
        let range = Range::new(
            text.offset_to_position(found.replace.start),
            text.offset_to_position(found.replace.end),
        );
        let items = found.items.into_iter().map(|i| item(i, word, range));
        Task::ready(Ok(CompletionResponse::Array(items.collect())))
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        // Typed, not pasted.
        let mut chars = new_text.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) => c.is_ascii_alphanumeric() || "_$@.(: ".contains(c),
            // An opening bracket may come with its closing one.
            (Some('('), Some(')')) => true,
            _ => false,
        }
    }
}

fn item(item: Item, word: &str, range: Range) -> CompletionItem {
    // Its length is how much of the label is highlighted.
    let matched = if item.is_prefix { word } else { "" };
    CompletionItem {
        label: item.label,
        kind: Some(match item.kind {
            ItemKind::Keyword | ItemKind::Directive => CompletionItemKind::KEYWORD,
            ItemKind::Field => CompletionItemKind::FIELD,
            ItemKind::Argument => CompletionItemKind::PROPERTY,
            ItemKind::EnumValue => CompletionItemKind::ENUM_MEMBER,
            ItemKind::Type => CompletionItemKind::CLASS,
            ItemKind::Variable => CompletionItemKind::VARIABLE,
            ItemKind::Fragment => CompletionItemKind::SNIPPET,
            ItemKind::Value => CompletionItemKind::VALUE,
        }),
        detail: item.detail,
        documentation: item.docs.map(|d| Documentation::MarkupContent(markdown(d))),
        deprecated: Some(item.deprecated),
        filter_text: Some(matched.to_string()),
        text_edit: Some(CompletionTextEdit::Edit(TextEdit {
            range,
            new_text: item.insert,
        })),
        ..CompletionItem::default()
    }
}

impl HoverProvider for Assist {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<Hover>>> {
        let cached = self.bar.read(cx).schema();
        let query = text.to_string();
        let found = analyze(cached.as_deref().map(|c| &c.schema), &query, "", "");
        let hover = found.symbol_at(offset).map(|(span, symbol)| Hover {
            contents: HoverContents::Markup(markdown(symbol.markdown())),
            range: Some(Range::new(
                text.offset_to_position(span.start),
                text.offset_to_position(span.end),
            )),
        });
        Task::ready(Ok(hover))
    }
}

fn markdown(value: String) -> MarkupContent {
    MarkupContent {
        kind: MarkupKind::Markdown,
        value,
    }
}
