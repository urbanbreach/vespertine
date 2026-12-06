//! CMP-013 A1: a Mermaid diagram that renders lazily, toggles between diagram and source and
//! follows the appearance.
//!
//! The window shows one diagram block. Until the background render finishes the block shows its
//! source; the "Show source" / "Show diagram" action switches views; the appearance chip switches
//! between the dark and the light theme. The renderer is deliberately slow (1.2 s) so that the
//! appearance can be changed while a render is pending: the result of the previous theme is
//! dropped and the diagram is rendered again with the new palette, so the obsolete palette is
//! never displayed.
//! The row's source choice belongs to the example, separately from the rendered media cache.
//!
//! Without arguments the example runs interactively. With `DIAGRAM_TOGGLE_SCRIPT=1` it changes the
//! appearance while the first render is pending, waits for the diagram, toggles the source view
//! twice by keyboard and exits 0 when every check holds (1 otherwise).

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use vespertine::{
    App, AppContext as _, Bounds, Context, FocusHandle, InteractiveElement, IntoElement,
    KeyBinding, KeyUpEvent, Keystroke, Outline, ParentElement, PlatformInput, Render, Role,
    StatefulInteractiveElement, Styled, Window, WindowBounds, WindowHandle, WindowOptions, actions,
    div, px, size,
};
use vespertine_components::code::CodeCard;
use vespertine_components::diagram::{
    DiagramHandler, DiagramHost, DiagramRenderer, DiagramView, MermanRenderer, Palette, View,
};
use vespertine_platform::application;
use vespertine_theme::document::DocumentTheme;

const SOURCE: &str = "flowchart TD\n  Start[Open the document] --> Check{Diagram ready?}\n  Check -->|no| Source[Show the source]\n  Check -->|yes| Diagram[Show the diagram]\n  Source --> Check\n";
const FRAME: &str = "row-1-mermaid-0";

actions!(diagram_toggle, [FocusNext, FocusPrevious]);

/// `merman` made slow, to keep a render pending long enough to change the appearance.
struct Slow {
    inner: MermanRenderer,
    renders: Arc<Mutex<Vec<bool>>>,
}

impl DiagramRenderer for Slow {
    fn render(&self, source: &str, palette: &Palette) -> Result<String, String> {
        std::thread::sleep(Duration::from_millis(1200));
        self.renders.lock().unwrap().push(palette.dark);
        self.inner.render(source, palette)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Shown {
    Source,
    Failed,
    Diagram { show_source: bool },
}

struct Example {
    host: DiagramHost,
    handler: DiagramHandler,
    dark: bool,
    shown: Vec<(bool, Shown, usize)>,
    renders: Arc<Mutex<Vec<bool>>>,
    focus: FocusHandle,
    scripted: bool,
}

impl Example {
    fn theme(&self) -> DocumentTheme {
        if self.dark {
            DocumentTheme::dark()
        } else {
            DocumentTheme::light()
        }
    }
}

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme();
        let padding = 24.0;
        let view = View {
            width: (window.viewport_size().width.as_f32()
                - 2.0 * (padding + theme.metrics.md_code_padding_y + 1.0))
                .max(1.0),
            scale: window.scale_factor(),
        };
        self.host.begin_pass(&theme, view, window, cx);
        let result = (self.handler)(SOURCE, FRAME, &theme, window, cx);
        if self.scripted {
            let shown = match &result {
                DiagramView::Source => Shown::Source,
                DiagramView::Failed(_) => Shown::Failed,
                DiagramView::Diagram { show_source, .. } => Shown::Diagram {
                    show_source: *show_source,
                },
            };
            let sample = (self.dark, shown, self.renders.lock().unwrap().len());
            if self.shown.last() != Some(&sample) {
                self.shown.push(sample);
            }
        }
        let appearance = format!("Appearance: {}", if self.dark { "dark" } else { "light" });
        let focus_color = theme.text;
        let header = div().flex().child(
            div()
                .id("appearance")
                .role(Role::Button)
                .aria_label(appearance.clone())
                .focusable()
                .tab_stop(true)
                .focus_visible(move |style| {
                    style.outline(Outline::new(px(1.), focus_color, px(-1.)))
                })
                .cursor_pointer()
                .rounded_md()
                .px_3()
                .py_1()
                .bg(theme.border)
                .child(appearance)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dark = !this.dark;
                    cx.notify();
                })),
        );
        let card = CodeCard::new(FRAME, 0, SOURCE)
            .language("mermaid")
            .theme(theme.clone());
        div()
            .id("diagram-demo")
            .track_focus(&self.focus)
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .size_full()
            .bg(theme.bg)
            .text_color(theme.text)
            .font_family(theme.font_sans.clone())
            .p(px(padding))
            .flex()
            .flex_col()
            .gap_3()
            .child(header)
            .child(result.apply_to(card))
    }
}

