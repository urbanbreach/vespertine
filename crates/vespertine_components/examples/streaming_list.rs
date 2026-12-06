//! CMP-029 A1: tokens stream into a variable-height list that follows the bottom, detaches when
//! the user scrolls up, keeps its anchor when tall media lands below, and re-pins when the user
//! returns toward the bottom.
//!
//! Use Find to count and step through matches (try "café") in the same list. Close or press
//! Escape to resume reading where you were. Wheel up to detach or down to re-engage.
//! `STREAMING_SCRIPT=1` checks the follow and find paths, then exits with the result.

use std::{
    cell::{OnceCell, RefCell},
    rc::Rc,
    time::Duration,
};

use vespertine::{
    App, AppContext as _, AsyncApp, Bounds, ClipboardItem, Context, Entity, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, Keystroke, ListAlignment, ListState,
    ParentElement, PlatformInput, Render, ScrollDelta, ScrollWheelEvent, SharedString, Styled,
    Subscription, Window, WindowBounds, WindowHandle, WindowOptions, div, list, point, px, rgb,
    size,
};
use vespertine_components::controls::Button;
use vespertine_components::markdown_doc::{Markdown, MarkdownDocument, MarkdownOptions};
use vespertine_components::streaming::{Commit, FollowController, ReadingPosition};
use vespertine_components::text::{TextField, TextFieldEvent};
use vespertine_platform::application;
use vespertine_richtext::search::{GroupMatcher, HighlightDeclaration, HighlightSpec, Query};
use vespertine_richtext::{highlight, text_root};

struct Row {
    key: usize,
    height: f32,
    document: MarkdownDocument,
    groups: OnceCell<Vec<GroupMatcher>>,
}

impl Row {
    fn new(key: usize, height: f32) -> Self {
        let body = if key.is_multiple_of(4) {
            "Notes from the [**Café**](https://example.com/)"
        } else {
            "Streaming log entry"
        };
        let continuation = if key == 0 {
            ". This reply wraps across lines: it is still one searchable group, and a reader who \
             has scrolled into the middle of the row returns to the same offset after closing Find."
        } else {
            ""
        };
        Self {
            key,
            height,
            document: MarkdownDocument::from_source(&format!(
                "Message {key} — {body}{continuation}"
            )),
            groups: OnceCell::new(),
        }
    }
}

struct Find {
    origin: ReadingPosition<usize>,
    return_focus: Option<FocusHandle>,
    text: SharedString,
    query: Query,
    hits: Vec<usize>,
    active: Option<usize>,
}

impl Find {
    fn index_row(&mut self, index: usize, row: &Row, options: &MarkdownOptions) {
        if self.query.is_empty() {
            return;
        }
        let groups = row.groups.get_or_init(|| {
            let mut groups = Vec::new();
            row.document.visit_display_text(options, |text| {
                groups.push(GroupMatcher::new(text.to_owned()));
            });
            groups
        });
        for group in groups {
            self.hits
                .extend(group.find(&self.query).into_iter().map(|_| index));
        }
    }
}

struct Example {
    rows: Rc<RefCell<Vec<Row>>>,
    controller: FollowController,
    options: MarkdownOptions,
    field: Entity<TextField>,
    find: Option<Find>,
    _field_events: Subscription,
}

