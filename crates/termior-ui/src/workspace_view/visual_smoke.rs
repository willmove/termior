//! Opt-in screenshots of real platform windows, using only an isolated test profile.
use super::*;

fn capture(window: &mut Window, cx: &mut App, dir: &Path, name: &str) {
    // Hidden windows may skip platform ticks. The terminal measures its
    // pane during layout and applies its grid size on the following frame.
    window.refresh();
    window.draw(cx).clear(cx);
    window.simulate_next_frame(cx);
    window.draw(cx).clear(cx);
    let path = dir.join(format!("{name}.png"));
    match window.render_to_image() {
        Ok(image) => {
            if let Err(err) = image.save(&path) {
                eprintln!("{name}: {err}")
            } else {
                println!("Captured {name}")
            }
        }
        Err(err) => eprintln!("Could not render {name}: {err}"),
    }
}

impl WorkspaceView {
    pub fn visual_smoke(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if std::env::var_os("TERMIOR_DATA_DIR").is_none()
            || !dir.is_dir()
            || self.model.root != dir.join("project")
        {
            eprintln!("Visual smoke requires an isolated profile and project");
            cx.quit();
            return;
        }
        let main = window.window_handle();
        cx.spawn(async move |ws, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1350))
                .await;
            let _ = main.update(cx, |_, window, cx| {
                capture(window, cx, &dir, "start");
                let _ = ws.update(cx, |v, cx| {
                    v.quick_start = false;
                    v.model.composer_visible = false;
                    v.open_right(dir.join("project/demo.rs"), window, cx);
                    cx.notify();
                });
            });
            cx.background_executor()
                .timer(Duration::from_millis(1300))
                .await;
            let _ = main.update(cx, |_, window, cx| {
                capture(window, cx, &dir, "split");
                let _ = ws.update(cx, |v, cx| v.toggle_sidebar(cx));
                window.resize(size(px(650.), px(510.)));
                window.refresh();
            });
            cx.background_executor()
                .timer(Duration::from_millis(650))
                .await;
            let _ = main.update(cx, |_, window, cx| {
                window.draw(cx).clear(cx);
                window.simulate_next_frame(cx);
            });
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let _ = main.update(cx, |_, window, cx| capture(window, cx, &dir, "narrow"));
            if let Ok(Some(editor)) = ws.update(cx, |v, _| v.active_editor().cloned()) {
                const SAMPLES: usize = 1_000;
                let mut elapsed = Vec::with_capacity(SAMPLES);
                let initial = editor.read_with(cx, |v, _| v.revision());
                for _ in 0..SAMPLES {
                    cx.background_executor()
                        .timer(Duration::from_millis(20))
                        .await;
                    let _ = main.update(cx, |_, window, cx| {
                        let now = std::time::Instant::now();
                        if editor.update(cx, |v, cx| v.benchmark_input(window, cx)) {
                            window.draw(cx).clear(cx);
                            elapsed.push(now.elapsed());
                        }
                    });
                }
                let (end, intact) = editor.read_with(cx, |v, _| {
                    (v.revision(), v.text().starts_with(&"0".repeat(SAMPLES)))
                });
                let _ = main.update(cx, |_, window, cx| capture(window, cx, &dir, "edited"));
                if elapsed.len() == SAMPLES && intact {
                    elapsed.sort_unstable();
                    let ms = |percent: usize| {
                        elapsed[SAMPLES * percent / 100 - 1].as_secs_f64() * 1000.
                    };
                    println!(
                        "TERMIOR_EDITOR_5MIB_DRAW_P95_MS={:.3} rev={initial}..{end} samples={SAMPLES} p50_ms={:.3} p99_ms={:.3}",
                        ms(95), ms(50), ms(99),
                    );
                } else {
                    eprintln!("Missing editor input or incomplete draw sample");
                }
            }
            let _ = main.update(cx, |_, window, cx| {
                let _ = ws.update(cx, |v, cx| v.open_palette(false, window, cx));
                capture(window, cx, &dir, "palette");
                let base = window.scale_factor();
                for factor in [1., 1.25, 1.5, 1.75, 2.] {
                    window.set_scale_factor(factor);
                    window.draw(cx).clear(cx);
                }
                window.set_scale_factor(base);
                let _ = ws.update(cx, |v, cx| {
                    let before = v.model.tabs.len();
                    v.open_palette(true, window, cx);
                    v.smoke_select("Review", window, cx);
                    v.open_palette(false, window, cx);
                    v.smoke_select("Review", window, cx);
                    if v.model.layouts.contains_key("Review")
                        && v.model.tabs.len() == before + 1
                        && v.model.active_tab().is_some_and(|t| t.layout.panes().len() == 2)
                        && v.active_editor().is_some_and(|e| e.read(cx).is_dirty())
                    {
                        println!("TERMIOR_LAYOUT_REOPEN_OK");
                    }
                    v.open_editor(dir.join("project/sample.png"), window, cx);
                });
            });
            cx.background_executor().timer(Duration::from_millis(650)).await;
            let _ = main.update(cx, |_, window, cx| capture(window, cx, &dir, "image"));
            let cycles = std::env::var("TERMIOR_VISUAL_CYCLES").ok()
                .and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
            for i in 0..cycles {
                if i % 10 == 0 {
                    cx.background_executor().timer(Duration::from_millis(10)).await;
                }
                if main.update(cx, |_, window, cx| {
                    let _ = ws.update(cx, |v, cx| v.perform_key_action(KeyAction::CycleTabs, window, cx));
                    window.draw(cx).clear(cx);
                }).is_err() {
                    cx.update(|cx| cx.quit());
                    return;
                }
            }
            println!("TERMIOR_TAB_CYCLES={cycles}");
            let Ok(settings) = ws.update(cx, |v, cx| v.open_settings_window(cx)) else {
                cx.update(|cx| cx.quit());
                return;
            };
            if let Some((handle, view)) = settings.ready().await {
                for page in ["settings", "terminal", "models", "about"] {
                    cx.background_executor()
                        .timer(Duration::from_millis(700))
                        .await;
                    let _ = handle.update(cx, |_, window, cx| {
                        capture(window, cx, &dir, page);
                        let _ = match page {
                            "settings" => view.update(cx, |v, cx| v.show_terminal(cx)),
                            "terminal" => view.update(cx, |v, cx| v.show_models(cx)),
                            "models" => view.update(cx, |v, cx| v.show_about(cx)),
                            _ => {
                                window.remove_window();
                                Ok(())
                            }
                        };
                    });
                }
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    }
}
