//! CMP-013 host flow: the handler, the background render, the stale-theme discard and the
//! per-frame source toggle, driven through real frames of the offscreen test host.

mod controls_support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use vespertine::{
    AppContext as _, Context, IntoElement, ListAlignment, ListOffset, ListState, ParentElement,
    Render, Styled, Window, div, list, px, size,
};
use vespertine_components::diagram::{
    DiagramHandler, DiagramHost, DiagramRenderer, DiagramView, Palette, View, row_key,
};
use vespertine_components::markdown_doc::{Markdown, MarkdownOptions, MediaOptions};
use vespertine_test_host::{HostOptions, TestHost};
use vespertine_theme::document::DocumentTheme;

const SOURCE: &str = "flowchart TD\n  A --> B\n";
const FRAME: &str = "row-1-mermaid-0";

/// A renderer that records the palette of every render and paints the node color.
struct Recording(Arc<Mutex<Vec<Palette>>>);

impl DiagramRenderer for Recording {
    fn render(&self, _source: &str, palette: &Palette) -> Result<String, String> {
        self.0.lock().unwrap().push(palette.clone());
        Ok(format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40" viewBox="0 0 80 40"><rect width="80" height="40" fill="{}"/></svg>"##,
            palette.node.to_hex()
        ))
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Shown {
    Source,
    Failed(String),
    Diagram { show_source: bool },
}

struct Scene {
    host: DiagramHost,
    handler: DiagramHandler,
    theme: DocumentTheme,
    /// Theme switched to right after the next request is made (simulates a theme change while
    /// the render is pending).
    switch_after_request: Option<DocumentTheme>,
    shown: Vec<Shown>,
    /// Renders completed when each diagram frame was shown.
    renders_at_diagram: Vec<usize>,
    renders: Arc<Mutex<Vec<Palette>>>,
    updates: Rc<RefCell<Vec<Vec<String>>>>,
}

struct Doc(Rc<RefCell<Scene>>);

impl Render for Doc {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut scene = self.0.borrow_mut();
        let theme = scene.theme.clone();
        scene.host.begin_pass(&theme, View::default(), window, cx);
        let handler = scene.handler.clone();
        let view = handler(SOURCE, FRAME, &theme, window, cx);
        if let Some(next) = scene.switch_after_request.take() {
            scene.theme = next.clone();
            scene.host.begin_pass(&next, View::default(), window, cx);
        }
        match view {
            DiagramView::Source => scene.shown.push(Shown::Source),
            DiagramView::Failed(reason) => scene.shown.push(Shown::Failed(reason.to_string())),
            DiagramView::Diagram {
                body, show_source, ..
            } => {
                scene.shown.push(Shown::Diagram { show_source });
                let renders = scene.renders.lock().unwrap().len();
                scene.renders_at_diagram.push(renders);
                return div().child(body).into_any_element();
            }
        }
        div().into_any_element()
    }
}

fn setup(
    renderer: Arc<dyn DiagramRenderer>,
    renders: Arc<Mutex<Vec<Palette>>>,
    switch_after_request: Option<DocumentTheme>,
) -> Option<(TestHost, Rc<RefCell<Scene>>)> {
    if !vespertine_test_host::is_available() {
        return None;
    }
    let host = DiagramHost::with_renderer(renderer);
    let updates = Rc::new(RefCell::new(Vec::new()));
    let sink = updates.clone();
    host.on_update(move |rows, _| sink.borrow_mut().push(rows.to_vec()));
    let scene = Rc::new(RefCell::new(Scene {
        handler: host.handler(),
        host,
        theme: DocumentTheme::dark(),
        switch_after_request,
        shown: Vec::new(),
        renders_at_diagram: Vec::new(),
        renders,
        updates,
    }));
    let shared = scene.clone();
    let test_host = TestHost::with_view(HostOptions::with_size(200.0, 100.0), move |_, cx| {
        cx.new(|_| Doc(shared))
    })
    .expect("host");
    Some((test_host, scene))
}

