use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use crate::{
    Context, Empty, IntoElement, Pixels, Render, RequestFrameOptions, Size, TestAppContext, Window,
    WindowHandle, px, size,
};

const INTERVAL: Duration = Duration::from_millis(100);

type Frames = Rc<RefCell<Vec<(u32, Size<Pixels>)>>>;

struct Probe {
    value: u32,
    animate: bool,
    frames: Frames,
}

impl Render for Probe {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.frames
            .borrow_mut()
            .push((self.value, window.viewport_size()));
        if self.animate {
            window.request_animation_frame();
        }
        Empty
    }
}

fn open_probe(
    cx: &mut TestAppContext,
    cap: Option<Duration>,
    animate: bool,
) -> (WindowHandle<Probe>, Frames) {
    // Test mode draws automatically during effect flushing. Exercise the platform callback instead.
    cx.app.borrow_mut().mode = crate::app::GpuiMode::Production;
    let frames = Frames::default();
    let window = cx.add_window(|window, _| {
        if cap.is_some() {
            window.set_min_frame_interval(cap);
        }
        Probe {
            value: 0,
            animate,
            frames: frames.clone(),
        }
    });
    let native = cx.test_window(window.into());
    native.simulate_active_status_change(true);
    assert!(native.simulate_display_tick());
    frames.borrow_mut().clear();
    (window, frames)
}

fn advance(cx: &TestAppContext, duration: Duration) {
    let executor = cx.executor();
    executor.advance_clock(duration);
    while executor.tick() {}
}

#[vespertine::test]
fn animation_callbacks_and_notifications_coalesce_until_the_deadline(cx: &mut TestAppContext) {
    let (window, frames) = open_probe(cx, Some(INTERVAL), true);
    let native = cx.test_window(window.into());

    assert!(
        native.simulate_display_tick(),
        "the animation asks for a tick"
    );
    assert!(frames.borrow().is_empty(), "the early tick must not render");
    for value in [1, 2, 3] {
        window
            .update(cx, |probe, _, cx| {
                probe.value = value;
                cx.notify();
            })
            .unwrap();
    }
    advance(cx, INTERVAL - Duration::from_millis(1));
    assert!(
        !native.simulate_display_tick(),
        "notifications must not rearm the display before the deadline"
    );

    advance(cx, Duration::from_millis(1));
    assert!(
        native.simulate_display_tick(),
        "the deadline wakes deferred work"
    );
    {
        let frames = frames.borrow();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].0, 3);
    }

    assert!(
        native.simulate_display_tick(),
        "request_animation_frame rearms even without another notification"
    );
    assert_eq!(frames.borrow().len(), 1);
    advance(cx, INTERVAL);
    assert!(native.simulate_display_tick());
    assert_eq!(frames.borrow().len(), 2);
}

#[vespertine::test]
fn plain_invalidations_are_capped_per_window_and_disabling_releases_pending_work(
    cx: &mut TestAppContext,
) {
    let (capped, capped_frames) = open_probe(cx, Some(INTERVAL), false);
    let (uncapped, uncapped_frames) = open_probe(cx, None, false);
    let capped_native = cx.test_window(capped.into());
    let uncapped_native = cx.test_window(uncapped.into());

    for value in [1, 2] {
        for window in [capped, uncapped] {
            window
                .update(cx, |probe, _, cx| {
                    probe.value = value;
                    cx.notify();
                })
                .unwrap();
        }
        assert_eq!(capped_native.simulate_display_tick(), value == 1);
        assert!(uncapped_native.simulate_display_tick());
    }
    assert!(capped_frames.borrow().is_empty());
    assert_eq!(uncapped_frames.borrow().len(), 2);

    capped
        .update(cx, |_, window, _| window.set_min_frame_interval(None))
        .unwrap();
    assert!(capped_native.simulate_display_tick());
    assert_eq!(capped_frames.borrow()[0].0, 2);
    advance(cx, INTERVAL);
    assert!(
        !capped_native.simulate_display_tick(),
        "the cancelled wake must not tick an idle window"
    );
}

#[vespertine::test]
fn native_expose_resize_and_recovery_do_not_advance_a_waiting_animation(cx: &mut TestAppContext) {
    let (window, frames) = open_probe(cx, Some(INTERVAL), false);
    let mut native = cx.test_window(window.into());
    let callbacks = Rc::new(Cell::new(0));
    window
        .update(cx, |probe, window, cx| {
            probe.value = 1;
            cx.notify();
            let callbacks = callbacks.clone();
            window.on_next_frame(move |window, _| {
                callbacks.set(callbacks.get() + 1);
                window.refresh();
            });
        })
        .unwrap();
    assert!(native.simulate_display_tick());
    let presented = native.draw_count();

    native.simulate_frame_request(RequestFrameOptions {
        require_presentation: true,
        ..Default::default()
    });
    assert_eq!(
        native.draw_count(),
        presented + 1,
        "expose immediately presents the cached scene"
    );
    assert!(
        frames.borrow().is_empty(),
        "expose does not bypass the ordinary redraw cap"
    );

    let resized = size(px(333.), px(222.));
    native.simulate_resize(resized);
    assert!(
        native.simulate_display_tick(),
        "native resize must wake while capped"
    );
    assert_eq!(*frames.borrow(), [(1, resized)]);

    native.simulate_frame_request(RequestFrameOptions {
        force_render: true,
        ..Default::default()
    });
    assert_eq!(*frames.borrow(), [(1, resized), (1, resized)]);
    assert_eq!(native.draw_count(), presented + 3);
    assert_eq!(
        callbacks.get(),
        0,
        "OS work must not advance animation callbacks early"
    );

    advance(cx, INTERVAL);
    assert!(native.simulate_display_tick());
    assert_eq!(callbacks.get(), 1);
    assert_eq!(native.draw_count(), presented + 4);
    assert!(
        !native.simulate_display_tick(),
        "serving the remaining animation demand parks the window"
    );
}
