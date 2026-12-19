//! A centered empty state shared by screens that have nothing to show.

use std::rc::Rc;

use gpui_kit::{
    App, ClickEvent, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    SharedString, Styled, TestSupportExt, Window,
    base::TestTextExt,
    component::{
        Sizable,
        button::Button,
        empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle},
    },
    div,
};

/// The optional action button's click callback.
type EmptyAction = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A presentational empty state: a centered title, optional description and
/// optional action button. Callers own when it shows and what the action does.
#[derive(IntoElement)]
pub struct EmptyState {
    id: ElementId,
    title: SharedString,
    description: Option<SharedString>,
    action_label: Option<SharedString>,
    on_action: Option<EmptyAction>,
}

impl std::fmt::Debug for EmptyState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmptyState")
            .field("id", &self.id)
            .field("title", &self.title)
            .field("description", &self.description)
            .field("action_label", &self.action_label)
            .field("has_action", &self.on_action.is_some())
            .finish()
    }
}

impl EmptyState {
    /// An empty state with a caller-supplied element id and title.
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            description: None,
            action_label: None,
            on_action: None,
        }
    }

    /// Adds the supporting line under the title.
    #[must_use]
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Adds an action button with its label and click callback. The button id
    /// is the state's id followed by `-action`.
    #[must_use]
    pub fn action(
        mut self,
        label: impl Into<SharedString>,
        on_action: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.action_label = Some(label.into());
        self.on_action = Some(Rc::new(on_action));
        self
    }
}

impl RenderOnce for EmptyState {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            title,
            description,
            action_label,
            on_action,
        } = self;
        let action_id = ElementId::Name(format!("{id}-action").into());
        let mut header =
            EmptyHeader::new().title(EmptyTitle::new().child(title.clone().test_text(title)));
        if let Some(description) = description {
            header = header.description(
                EmptyDescription::new().child(description.clone().test_text(description)),
            );
        }
        let mut empty = Empty::new().border_1().header(header);
        if let (Some(label), Some(on_action)) = (action_label, on_action) {
            empty = empty.content(
                EmptyContent::new().child(
                    Button::new(action_id)
                        .small()
                        .outline()
                        .label(label)
                        .on_click(move |event, window, cx| on_action(event, window, cx)),
                ),
            );
        }
        div()
            .id(id)
            .test_support()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(empty)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use gpui_kit::{
        Context, IntoElement, Render, TestAppContext, VisualTestContext, Window,
        base::test_support::texts, test::TestWindowExt,
    };

    use super::{EmptyAction, EmptyState};

    struct EmptyStateTest {
        on_action: Option<EmptyAction>,
    }

    impl Render for EmptyStateTest {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            let mut state = EmptyState::new("empty-state-test", "No results")
                .description("Try changing your filters.");
            if let Some(on_action) = self.on_action.clone() {
                state = state.action("Retry", move |event, window, cx| {
                    on_action(event, window, cx);
                });
            }
            state
        }
    }

    fn has_text(cx: &mut VisualTestContext, expected: &str) -> bool {
        let mut found = false;
        cx.update(|window, _| {
            found = texts(window)
                .iter()
                .any(|entry| entry.visible() && entry.text() == expected);
        });
        found
    }

    #[gpui_kit::test]
    fn empty_state_shows_its_title_description_and_fires_its_action_once(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let clicks = Rc::new(Cell::new(0_u32));
        let recorded = Rc::clone(&clicks);
        let (_root, cx) = cx.add_window_view(move |_, _| EmptyStateTest {
            on_action: Some(Rc::new(move |_, _, _| {
                recorded.set(recorded.get() + 1);
            })),
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(
            cx.update(|window, _| window.try_find("empty-state-test").is_some()),
            "the widget keeps its caller-supplied id"
        );
        assert!(has_text(&mut *cx, "No results"), "the title is shown");
        assert!(
            has_text(&mut *cx, "Try changing your filters."),
            "the description is shown"
        );
        assert!(
            cx.update(|window, _| window.try_find("empty-state-test-action").is_some()),
            "the action button is shown"
        );

        cx.update(|window, app| window.click("empty-state-test-action", app));
        assert_eq!(clicks.get(), 1, "one click fires the action once");
    }
}