#[test]
fn a_render_never_blocks_painting_and_the_result_replaces_the_source_fence() {
    let palettes = Arc::new(Mutex::new(Vec::new()));
    let Some((mut host, scene)) = setup(
        Arc::new(Recording(palettes.clone())),
        palettes.clone(),
        None,
    ) else {
        return;
    };
    host.flush();
    let scene = scene.borrow();
    assert_eq!(
        scene.shown.first(),
        Some(&Shown::Source),
        "the first frame shows the source"
    );
    assert_eq!(
        scene.shown.last(),
        Some(&Shown::Diagram { show_source: false }),
        "the finished render is shown"
    );
    assert_eq!(
        palettes.lock().unwrap().len(),
        1,
        "one render for one source"
    );
    assert_eq!(
        scene.updates.borrow().first(),
        Some(&vec!["row-1".to_string()]),
        "the row that painted the source is remeasured"
    );
}

#[test]
fn switching_the_theme_while_a_render_is_pending_never_shows_the_old_palette() {
    let palettes = Arc::new(Mutex::new(Vec::new()));
    let Some((mut host, scene)) = setup(
        Arc::new(Recording(palettes.clone())),
        palettes.clone(),
        Some(DocumentTheme::light()),
    ) else {
        return;
    };
    host.flush();
    host.paint_frame();
    let scene = scene.borrow();
    assert_eq!(scene.shown.first(), Some(&Shown::Source));
    assert!(
        scene.renders_at_diagram.iter().all(|renders| *renders >= 2),
        "no diagram was shown before the render of the new theme finished: {:?} {:?}",
        scene.shown,
        scene.renders_at_diagram
    );
    let palettes = palettes.lock().unwrap();
    let dark = Palette::from_theme(&DocumentTheme::dark());
    let light = Palette::from_theme(&DocumentTheme::light());
    assert_eq!(
        palettes.len(),
        2,
        "the stale render ran and its result was dropped"
    );
    assert_eq!(palettes[0], dark);
    assert_eq!(palettes[1], light);
    // The displayed diagram is the one made under the light palette: the cache holds one entry
    // of the current style and the stale result never created an entry or a remeasure.
    assert_eq!(
        scene.updates.borrow().len(),
        1,
        "only the current-style render remeasures rows"
    );
    assert_eq!(
        scene.shown.last(),
        Some(&Shown::Diagram { show_source: false })
    );
}

#[test]
fn a_failed_render_shows_the_failed_view_with_its_reason() {
    struct Failing;
    impl DiagramRenderer for Failing {
        fn render(&self, _: &str, _: &Palette) -> Result<String, String> {
            Err("Parse error on line 2".to_string())
        }
    }
    let Some((mut host, scene)) = setup(Arc::new(Failing), Arc::default(), None) else {
        return;
    };
    host.flush();
    assert_eq!(
        scene.borrow().shown.last(),
        Some(&Shown::Failed("Parse error on line 2".to_string()))
    );
}

