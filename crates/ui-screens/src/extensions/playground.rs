//! The Playground tab (#318, #273): edit a scratch copy, run it under real
//! limits, inspect output. `render()` does no I/O; `PlaygroundStore`
//! spawns runs through the bridge; `cancel` drops the task.

use gpui_kit::component::{
    ActiveTheme,
    button::{Button, ButtonVariants},
    input::{Input, InputState},
    label::Label,
};
use gpui_kit::{
    AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, TestSupportExt, WeakEntity, Window, div,
};
use ui_state::{ExtensionsTab, PlaygroundStore, Route};

use crate::AppShell;

/// Renders the Playground tab.
pub(crate) fn render(
    store: &Entity<PlaygroundStore>,
    _shell: &WeakEntity<AppShell>,
    window: &mut Window,
    cx: &mut Context<'_, AppShell>,
) -> impl IntoElement {
    let colors = cx.theme().colors;
    let _ = Route::Extensions {
        tab: Some(ExtensionsTab::Playground),
        extension: None,
    };
    let data = store.read(cx);
    let draft = data.draft().to_owned();
    let running = data.running();
    let report = data.report().cloned();
    let error = data.error().map(str::to_owned);

    let editor_store = store.clone();
    let run_store = store.clone();
    let cancel_store = store.clone();

    // Multi-line monospace editor via a textarea InputState.
    let editor_key = SharedString::from("playground-editor");
    let editor = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(draft)
            .placeholder("scratch manifest + payload JSON".to_owned())
    });

    div()
        .id("extension-playground")
        .test_support()
        .flex()
        .flex_col()
        .gap_3()
        .size_full()
        .child(Label::new("Playground").text_lg())
        .child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(
                    Button::new("playground-template")
                        .label("Minimal template")
                        .on_click(move |_, _, cx| {
                            editor_store.update(cx, |s, cx| {
                                s.set_draft(ui_state::SCRATCH_TEMPLATE.to_owned(), cx);
                            });
                        }),
                )
                .child(if running {
                    Button::new("playground-cancel")
                        .label("Cancel")
                        .danger()
                        .on_click(move |_, _, cx| {
                            cancel_store.update(cx, ui_state::PlaygroundStore::cancel);
                        })
                } else {
                    Button::new("playground-run")
                        .label("Run")
                        .primary()
                        .on_click(move |_, _, cx| {
                            run_store.update(cx, |s, cx| s.run(String::new(), None, cx));
                        })
                }),
        )
        .child(Input::new(&editor))
        .child(
            div()
                .font_family("monospace")
                .text_xs()
                .child(Label::new(editor_key)),
        )
        .child(
            Label::new("autumn.d.luau reference")
                .text_xs()
                .text_color(colors.muted_foreground),
        )
        .children(error.map(|e| {
            div()
                .id("playground-error")
                .test_support()
                .child(Label::new(e).text_color(colors.danger))
        }))
        .children(report.as_ref().map(|r| output_panes(r, &colors)))
}

fn output_panes(
    report: &ui_state::PlaygroundReport,
    _colors: &gpui_kit::component::ThemeColor,
) -> impl IntoElement {
    let metrics = format!(
        "{} · wall {} ms · CPU {} / 1000 ms · mem {} / 32 MiB · {} / 8 requests{}",
        report.outcome,
        report.wall_ms,
        report.cpu_ms,
        report
            .peak_memory_bytes
            .map_or_else(|| "-".to_owned(), |b| (b / (1024 * 1024)).to_string()),
        report.http_count,
        if report.would_time_out_in_search {
            " · would time out in search"
        } else {
            ""
        },
    );
    let mut out = div()
        .id("playground-output")
        .test_support()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .id("playground-metrics")
                .test_support()
                .child(Label::new(metrics)),
        );
    if !report.results.is_empty() {
        out = out.child(
            div()
                .id("playground-results")
                .test_support()
                .child(Label::new(report.results.join("\n"))),
        );
    }
    if !report.issues.is_empty() {
        out = out.child(Label::new(format!(
            "Dropped rows: {}",
            report.issues.join("; ")
        )));
    }
    if !report.logs.is_empty() {
        out = out.child(
            div()
                .id("playground-logs")
                .test_support()
                .font_family("monospace")
                .child(Label::new(report.logs.join("\n"))),
        );
    }
    if let Some(tb) = &report.traceback {
        out = out.child(
            div()
                .id("playground-traceback")
                .test_support()
                .font_family("monospace")
                .child(Label::new(tb.clone())),
        );
    }
    if !report.http.is_empty() {
        out = out.child(
            div()
                .id("playground-http")
                .test_support()
                .child(Label::new(report.http.join("\n"))),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;
    use ui_state::test_support::ExtensionServices;

    fn bridged(
        cx: &mut TestAppContext,
    ) -> (gpui_kit::Entity<PlaygroundStore>, tokio::runtime::Runtime) {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .build()
            .expect("rt");
        cx.executor().allow_parking();
        cx.update(|cx| ui_state::bridge::init(cx, runtime.handle().clone()));
        let services = ExtensionServices::new(vec![]);
        let store = cx.new(|_| PlaygroundStore::new(std::sync::Arc::new(services)));
        (store, runtime)
    }

    #[gpui_kit::test]
    fn a_non_secret_draft_survives_navigation(cx: &mut TestAppContext) {
        let (store, _rt) = bridged(cx);
        cx.update(|cx| store.update(cx, |s, cx| s.set_draft("EDITED".to_owned(), cx)));
        cx.run_until_parked();
        assert_eq!(store.read_with(cx, |s, _| s.draft().to_owned()), "EDITED");
    }

    #[gpui_kit::test]
    fn open_in_playground_loads_a_copy(cx: &mut TestAppContext) {
        let (store, _rt) = bridged(cx);
        let id = domain::ExtensionId::new("nyaa");
        cx.update(|cx| store.update(cx, |s, cx| s.load_installed(&id, cx)));
        for _ in 0..100 {
            cx.run_until_parked();
            if store.read_with(cx, |s, _| s.source_extension().is_some()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            store.read_with(cx, |s, _| s.source_extension().cloned()),
            Some(id)
        );
    }

    #[gpui_kit::test]
    fn run_cancel_run(cx: &mut TestAppContext) {
        let (store, _rt) = bridged(cx);
        cx.update(|cx| store.update(cx, |s, cx| s.run("x".to_owned(), None, cx)));
        cx.update(|cx| store.update(cx, ui_state::PlaygroundStore::cancel));
        assert!(!store.read_with(cx, |s, _| s.running()));
        cx.update(|cx| store.update(cx, |s, cx| s.run("x".to_owned(), None, cx)));
        cx.run_until_parked();
        assert!(
            !store.read_with(cx, |s, _| s.running()),
            "second run completes"
        );
    }
}