async fn wait_for(
    cx: &mut vespertine::AsyncApp,
    window: WindowHandle<Example>,
    seconds: u64,
    condition: impl Fn(&Example) -> bool,
) -> bool {
    for _ in 0..seconds * 10 {
        if window
            .read_with(cx, |example, _| condition(example))
            .unwrap_or(false)
        {
            return true;
        }
        cx.background_executor()
            .timer(Duration::from_millis(100))
            .await;
    }
    false
}

fn run_script(cx: &mut App, window: WindowHandle<Example>) {
    cx.spawn(async move |cx| {
        let mut failures = Vec::new();
        let mut check = |name: &str, ok: bool| {
            println!(
                "diagram_toggle: {name}: {}",
                if ok { "ok" } else { "FAILED" }
            );
            if !ok {
                failures.push(name.to_string());
            }
        };
        let pending = wait_for(cx, window, 3, |e| {
            e.shown.iter().any(|(_, shown, _)| *shown == Shown::Source)
        })
        .await;
        check("the source is shown while the render is pending", pending);
        // Change the appearance while the first (dark) render is pending.
        window
            .update(cx, |example, _, cx| {
                example.dark = false;
                cx.notify();
            })
            .ok();
        let ready = wait_for(cx, window, 15, |e| {
            e.shown
                .iter()
                .any(|(_, shown, _)| matches!(shown, Shown::Diagram { .. }))
        })
        .await;
        check("the diagram is shown after the render", ready);
        let (renders, first_diagram) = window
            .read_with(cx, |example, _| {
                (
                    example.renders.lock().unwrap().clone(),
                    example
                        .shown
                        .iter()
                        .find(|(_, shown, _)| matches!(shown, Shown::Diagram { .. }))
                        .cloned(),
                )
            })
            .expect("window state");
        check(
            "the stale dark render ran and the diagram was rendered again with the light palette",
            renders == vec![true, false],
        );
        check(
            "no diagram was shown before the light render finished, and none for the dark theme",
            first_diagram.is_some_and(|(dark, _, renders)| !dark && renders >= 2),
        );
        let focus = window
            .read_with(cx, |example, _| example.focus.clone())
            .expect("script window focus");
        // Dispatch can redraw the root, so don't borrow the Example entity during input.
        cx.update_window(window.into(), |_, window, cx| {
            window.focus(&focus, cx);
            let tab = Keystroke::parse("tab").expect("Tab keystroke");
            window.dispatch_keystroke(tab.clone(), cx);
            window.dispatch_keystroke(tab, cx);
        })
        .expect("dispatch Tab");
        for (name, expect_source) in [("source view", true), ("diagram view", false)] {
            cx.update_window(window.into(), |_, window, cx| {
                let keystroke = Keystroke::parse("space").expect("Space keystroke");
                window.dispatch_keystroke(keystroke.clone(), cx);
                window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
            })
            .expect("dispatch Space");
            let switched = wait_for(cx, window, 3, |e| {
                e.shown.last().is_some_and(|(_, shown, _)| {
                    *shown
                        == Shown::Diagram {
                            show_source: expect_source,
                        }
                })
            })
            .await;
            check(&format!("the toggle shows the {name}"), switched);
        }
        println!(
            "diagram_toggle: {}",
            if failures.is_empty() {
                "all checks passed".to_string()
            } else {
                format!("{} check(s) failed", failures.len())
            }
        );
        std::process::exit(i32::from(!failures.is_empty()));
    })
    .detach();
}

fn main() {
    let script = std::env::var_os("DIAGRAM_TOGGLE_SCRIPT").is_some_and(|value| value == "1");
    application().run(move |cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("tab", FocusNext, None),
            KeyBinding::new("shift-tab", FocusPrevious, None),
        ]);
        let bounds = Bounds::centered(None, size(px(640.0), px(480.0)), cx);
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |window, cx| {
                    let renders = Arc::new(Mutex::new(Vec::new()));
                    let host = DiagramHost::with_renderer(Arc::new(Slow {
                        inner: MermanRenderer,
                        renders: renders.clone(),
                    }));
                    // This example has one logical row. A virtual transcript would keep this
                    // state above its row views and prune the keys of deleted rows.
                    let source_choices = Rc::new(RefCell::new(HashSet::<String>::new()));
                    let choices = source_choices.clone();
                    let handler = host.handler_with_presentation(
                        move |frame, _| choices.borrow().contains(frame),
                        move |frame, _, _| {
                            let mut choices = source_choices.borrow_mut();
                            if !choices.remove(frame) {
                                choices.insert(frame.to_owned());
                            }
                        },
                    );
                    let focus = cx.focus_handle();
                    window.focus(&focus, cx);
                    cx.new(|_| Example {
                        handler,
                        host,
                        dark: true,
                        shown: Vec::new(),
                        renders,
                        focus,
                        scripted: script,
                    })
                },
            )
            .expect("open the window");
        if script {
            run_script(cx, window);
        }
        cx.activate(true);
    });
}