#[test]
fn keyboard_source_choice_survives_width_change_and_virtual_remount() {
    if !vespertine_test_host::is_available() {
        return;
    }

    const ROWS: [&str; 2] = ["first", "second"];
    const MARKDOWN: &str = "```mermaid\nflowchart TD\n  A --> B\n```\n";
    let rows = ListState::new(ROWS.len(), ListAlignment::Top, px(0.));
    rows.set_estimated_item_height(Some(px(80.)));
    rows.set_logical_item_count(Some(ROWS.len() as f64));
    let diagrams = DiagramHost::with_renderer(Arc::new(Recording(Arc::default())));
    let presentation = Rc::new([Cell::new(false), Cell::new(false)]);
    let state = presentation.clone();
    let updates = Rc::new(RefCell::new(Vec::new()));
    diagrams.on_update({
        let rows = rows.clone();
        let updates = updates.clone();
        move |keys, _| {
            updates.borrow_mut().extend_from_slice(keys);
            let start = rows.window_start();
            for key in keys {
                let ix = ROWS.iter().position(|&row| row == key.as_str()).unwrap();
                if (start..start + rows.mounted_item_count()).contains(&ix) {
                    rows.remeasure_items(ix - start..ix - start + 1);
                }
            }
        }
    });
    let choice = |frame: &str| ROWS.iter().position(|&row| row == row_key(frame)).unwrap();
    let handler = diagrams.handler_with_presentation(move |frame, _| state[choice(frame)].get(), {
        let presentation = presentation.clone();
        move |frame, _, _| {
            let choice = &presentation[choice(frame)];
            choice.set(!choice.get());
        }
    });
    let mut host = controls_support::host(340., 224., {
        let rows = rows.clone();
        move |window, cx| {
            let theme = DocumentTheme::dark();
            diagrams.begin_pass(
                &theme,
                View {
                    width: window.viewport_size().width.as_f32(),
                    scale: window.scale_factor(),
                },
                window,
                cx,
            );
            let handler = handler.clone();
            list(rows.clone(), move |ix, _, _| {
                let row = ROWS[ix];
                let options = MarkdownOptions {
                    row_key: Some(row.into()),
                    media: MediaOptions {
                        diagram: Some(handler.clone()),
                        ..Default::default()
                    },
                    ..Default::default()
                };
                Markdown::new(row, MARKDOWN)
                    .options(options)
                    .into_any_element()
            })
            .size_full()
            .into_any_element()
        }
    });
    host.flush();

    // Both rows use the same rendered media, but each has its own action and choice.
    host.simulate_keystrokes("tab", None).unwrap();
    let (first, buttons) = diagram_buttons(&mut host);
    assert_eq!(buttons.len(), 2);
    let second = buttons.iter().find(|(id, _)| *id != first).unwrap().0;
    assert!(buttons.iter().all(|(_, label)| label == "Show source"));
    updates.borrow_mut().clear();
    host.key_down("space", false, None).unwrap();
    host.key_up("space", None).unwrap();
    host.flush();
    let (focused, buttons) = diagram_buttons(&mut host);
    assert_eq!(focused, first, "changing presentation keeps focus");
    assert!(buttons.contains(&(first, "Show diagram".into())));
    assert!(buttons.contains(&(second, "Show source".into())));
    assert!(presentation[0].get() && !presentation[1].get());
    assert_eq!(&*updates.borrow(), &["first"]);
    assert!(
        host.painted_text()
            .iter()
            .any(|text| text.contains("A --> B"))
    );

    let window = host.window();
    host.app()
        .simulate_window_resize(window, size(px(240.), px(224.)))
        .unwrap();
    host.flush();
    assert_eq!(host.viewport().width, 240.);
    let (focused, buttons) = diagram_buttons(&mut host);
    assert_eq!(focused, first, "resizing keeps the same focused control");
    assert!(buttons.contains(&(first, "Show diagram".into())));
    assert!(
        host.painted_text()
            .iter()
            .any(|text| text.contains("A --> B"))
    );

    host.simulate_keystrokes("tab", None).unwrap();
    assert_eq!(diagram_buttons(&mut host).0, second);
    let mount = |host: &mut TestHost, start| {
        rows.slide_window(start, ROWS.len() - start);
        rows.scroll_to(ListOffset {
            item_ix: start,
            offset_in_item: px(0.),
        });
        host.invalidate();
        host.flush();
    };
    mount(&mut host, 1);
    assert_eq!(
        diagram_buttons(&mut host).1,
        [(second, "Show source".into())]
    );
    mount(&mut host, 0);
    host.simulate_keystrokes("tab", None).unwrap();
    let (focused, buttons) = diagram_buttons(&mut host);
    assert_eq!(focused, first, "the remounted row is back in tab order");
    assert!(buttons.contains(&(first, "Show diagram".into())));
    assert!(
        host.painted_text()
            .iter()
            .any(|text| text.contains("A --> B"))
    );
    host.key_down("enter", false, None).unwrap();
    host.key_up("enter", None).unwrap();
    host.flush();
    assert!(
        diagram_buttons(&mut host)
            .1
            .contains(&(first, "Show source".into()))
    );
    assert!(
        !host
            .painted_text()
            .iter()
            .any(|text| text.contains("A --> B"))
    );
}

fn diagram_buttons(host: &mut TestHost) -> (u64, Vec<(u64, String)>) {
    let tree = host.accessibility_tree().unwrap().expect("accessibility");
    let buttons = tree["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| {
            let label = entry[1]["properties"]["label"].as_str()?;
            (entry[1]["role"] == "button" && matches!(label, "Show source" | "Show diagram"))
                .then(|| (entry[0].as_u64().unwrap(), label.to_owned()))
        })
        .collect();
    (tree["focus"].as_u64().unwrap(), buttons)
}