impl Example {
    fn new(controller: FollowController, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rows = (0..controller.list().item_count())
            .map(|key| Row::new(key, 40.0))
            .collect();
        let field = cx.new(|cx| {
            TextField::new(window, cx)
                .placeholder("Find in messages")
                .accessible_label("Find in messages")
        });
        let events = cx.subscribe_in(&field, window, |this, _, event, window, cx| match event {
            TextFieldEvent::Changed(text) => this.find_text(text, window, cx),
            TextFieldEvent::Submitted(_) => this.step_match(true, window, cx),
            TextFieldEvent::Cancelled => this.close_find(window, cx),
            _ => {}
        });
        Self {
            rows: Rc::new(RefCell::new(rows)),
            controller,
            options: MarkdownOptions::default(),
            field,
            find: None,
            _field_events: events,
        }
    }

    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            self.find = Some(Find {
                origin: self
                    .controller
                    .reading_position(|index| self.rows.borrow().get(index).map(|row| row.key)),
                return_focus: window.focused(cx),
                text: "".into(),
                query: Query::new("", false, false),
                hits: Vec::new(),
                active: None,
            });
            self.field
                .update(cx, |field, cx| field.set_value("", window, cx));
        }
        self.field.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(find) = self.find.take() {
            self.controller.restore_reading_position(
                find.origin,
                |key| self.rows.borrow().iter().position(|row| row.key == key),
                window,
            );
            if let Some(focus) = find.return_focus {
                focus.focus(window, cx);
            } else {
                window.blur(cx);
            }
            cx.notify();
        }
    }

    fn find_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        find.text = text.to_owned().into();
        find.query = Query::new(text, false, false);
        find.hits.clear();
        find.active = None;
        if !find.query.is_empty() {
            for (index, row) in self.rows.borrow().iter().enumerate() {
                find.index_row(index, row, &self.options);
            }
        }
        self.step_match(true, window, cx);
        cx.notify();
    }

    fn step_match(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        let count = find.hits.len();
        if count == 0 {
            return;
        }
        let index = match (forward, find.active) {
            (true, Some(index)) => (index + 1) % count,
            (true, None) => 0,
            (false, Some(index)) => index.checked_sub(1).unwrap_or(count - 1),
            (false, None) => count - 1,
        };
        find.active = Some(index);
        self.controller.scroll_to_row(find.hits[index], window, cx);
        cx.notify();
    }

    fn append(&mut self, height: f32, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.controller.list().item_count();
        let row = Row::new(index, height);
        if let Some(find) = &mut self.find {
            find.index_row(index, &row, &self.options);
        }
        self.rows.borrow_mut().push(row);
        self.controller.commit(
            Commit::Splice {
                old_range: index..index,
                new_count: 1,
            },
            window,
            cx,
        );
        cx.notify();
    }

    fn token(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.controller.list().item_count() - 1;
        {
            let mut rows = self.rows.borrow_mut();
            let row = &mut rows[index];
            row.height += 6.0;
            row.document.append(" ·");
            row.groups = OnceCell::new();
            if let Some(find) = &mut self.find {
                find.hits
                    .truncate(find.hits.partition_point(|&hit| hit < index));
                find.index_row(index, row, &self.options);
                find.active = find.active.filter(|&active| active < find.hits.len());
            }
        }
        self.controller
            .commit(Commit::ReplaceInPlace(index..index + 1), window, cx);
        cx.notify();
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows.clone();
        let options = self.options.clone();
        let controller = self.controller.clone();
        let mut toolbar = div().flex().gap_2().items_center().h(px(32.0)).child(
            Button::new("open-find")
                .label("Find")
                .on_click(cx.listener(|this, _, window, cx| this.open_find(window, cx))),
        );
        if let Some(find) = &self.find {
            let count = find.hits.len();
            let counter = match (count, find.active) {
                (0, _) if find.query.is_empty() => String::new(),
                (0, _) => "No matches".to_owned(),
                (count, Some(index)) => format!("{} of {count}", index + 1),
                (count, None) => format!("{count} matches"),
            };
            toolbar = toolbar
                .child(div().flex_1().min_w_0().child(self.field.clone()))
                .child(div().child(counter))
                .child(
                    Button::new("previous-hit")
                        .label("Previous")
                        .disabled(count == 0)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.step_match(false, window, cx)),
                        ),
                )
                .child(
                    Button::new("next-hit")
                        .label("Next")
                        .disabled(count == 0)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.step_match(true, window, cx)),
                        ),
                )
                .child(
                    Button::new("close-find")
                        .label("Close")
                        .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
                );
        }
        let query = self.find.as_ref().map(|find| {
            let active = find.active.map(|index| {
                let row = find.hits[index];
                (row, index - find.hits.partition_point(|&hit| hit < row))
            });
            (find.text.clone(), active)
        });
        text_root(
            div()
                .size_full()
                .bg(rgb(0x101216))
                .text_color(rgb(0xf0f1f3))
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(toolbar)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape"
                        && this.find.is_some()
                        && !this.field.focus_handle(cx).is_focused(window)
                    {
                        this.close_find(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .bg(rgb(0x181a1f))
                        .child(
                            list(controller.list().clone(), move |index, _, _| {
                                let rows = rows.borrow();
                                let row = &rows[index];
                                let markdown =
                                    Markdown::document(("message", row.key), row.document.clone())
                                        .options(options.clone());
                                let body = div()
                                    .min_h(px(row.height))
                                    .w_full()
                                    .px_2()
                                    .bg(rgb(if index % 2 == 0 { 0x252a33 } else { 0x2d333d }))
                                    .child(markdown);
                                if let Some((query, active)) = &query
                                    && !query.is_empty()
                                {
                                    let local_active =
                                        active.filter(|(row, _)| *row == index).map(|(_, hit)| hit);
                                    let spec = HighlightSpec::new(query.as_str())
                                        .with_active_index(local_active);
                                    return highlight(
                                        ("find-message", row.key),
                                        HighlightDeclaration::from_spec(spec),
                                        body,
                                    )
                                    .into_any_element();
                                }
                                body.into_any_element()
                            })
                            .size_full(),
                        )
                        .children(controller.show_jump_button().then(|| {
                            div().absolute().right_2().bottom_2().child(
                                Button::new("jump").label("Jump to latest").on_click(
                                    move |_, window, cx| controller.jump_to_bottom(window, cx),
                                ),
                            )
                        })),
                ),
        )
    }
}

