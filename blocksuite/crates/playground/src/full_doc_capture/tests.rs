use ui::AppContext;

use crate::{
    PlaygroundMode, PlaygroundOptions, PlaygroundView,
    tests::{Session, open},
};

use super::{CaptureError, PaperSize, render::capture_dimensions};

fn capture(session: &Session) -> Result<super::DocumentCapture, CaptureError> {
    session.app.update(|cx| {
        let editor = session.window.entity(cx).unwrap();
        cx.update_window(session.window.into(), |_, window, cx| {
            PlaygroundView::capture_full_document_rgba(&editor, window, cx)
        })
        .unwrap()
    })
}

#[test]
fn full_page_capture_renders_text_across_bands_and_preserves_scroll() {
    let session = open(960, 300, PlaygroundOptions::default());
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                view.select_document_range(
                    crate::editor_session::DocumentSelection::caret(
                        crate::editor_session::DocPoint::new("showcase-intro", 4),
                    ),
                    window,
                    cx,
                );
                view.scroll_y = 125.0;
            })
            .unwrap();
    });
    let before = session.view(|view, _| (view.scroll_offset(), view.editor.selection.clone()));
    let capture = capture(&session).unwrap();
    let image = capture.rgba();
    assert!(image.height() > 600 && image.width() == 960);
    let bg = *image.get_pixel(0, 0);
    let has_ink = |from, to| {
        (from..to).any(|y| (50..image.width() - 50).any(|x| *image.get_pixel(x, y) != bg))
    };
    assert!(has_ink(0, 250));
    assert!(has_ink(image.height() / 2, image.height()));
    let row_bytes = image.width() as usize * 4;
    let second_band = 512 * row_bytes;
    assert_ne!(
        &image.as_raw()[..64 * row_bytes],
        &image.as_raw()[second_band..second_band + 64 * row_bytes],
    );
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, _| {
                assert!(view.editor_input_is_focused(window));
                assert_eq!(view.scroll_offset(), before.0);
                assert_eq!(view.editor.selection, before.1);
            })
            .unwrap();
    });
    for paper in [PaperSize::A4, PaperSize::Letter] {
        let bands = capture.page_bands(paper).collect::<Vec<_>>();
        assert_eq!(
            bands.iter().map(|(rows, _)| rows).sum::<u32>(),
            image.height()
        );
        assert_eq!(
            bands.iter().map(|(_, bytes)| bytes.len()).sum::<usize>(),
            image.as_raw().len(),
        );
    }
    assert_eq!(&capture.encode_png().unwrap()[..8], b"\x89PNG\r\n\x1a\n");
}

#[test]
fn full_edgeless_capture_renders_beyond_viewport_without_moving_camera() {
    let session = open(
        320,
        240,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    );
    session.view(|view, cx| view.set_edgeless_camera(5000.0, 5000.0, 1.75, cx));
    let before = session.view(|view, _| view.edgeless.camera);
    let capture = capture(&session).unwrap();
    let image = capture.rgba();
    assert!(image.width() > 320 && image.height() > 240);
    let bg = *image.get_pixel(0, 0);
    assert!(
        image
            .enumerate_pixels()
            .any(|(x, y, pixel)| x > 1024 && y > 512 && *pixel != bg)
    );
    let after = session.view(|view, _| view.edgeless.camera);
    assert_eq!(
        (after.pan_x, after.pan_y, after.zoom),
        (before.pan_x, before.pan_y, before.zoom)
    );
}

#[test]
fn capture_limit_checks_rounded_area_before_allocation() {
    assert_eq!(
        capture_dimensions(8_000.0, 8_000.0).unwrap(),
        (8_000, 8_000)
    );
    for (width, height) in [(8_000.0, 8_000.5), (f32::INFINITY, 1.0), (0.0, 1.0)] {
        assert!(matches!(
            capture_dimensions(width, height),
            Err(CaptureError::CaptureLimitExceeded)
        ));
    }
}

#[test]
fn full_edgeless_capture_rejects_oversized_bounds_before_opening_a_window() {
    let session = open(
        320,
        240,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    );
    session.view(|view, _| {
        view.page_mut()
            .unwrap()
            .set_block_prop(
                "showcase-frame",
                "prop:xywh",
                y_octo::SessionValue::Any(y_octo::Any::String("[0,0,9000,9000]".into())),
                1_000,
            )
            .unwrap();
        view.refresh_document();
    });
    assert!(matches!(
        capture(&session),
        Err(CaptureError::CaptureLimitExceeded)
    ));
}

