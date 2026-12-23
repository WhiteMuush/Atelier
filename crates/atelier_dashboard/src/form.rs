//! A small modal that asks for a few values, shows the exact command, and asks to type the
//! target's name before a change to production.

use editor::{Editor, EditorEvent};
use gpui::{DismissEvent, Entity, EventEmitter, FocusHandle, Focusable};
use ui::prelude::*;
use workspace::ModalView;

pub struct Field {
    pub label: SharedString,
    pub value: String,
}

type Preview = Box<dyn Fn(&[String]) -> String>;
type Submit = Box<dyn FnOnce(Vec<String>, &mut Window, &mut App)>;

pub struct FormModal {
    title: SharedString,
    fields: Vec<(SharedString, Entity<Editor>)>,
    preview: Preview,
    /// The production target the user must type to confirm.
    confirm_word: Option<String>,
    confirm_editor: Option<Entity<Editor>>,
    submit_label: &'static str,
    on_submit: Option<Submit>,
    error: Option<SharedString>,
    focus_handle: FocusHandle,
}

impl EventEmitter<DismissEvent> for FormModal {}
impl ModalView for FormModal {}

impl Focusable for FormModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.fields
            .first()
            .map(|(_, editor)| editor.focus_handle(cx))
            .or_else(|| self.confirm_editor.as_ref().map(|e| e.focus_handle(cx)))
            .unwrap_or_else(|| self.focus_handle.clone())
    }
}

impl FormModal {
    pub fn new(
        title: impl Into<SharedString>,
        fields: Vec<Field>,
        preview: impl Fn(&[String]) -> String + 'static,
        confirm_word: Option<String>,
        submit_label: &'static str,
        on_submit: impl FnOnce(Vec<String>, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut single_line = |value: &str, placeholder: &str, cx: &mut Context<Self>| {
            let editor = cx.new(|cx| {
                let mut editor = Editor::single_line(window, cx);
                editor.set_text(value, window, cx);
                editor.set_placeholder_text(placeholder, window, cx);
                editor
            });
            cx.subscribe(&editor, |_, _, event: &EditorEvent, cx| {
                if matches!(event, EditorEvent::BufferEdited) {
                    cx.notify();
                }
            })
            .detach();
            editor
        };
        let fields = fields
            .into_iter()
            .map(|field| {
                let editor = single_line(&field.value, &field.label, cx);
                (field.label, editor)
            })
            .collect();
        let confirm_editor = confirm_word
            .as_ref()
            .map(|word| single_line("", &format!("Type {word}"), cx));
        Self {
            title: title.into(),
            fields,
            preview: Box::new(preview),
            confirm_word,
            confirm_editor,
            submit_label,
            on_submit: Some(Box::new(on_submit)),
            error: None,
            focus_handle: cx.focus_handle(),
        }
    }

    fn values(&self, cx: &App) -> Vec<String> {
        self.fields
            .iter()
            .map(|(_, editor)| editor.read(cx).text(cx).trim().to_string())
            .collect()
    }

    fn cancel(&mut self, _: &menu::Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn confirm(&mut self, _: &menu::Confirm, window: &mut Window, cx: &mut Context<Self>) {
        self.submit(window, cx);
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let values = self.values(cx);
        if let Some(index) = values.iter().position(String::is_empty) {
            self.error = Some(format!("{} is required", self.fields[index].0).into());
            cx.notify();
            return;
        }
        if let (Some(word), Some(editor)) = (&self.confirm_word, &self.confirm_editor)
            && editor.read(cx).text(cx).trim() != word
        {
            self.error = Some(format!("Type {word} to confirm").into());
            cx.notify();
            return;
        }
        if let Some(on_submit) = self.on_submit.take() {
            on_submit(values, window, cx);
        }
        cx.emit(DismissEvent);
    }
}

impl Render for FormModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let command = (self.preview)(&self.values(cx));
        let colors = cx.theme().colors();
        v_flex()
            .key_context("AtelierForm")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::confirm))
            .elevation_3(cx)
            .w(rems(34.))
            .p_3()
            .gap_2()
            .child(Headline::new(self.title.clone()).size(HeadlineSize::Small))
            .children(self.fields.iter().map(|(label, editor)| {
                v_flex()
                    .gap_1()
                    .child(
                        Label::new(label.clone())
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .border_1()
                            .border_color(colors.border_variant)
                            .child(editor.clone()),
                    )
            }))
            .child(
                div()
                    .p_2()
                    .rounded_sm()
                    .bg(colors.editor_background)
                    .child(Label::new(command).size(LabelSize::Small).buffer_font(cx)),
            )
            .when_some(
                self.confirm_word.clone().zip(self.confirm_editor.clone()),
                |this, (word, editor)| {
                    this.child(
                        Label::new(format!("{word} is production. Type its name to confirm."))
                            .size(LabelSize::Small)
                            .color(Color::Error),
                    )
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .rounded_sm()
                            .border_1()
                            .border_color(colors.border_variant)
                            .child(editor),
                    )
                },
            )
            .when_some(self.error.clone(), |this, error| {
                this.child(Label::new(error).size(LabelSize::Small).color(Color::Error))
            })
            .child(
                h_flex()
                    .justify_end()
                    .gap_1()
                    .child(
                        Button::new("atelier-form-cancel", "Cancel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                    )
                    .child(
                        Button::new("atelier-form-submit", self.submit_label)
                            .style(ButtonStyle::Filled)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}