struct Script {
    window: WindowHandle<Example>,
    controller: FollowController,
    list: ListState,
}

impl Script {
    async fn sleep(&self, cx: &AsyncApp, ms: u64) {
        cx.background_executor()
            .timer(Duration::from_millis(ms))
            .await;
    }

    async fn append(&self, cx: &mut AsyncApp, height: f32) {
        self.window
            .update(cx, |view, window, cx| view.append(height, window, cx))
            .ok();
        self.sleep(cx, 30).await;
    }

    async fn token(&self, cx: &mut AsyncApp) {
        self.window
            .update(cx, |view, window, cx| view.token(window, cx))
            .ok();
        self.sleep(cx, 30).await;
    }

    fn find(&self, cx: &mut AsyncApp) {
        self.window
            .update(cx, |view, window, cx| {
                view.open_find(window, cx);
                // Use the field's Paste path without needing a Wayland clipboard serial.
                view.field.update(cx, |field, cx| {
                    field.paste_item(&ClipboardItem::new_string("café".into()), window, cx);
                });
            })
            .expect("find opens");
    }

    fn escape(&self, cx: &mut AsyncApp) {
        cx.update_window(self.window.into(), |_, window, cx| {
            window.dispatch_keystroke(Keystroke::parse("escape").expect("Escape key"), cx);
        })
        .expect("window");
    }

    async fn wheel(&self, cx: &mut AsyncApp, dy: f32) {
        cx.update_window(self.window.into(), |_, window, cx| {
            window.dispatch_event(
                PlatformInput::ScrollWheel(ScrollWheelEvent {
                    position: point(px(200.0), px(150.0)),
                    delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
                    ..Default::default()
                }),
                cx,
            );
        })
        .ok();
        self.sleep(cx, 80).await;
    }

    fn top_of(&self, row: usize) -> f32 {
        self.list
            .bounds_for_item(row)
            .map_or(f32::NAN, |bounds| f32::from(bounds.top()))
    }
}