#[test]
fn full_edgeless_capture_rejects_a_live_pointer_drag_until_release() {
    use blocksuite_playground_doc::schema::SurfaceElementSpec;
    use ui::{
        Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point,
        px,
    };

    let session = open(
        1280,
        800,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    );
    session.view(|view, cx| {
        view.page_mut()
            .unwrap()
            .add_surface_element(
                "showcase-surface",
                "capture-drag",
                "aZ",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[900,-190,150,90]".into(),
                    seed: 71,
                    filled: true,
                    text: None,
                },
                800,
            )
            .unwrap();
        view.refresh_document();
        view.set_edgeless_camera(0.0, -260.0, 1.0, cx);
        view.scroll_y = 84.0;
    });
    session.frame();
    let start = point(px(975.0), px(115.0 + crate::TOPBAR_HEIGHT));
    let end = start + point(px(98.0), px(45.0));
    let dispatch = |event| {
        session.app.update(|cx| {
            cx.update_window(session.window.into(), |_, window, cx| {
                window.dispatch_event(event, cx);
            })
            .unwrap();
        });
    };
    dispatch(PlatformInput::MouseDown(MouseDownEvent {
        position: start,
        button: MouseButton::Left,
        click_count: 1,
        modifiers: Modifiers::default(),
        first_mouse: false,
    }));
    dispatch(PlatformInput::MouseMove(MouseMoveEvent {
        position: end,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    }));
    session.view(|view, cx| {
        assert!(!cx.has_active_drag());
        assert!(matches!(
            view.edgeless.authoring.gesture,
            Some(crate::edgeless::EdgelessGesture::DragSelection { start_world, current_world, .. })
                if start_world != current_world
        ));
    });
    assert!(matches!(
        capture(&session),
        Err(CaptureError::DragInProgress)
    ));

    dispatch(PlatformInput::MouseUp(MouseUpEvent {
        position: end,
        button: MouseButton::Left,
        click_count: 1,
        modifiers: Modifiers::default(),
    }));
    session.frame();
    let state = || {
        session.view(|view, _| {
            assert!(view.edgeless.authoring.gesture.is_none());
            let item = view
                .edgeless
                .authoring
                .painted_items
                .iter()
                .find(|item| item.id == "capture-drag")
                .unwrap();
            assert!(item.rect.x > 900.0 && item.rect.y > -190.0);
            let camera = view.edgeless.camera;
            (
                (camera.pan_x, camera.pan_y, camera.zoom),
                view.edgeless_selection().clone(),
                view.scroll_offset(),
            )
        })
    };
    let before = state();
    assert!(before.1.contains("capture-drag"));
    assert!(capture(&session).is_ok());
    assert_eq!(state(), before);
}

fn capture_png(session: &Session) -> Result<Vec<u8>, CaptureError> {
    session.app.update(|cx| {
        let editor = session.window.entity(cx).unwrap();
        cx.update_window(session.window.into(), |_, window, cx| {
            PlaygroundView::capture_full_document_png(&editor, window, cx)
        })
        .unwrap()
    })
}

fn assert_png_matches_rgba(
    app: &ui::ApplicationHandle,
    window: ui::WindowHandle<PlaygroundView>,
) -> (u32, u32) {
    let rgba = app.update(|cx| {
        let editor = window.entity(cx).unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            PlaygroundView::capture_full_document_rgba(&editor, window, cx)
        })
        .unwrap()
        .unwrap()
    });
    let png = app.update(|cx| {
        let editor = window.entity(cx).unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            PlaygroundView::capture_full_document_png(&editor, window, cx)
        })
        .unwrap()
        .unwrap()
    });
    let decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
        .unwrap()
        .into_rgba8();
    assert_eq!(decoded.dimensions(), rgba.rgba().dimensions());
    assert_eq!(decoded.as_raw(), rgba.rgba().as_raw());
    decoded.dimensions()
}

fn append_paragraphs(session: &Session, count: usize) {
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

    session.view(|view, _| {
        let page = view.page_mut().unwrap();
        for index in 0..count {
            page.add_block(
                &format!("stream-p-{index}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!(
                        "Paragraph {index}: streaming PNG band verification sample text."
                    ),
                },
                Some("showcase-note"),
                None,
                10_000 + index as u64,
            )
            .unwrap();
        }
        view.refresh_document();
    });
}

#[test]
fn streaming_png_matches_rgba_across_long_page_edgeless_and_dpi() {
    use std::{cell::RefCell, rc::Rc};
    use ui::{
        Application, Bounds, HeadlessPlatform, WindowBounds, WindowHandle, WindowOptions, point,
        px, size,
    };

    let long_page = open(640, 300, PlaygroundOptions::default());
    append_paragraphs(&long_page, 500);
    let (width, height) = assert_png_matches_rgba(&long_page.app, long_page.window);
    assert_eq!(width, 640);
    assert!(height > 10_000);
    assert_eq!(&capture_png(&long_page).unwrap()[..8], b"\x89PNG\r\n\x1a\n");

    let edgeless = open(
        320,
        240,
        PlaygroundOptions {
            mode: PlaygroundMode::Edgeless,
            ..Default::default()
        },
    );
    let (canvas_w, canvas_h) = assert_png_matches_rgba(&edgeless.app, edgeless.window);
    assert!(canvas_w > 1024 && canvas_h > 512);

    for scale_factor in [1.0_f32, 1.25, 1.5, 2.0] {
        let platform = HeadlessPlatform::new(640, 300, scale_factor);
        let handle_cell: Rc<RefCell<Option<WindowHandle<PlaygroundView>>>> =
            Rc::new(RefCell::new(None));
        let handle_out = handle_cell.clone();
        let app = Application::with_platform(platform).run_embedded(move |cx| {
            crate::theme::register_bundled_fonts(cx).unwrap();
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(640.0), px(300.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|cx| PlaygroundView::with_options(PlaygroundOptions::default(), cx))
                    },
                )
                .unwrap();
            *handle_out.borrow_mut() = Some(window);
        });
        let window = handle_cell.borrow_mut().take().unwrap();
        let (w, h) = assert_png_matches_rgba(&app, window);
        assert_eq!(w, 640);
        assert!(h > 600);
    }
}