fn main() {
    let script = std::env::var_os("STREAMING_SCRIPT").is_some_and(|value| value == "1");
    application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(500.0), px(400.0)), cx);
        let list = ListState::new(20, ListAlignment::Top, px(100.0));
        let controller = FollowController::attach(list.clone());
        controller.set_tail_streaming(true);
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                {
                    let controller = controller.clone();
                    move |window, cx| cx.new(|cx| Example::new(controller, window, cx))
                },
            )
            .expect("open the window");
        cx.activate(true);
        let driver = Script {
            window,
            controller,
            list,
        };
        cx.spawn(async move |cx| {
            driver.sleep(cx, 800).await;
            if !script {
                loop {
                    for _ in 0..12 {
                        driver.token(cx).await;
                    }
                    driver.append(cx, 60.0).await;
                }
            }
            let mut failures = Vec::new();
            let mut check = |name: &str, ok: bool| {
                println!("{}: {name}", if ok { "ok" } else { "FAILED" });
                if !ok {
                    failures.push(name.to_owned());
                }
            };
            for _ in 0..30 {
                driver.token(cx).await;
            }
            check(
                "pinned while streaming stays at the end",
                driver.controller.is_pinned() && driver.controller.distance_from_bottom() <= 2.0,
            );
            driver.wheel(cx, 30.0).await;
            check(
                "an upward wheel notch detaches",
                !driver.controller.is_pinned(),
            );
            let anchor = driver.list.logical_scroll_top().item_ix;
            let before = driver.top_of(anchor);
            driver.append(cx, 400.0).await;
            driver.append(cx, 400.0).await;
            for _ in 0..10 {
                driver.token(cx).await;
            }
            driver.sleep(cx, 200).await;
            let after = driver.top_of(anchor);
            check(
                "tall media below does not move the detached anchor by more than 1 px",
                (after - before).abs() <= 1.0,
            );
            driver.wheel(cx, 120.0).await;
            let far = driver.controller.distance_from_bottom();
            driver.wheel(cx, -(far - 60.0)).await;
            check(
                "scrolling to within 70 px moving toward the bottom re-pins",
                driver.controller.is_pinned(),
            );
            driver.sleep(cx, 1500).await;
            driver.wheel(cx, 30.0).await;
            driver.wheel(cx, 20.0).await;
            check(
                "a wheel-up notch inside 70 px does not re-pin",
                !driver.controller.is_pinned(),
            );
            // Exercise the same finder that the interactive toolbar and field drive.
            let origin = driver.list.logical_scroll_top();
            let before_find = driver.top_of(origin.item_ix);
            driver.find(cx);
            driver.sleep(cx, 550).await;
            check(
                "find reveals an offscreen match in the existing list",
                driver.list.logical_scroll_top().item_ix == 0,
            );
            let count = window
                .read_with(cx, |view, _| {
                    view.find.as_ref().expect("finder state").hits.len()
                })
                .expect("find remains open");
            for _ in 0..3 {
                driver.append(cx, 60.0).await;
            }
            let new_count = window
                .read_with(cx, |view, _| {
                    view.find.as_ref().expect("finder state").hits.len()
                })
                .expect("find remains open");
            check(
                "new matching rows are counted while browsing",
                new_count == count + 1,
            );
            driver.escape(cx);
            driver.sleep(cx, 50).await;
            check(
                "closing find restores the detached reader after an append",
                !driver.controller.is_pinned()
                    && (driver.top_of(origin.item_ix) - before_find).abs() <= 1.0,
            );
            window
                .update(cx, |view, window, cx| {
                    cx.set_reduce_motion(true);
                    view.controller.jump_to_bottom(window, cx);
                })
                .expect("jump to latest");
            driver.find(cx);
            driver.append(cx, 60.0).await;
            driver.escape(cx);
            driver.append(cx, 60.0).await;
            check(
                "closing find resumes live following at the new tail",
                driver.controller.is_pinned() && driver.controller.distance_from_bottom() <= 2.0,
            );
            std::process::exit(if failures.is_empty() { 0 } else { 1 });
        })
        .detach();
    });
}
