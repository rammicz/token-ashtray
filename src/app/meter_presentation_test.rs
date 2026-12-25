// Decorative black passes share the one foreground galley and never create
// another semantic value. Keep their glyph coverage separate in shape checks.
fn is_value_outline(text: &egui::epaint::TextShape) -> bool {
    text.override_text_color == Some(egui::Color32::BLACK)
        && text.galley.job.text.ends_with('%')
        && text
            .galley
            .job
            .sections
            .iter()
            .all(|s| s.format.color == egui::Color32::WHITE)
}
struct QuotaClockGuard(Option<OffsetDateTime>);
impl Drop for QuotaClockGuard {
    fn drop(&mut self) {
        QUOTA_TEST_NOW.with(|clock| clock.set(self.0));
    }
}
fn frozen_quota_clock() -> QuotaClockGuard {
    QuotaClockGuard(QUOTA_TEST_NOW.with(|clock| {
        clock.replace(Some(
            OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap(),
        ))
    }))
}
fn presentation_cards() -> Vec<ProviderCard> {
    serde_json::from_str(include_str!("../../tests/fixtures/meter-presentation.json")).unwrap()
}
fn contrast_ratio(a: egui::Color32, b: egui::Color32) -> f32 {
    let luminance = |c: egui::Color32| {
        let linear = |v: u8| {
            let s = v as f32 / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(c.r()) + 0.7152 * linear(c.g()) + 0.0722 * linear(c.b())
    };
    let a = luminance(a);
    let b = luminance(b);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}
#[test]
fn meter_overlay_has_one_centered_value_and_contrast_through_the_fill_boundary() {
    let _clock = frozen_quota_clock();
    for theme in [ThemePreference::Light, ThemePreference::Dark] {
        for used in [0.0, 0.4, 23.0, 49.0, 50.0, 51.0, 100.0] {
            let ctx = Context::default();
            configure_visuals(&ctx);
            theme::Appearance::default().apply(&ctx, theme);
            ctx.enable_accesskit();
            let mut meter = card(used).meters.remove(0);
            meter.resets_at =
                Some(quota_now() + time::Duration::days(6) + time::Duration::hours(23));
            let output = ctx.run(accessibility_input(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let layout = quota_row_layout(ui, &meter, Status::Live, 320.0);
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(20.0, 20.0),
                        egui::vec2(320.0, layout.height()),
                    );
                    draw_quota_meter(
                        ui,
                        &meter,
                        Status::Live,
                        "",
                        Id::new("presentation-meter"),
                        rect,
                        QuotaDisplayMode::Used,
                    );
                });
            });
            let all = shapes(&output);
            let palette = palette(&ctx);
            let tracks: Vec<_> = all
                .iter()
                .filter_map(|s| match s {
                    egui::Shape::Rect(r)
                        if r.fill == palette.outline && r.rect.height() == QUOTA_TRACK_HEIGHT =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(tracks.len(), 1);
            let track = tracks[0];
            let expected = QuotaDisplayMode::Used.percent_label(used);
            let numeric_foreground: Vec<_> = all
                .iter()
                .filter_map(|s| match s {
                    egui::Shape::Text(t)
                        if !is_value_outline(t)
                            && (t.galley.job.text == "0" || t.galley.job.text.ends_with('%')) =>
                    {
                        Some(t.galley.job.text.as_str())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(
                numeric_foreground,
                vec![expected.as_str()],
                "no fixed 0/100% references in any position"
            );
            let values: Vec<_> = all
                .iter()
                .filter_map(|s| match s {
                    egui::Shape::Text(t)
                        if t.galley.job.text == expected && !is_value_outline(t) =>
                    {
                        Some(t)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(
                values.len(),
                1,
                "one foreground percentage, separate from its glyph outline"
            );
            let value = values[0];
            assert!(((value.pos + value.galley.size() / 2.0) - track.center()).length() < 0.01);
            assert!(
                !all.iter()
                    .any(|s| matches!(s, egui::Shape::LineSegment { .. }))
            );
            assert!(!all.iter().any(|s|matches!(s,egui::Shape::Text(t) if t.pos.y>=track.bottom() && (t.galley.job.text=="0" || t.galley.job.text.ends_with('%')))));
            let outlines: Vec<_> = all
                .iter()
                .filter_map(|s| match s {
                    egui::Shape::Text(t) if is_value_outline(t) => Some(t),
                    _ => None,
                })
                .collect();
            assert_eq!(
                outlines.len(),
                8,
                "decorative glyph edge, not extra foreground values or an opaque badge"
            );
            assert!(
                outlines
                    .iter()
                    .all(|t| Arc::ptr_eq(&t.galley, &value.galley)
                        && (t.pos - value.pos).length() <= 1.01)
            );
            let primitives = ctx.tessellate(output.shapes.clone(), output.pixels_per_point);
            let black_vertices: Vec<_> = primitives
                .iter()
                .filter_map(|p| match &p.primitive {
                    egui::epaint::Primitive::Mesh(mesh) => Some(mesh),
                    _ => None,
                })
                .flat_map(|m| m.vertices.iter())
                .filter(|v| v.color == egui::Color32::BLACK)
                .collect();
            assert!(!black_vertices.is_empty());
            assert!(
                black_vertices.iter().all(|v| track.contains(v.pos)),
                "tessellated outline stays inside the track, including fractional values"
            );
            assert!(
                black_vertices
                    .iter()
                    .all(|v| (0.0..=1.0).contains(&v.uv.x) && (0.0..=1.0).contains(&v.uv.y)),
                "outline glyphs must sample normalized atlas coordinates in actual tessellated output"
            );
            assert!(
                value
                    .galley
                    .job
                    .sections
                    .iter()
                    .all(|s| s.format.color == egui::Color32::WHITE)
            );
            for background in [
                palette.outline,
                meter_color(
                    100.0 - used,
                    Status::Live,
                    0,
                    theme == ThemePreference::Dark,
                ),
            ] {
                assert!(
                    contrast_ratio(egui::Color32::WHITE, background)
                        .max(contrast_ratio(egui::Color32::BLACK, background))
                        >= 4.5,
                    "white ink or its black edge remains legible on both regions"
                );
            }
            if (49.0..=51.0).contains(&used) {
                let edge = track.left() + track.width() * used / 100.0;
                assert!(
                    (value.pos.x..=value.pos.x + value.galley.size().x).contains(&edge),
                    "fill boundary actually crosses the number in this fixture"
                );
            }
            let nodes = accessibility_nodes(&output);
            let gauges: Vec<_> = nodes
                .iter()
                .filter(|(_, n)| accessibility_text(n).starts_with("Weekly:"))
                .collect();
            assert_eq!(gauges.len(), 1);
            assert_eq!(gauges[0].1.numeric_value(), Some(f64::from(used)));
            if used == 100.0 {
                assert_eq!(text(&output).lines().filter(|s| *s == "100%").count(), 1);
                assert!(!text(&output).contains("Allowance exhausted"));
                assert!(accessibility_text(gauges[0].1).contains("Allowance exhausted"));
            }
        }
    }
}
#[test]
fn frozen_countdown_shares_title_row_and_missing_reset_reserves_nothing() {
    let _clock = frozen_quota_clock();
    for width in [160.0, 320.0] {
        for missing in [false, true] {
            let ctx = Context::default();
            configure_visuals(&ctx);
            ctx.enable_accesskit();
            let mut meter = card(25.0).meters.remove(0);
            meter.label = if width < 200.0 {
                "ResearchModelIdentifierWithoutWordBreaks custom rolling allowance".into()
            } else {
                "Weekly".into()
            };
            meter.resets_at = (!missing)
                .then(|| quota_now() + time::Duration::days(6) + time::Duration::hours(23));
            let height = std::cell::Cell::new(0.0);
            let output = ctx.run(accessibility_input(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let layout = quota_row_layout(ui, &meter, Status::Live, width);
                    height.set(layout.height());
                    if missing {
                        assert!(layout.countdown.job.text.is_empty());
                        assert_eq!(
                            height.get(),
                            layout.label.size().y + 4.0 + QUOTA_TRACK_HEIGHT
                        );
                    }
                    draw_quota_meter(
                        ui,
                        &meter,
                        Status::Live,
                        "https://example.invalid/usage",
                        Id::new("countdown-meter"),
                        egui::Rect::from_min_size(
                            egui::pos2(20.0, 20.0),
                            egui::vec2(width, height.get()),
                        ),
                        QuotaDisplayMode::Remaining,
                    );
                });
            });
            let visible = text(&output);
            assert!(!visible.contains("Resets in") && !visible.contains("Reset unavailable"));
            let all = shapes(&output);
            let title = all
                .iter()
                .find_map(|s| match s {
                    egui::Shape::Text(t) if t.galley.job.text == meter.label => Some(t),
                    _ => None,
                })
                .unwrap();
            let actual: String = title
                .galley
                .rows
                .iter()
                .flat_map(|r| r.glyphs.iter())
                .map(|g| g.chr)
                .filter(|c| !c.is_whitespace())
                .collect();
            assert_eq!(
                actual,
                meter
                    .label
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect::<String>()
            );
            if !missing {
                let countdown = all
                    .iter()
                    .find_map(|s| match s {
                        egui::Shape::Text(t) if t.galley.job.text == "6d 23h" => Some(t),
                        _ => None,
                    })
                    .expect("duration only at frozen clock");
                assert!(
                    (countdown.pos.x + countdown.galley.size().x - (20.0 + width)).abs() < 0.01
                );
                assert!(countdown.pos.x > title.pos.x);
                if width == 320.0 {
                    assert!((countdown.pos.y - title.pos.y).abs() < 2.0);
                    assert_eq!(height.get(), 40.0);
                }
            }
            let nodes = accessibility_nodes(&output);
            let gauge = nodes
                .iter()
                .find(|(_, n)| accessibility_text(n).starts_with(&meter.label))
                .unwrap()
                .1;
            assert!(accessibility_text(gauge).contains(if missing {
                "Reset unavailable"
            } else {
                "Resets in 6d 23h"
            }));
        }
    }
}
#[test]
fn presentation_board_keep_status_freshness_attribution_and_modes() {
    let _clock = frozen_quota_clock();
    {
        for mode in [QuotaDisplayMode::Used, QuotaDisplayMode::Remaining] {
            let ctx = Context::default();
            configure_visuals(&ctx);
            ctx.enable_accesskit();
            let providers = presentation_cards();
            let output = ctx.run(accessibility_input(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    draw_board(
                        ui,
                        "Token Ashtray",
                        &providers,
                        &BoardPreferences {
                            quota_display_mode: mode,
                            ..Default::default()
                        },
                        false,
                        &mut false,
                        &mut false,
                    );
                });
            });
            let visible = text(&output);
            assert!(
                visible.contains("6d 23h")
                    && !visible.contains("Allowance exhausted")
                    && visible.contains("Last updated 7m ago")
                    && visible.contains("Stale cached quota")
                    && visible.contains("Foreground requests")
            );
            assert!(
                !visible.contains("Resets in")
                    && !visible.contains("quota used")
                    && !visible.contains("Quota Used")
                    && !visible.contains("Quota Remaining")
            );
            assert!(!visible.lines().any(|s| s == "Used" || s == "Remaining"));
            if mode == QuotaDisplayMode::Used {
                assert_eq!(
                    visible.lines().filter(|s| *s == "100%").count(),
                    1,
                    "fully used Claude has one value, with no duplicate endpoint reference"
                );
            }
            let nodes = accessibility_nodes(&output);
            let gauge = nodes
                .iter()
                .find(|(_, n)| accessibility_text(n).starts_with("Gemini · Weekly:"))
                .unwrap()
                .1;
            assert!(
                accessibility_text(gauge).contains(if mode == QuotaDisplayMode::Used {
                    "25% Used"
                } else {
                    "75% Remaining"
                })
            );
            assert!(accessibility_text(gauge).contains("Resets in 6d 23h"));
            assert!(nodes.iter().any(|(_, n)| {
                accessibility_text(n).contains("Foreground requests: 12% of the shared quota used")
            }));
        }
    }
}

#[test]
fn grok_credit_response_keeps_product_attribution_used_in_both_modes() {
    let adapter = token_ashtray::providers::all()
        .into_iter()
        .find(|provider| provider.descriptor().id == "grok")
        .unwrap();
    let payload =
        serde_json::from_str(include_str!("../../tests/fixtures/grok-products.json")).unwrap();
    let usage = adapter.parse(&payload).unwrap();
    let mut provider = adapter.descriptor().empty();
    provider.meters = usage.meters;
    provider.usage_breakdown = usage.usage_breakdown;
    provider.plan = usage.plan;
    provider.status = Status::Live;
    assert_eq!(provider.meters.len(), 1);
    for mode in [QuotaDisplayMode::Used, QuotaDisplayMode::Remaining] {
        for width in [1000.0, 360.0] {
            for theme in [ThemePreference::Light, ThemePreference::Dark] {
                let ctx = Context::default();
                configure_visuals(&ctx);
                ctx.enable_accesskit();
                theme::Appearance::default().apply(&ctx, theme);
                let mut input = accessibility_input();
                input.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 950.0),
                ));
                let preferences = BoardPreferences {
                    quota_display_mode: mode,
                    ..Default::default()
                };
                let output = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        draw_board(
                            ui,
                            "Token Ashtray",
                            &[provider.clone()],
                            &preferences,
                            false,
                            &mut false,
                            &mut false,
                        );
                    });
                });
                let nodes = accessibility_nodes(&output);
                let gauges: Vec<_> = nodes
                    .iter()
                    .filter(|(_, n)| accessibility_text(n).starts_with("Weekly shared credits:"))
                    .collect();
                assert_eq!(gauges.len(), 1);
                assert!(accessibility_text(gauges[0].1).contains(
                    if mode == QuotaDisplayMode::Used {
                        "72% Used"
                    } else {
                        "28% Remaining"
                    }
                ));
                for (name, value) in [("Grok Build", 70), ("Grok Chat", 1), ("Grok Imagine", 1)] {
                    assert!(nodes.iter().any(|(_, n)| accessibility_text(n) == format!(
                        "{name}: {value}% of the shared quota used. This is usage attribution, not a separate allowance."
                    )));
                }
                let visible = text(&output);
                assert!(!visible.contains("quota used"));
                assert_eq!(
                    visible.lines().filter(|line| *line == "used").count(),
                    if mode == QuotaDisplayMode::Used { 0 } else { 3 },
                    "products say used only where the allowance shows Remaining"
                );
                assert!(visible.contains("Grok Build") && visible.contains("Grok Chat"));
                assert!(!visible.lines().any(|line| line == "Used"));
                let bars: Vec<_> = shapes(&output)
                    .into_iter()
                    .filter_map(|shape| match shape {
                        egui::Shape::Rect(rect) if rect.rect.height() == COMPACT_TRACK_HEIGHT => Some(rect),
                        _ => None,
                    })
                    .collect();
                assert_eq!(bars.len(), 6);
                for (pair, fraction) in bars.chunks_exact(2).zip([0.70, 0.01, 0.01]) {
                    assert!((pair[1].rect.width() / pair[0].rect.width() - fraction).abs() < 0.001);
                }
            }
        }
    }
}
#[test]
fn meter_value_and_label_round_ties_on_the_used_share_in_both_modes() {
    for (mode, value, expected) in [
        (QuotaDisplayMode::Used, "51%", "51% Used"),
        (QuotaDisplayMode::Remaining, "49%", "49% Remaining"),
    ] {
        let ctx = Context::default();
        configure_visuals(&ctx);
        ctx.enable_accesskit();
        let meter = card(50.5).meters.remove(0);
        let output = ctx.run(accessibility_input(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let layout = quota_row_layout(ui, &meter, Status::Live, 320.0);
                let rect = egui::Rect::from_min_size(
                    egui::pos2(20.0, 20.0),
                    egui::vec2(320.0, layout.height()),
                );
                draw_quota_meter(
                    ui,
                    &meter,
                    Status::Live,
                    "",
                    Id::new("rounding-meter"),
                    rect,
                    mode,
                );
            });
        });
        let painted: Vec<_> = shapes(&output)
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Text(t) if !is_value_outline(t) && t.galley.job.text.ends_with('%') => {
                    Some(t.galley.job.text.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(painted, vec![value.to_owned()], "{mode:?}");
        let nodes = accessibility_nodes(&output);
        let gauge = nodes
            .iter()
            .find(|(_, n)| accessibility_text(n).starts_with("Weekly:"))
            .unwrap()
            .1;
        assert!(
            accessibility_text(gauge).contains(expected),
            "{mode:?}: {}",
            accessibility_text(gauge)
        );
    }
}
#[test]
fn standalone_tray_takes_the_reset_from_the_tightest_meter() {
    let _clock = frozen_quota_clock();
    let mut provider = card(10.0);
    provider.meters[0].resets_at = Some(quota_now() + time::Duration::days(6));
    provider.meters.push(Meter {
        label: "Daily".into(),
        used_percent: 80.0,
        resets_at: Some(quota_now() + time::Duration::hours(2)),
    });
    let snapshot = local_tray_snapshot(&[provider], &BoardPreferences::default());
    assert_eq!(snapshot.providers[0].used, Some(80.0));
    assert_eq!(snapshot.providers[0].reset.as_deref(), Some("2h 0m"));
}

#[test]
fn passed_and_imminent_resets_render_resets_soon_across_row_detail_accesskit_and_tray() {
    let _clock = frozen_quota_clock();
    for offset in [
        time::Duration::seconds(-5),
        time::Duration::ZERO,
        time::Duration::milliseconds(500),
    ] {
        let mut provider = card(25.0);
        provider.meters[0].resets_at = Some(quota_now() + offset);

        assert_eq!(
            quota_detail(&provider.meters[0], Status::Live),
            "Resets soon",
            "offset={offset:?}"
        );
        assert_eq!(
            quota_detail(&provider.meters[0], Status::Stale),
            "Resets soon · Stale cached quota",
            "offset={offset:?}"
        );

        let ctx = Context::default();
        configure_visuals(&ctx);
        ctx.enable_accesskit();
        let output = ctx.run(accessibility_input(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_board(
                    ui,
                    "Token Ashtray",
                    &[provider.clone()],
                    &BoardPreferences::default(),
                    false,
                    &mut false,
                    &mut false,
                );
            });
        });
        let visible = text(&output);
        assert!(
            visible.contains("Resets soon"),
            "meter row should show Resets soon (offset={offset:?}): {visible}"
        );
        assert!(
            !visible.contains("0s") && !visible.contains("Resets in"),
            "meter row must not show 0s or Resets in (offset={offset:?}): {visible}"
        );

        let nodes = accessibility_nodes(&output);
        let gauge = nodes
            .iter()
            .find(|(_, n)| accessibility_text(n).starts_with("Weekly:"))
            .expect("meter accessibility node")
            .1;
        let gauge_text = accessibility_text(gauge);
        assert!(
            gauge_text.contains("Resets soon"),
            "AccessKit gauge should contain Resets soon (offset={offset:?}): {gauge_text}"
        );
        assert!(
            !gauge_text.contains("Resets in 0s") && !gauge_text.contains("Resets in Resets soon"),
            "AccessKit gauge must not duplicate or show 0s (offset={offset:?}): {gauge_text}"
        );

        let tray = local_tray_snapshot(&[provider], &BoardPreferences::default()).description();
        assert!(
            tray.contains(" · resets soon"),
            "standalone tray tooltip should show ' · resets soon' (offset={offset:?}): {tray}"
        );
        assert!(
            !tray.contains("0s") && !tray.contains("resets in Resets soon"),
            "standalone tray tooltip must not show 0s or duplicate wording (offset={offset:?}): {tray}"
        );
    }
}

#[test]
fn used_view_never_shows_remaining_in_meter_label_or_accesskit_and_antigravity_fits_one_line() {
    let _clock = frozen_quota_clock();
    let ctx = Context::default();
    configure_visuals(&ctx);
    ctx.enable_accesskit();
    let legacy_cached = token_ashtray::model::Meter {
        label: "Gemini Models · Five Hour Limit Remaining".into(),
        used_percent: 1.0,
        resets_at: Some(quota_now() + time::Duration::hours(4) + time::Duration::minutes(58)),
    };
    let concise = token_ashtray::model::Meter {
        label: "Claude / GPT · 5h".into(),
        used_percent: 0.0,
        resets_at: Some(quota_now() + time::Duration::hours(4) + time::Duration::minutes(58)),
    };
    let mut concise_rows = 0;
    let output = ctx.run(accessibility_input(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let l1 = quota_row_layout(ui, &legacy_cached, Status::Live, 280.0);
            let r1 = egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(280.0, l1.height()),
            );
            draw_quota_meter(
                ui,
                &legacy_cached,
                Status::Live,
                "",
                Id::new("legacy"),
                r1,
                QuotaDisplayMode::Used,
            );

            let l2 = quota_row_layout(ui, &concise, Status::Live, 280.0);
            concise_rows = l2.label.rows.len();
            let r2 = egui::Rect::from_min_size(
                egui::pos2(0.0, 100.0),
                egui::vec2(280.0, l2.height()),
            );
            draw_quota_meter(
                ui,
                &concise,
                Status::Live,
                "",
                Id::new("concise"),
                r2,
                QuotaDisplayMode::Used,
            );
        });
    });
    assert_eq!(
        concise_rows, 1,
        "concise Antigravity 5h label must fit on one line at 280pt"
    );
    let visible = text(&output);
    assert!(
        !visible.to_ascii_lowercase().contains("remaining"),
        "visible Used-mode text must not contain Remaining: {visible}"
    );
    let nodes = accessibility_nodes(&output);
    let legacy_node = nodes
        .iter()
        .find(|(_, node)| accessibility_text(node).contains("1% Used"))
        .expect("legacy cached meter accessibility node")
        .1;
    let legacy_text = accessibility_text(legacy_node);
    assert!(
        !legacy_text.to_ascii_lowercase().contains("remaining"),
        "contradictory Used-mode label: {legacy_text}"
    );
}

#[test]
fn sanitized_meter_titles_tooltips_and_remaining_mode_stay_consistent_and_fit_one_line() {
    let _clock = frozen_quota_clock();
    let reset = Some(quota_now() + time::Duration::hours(4) + time::Duration::minutes(58));
    let legacy_cached = token_ashtray::model::Meter {
        label: "Gemini Models · Five Hour Limit Remaining".into(),
        used_percent: 1.0,
        resets_at: reset,
    };
    let all_filler = token_ashtray::model::Meter {
        label: "Limit Remaining".into(),
        used_percent: 15.0,
        resets_at: reset,
    };
    let gemini_5h = token_ashtray::model::Meter {
        label: "Gemini · 5h".into(),
        used_percent: 1.0,
        resets_at: reset,
    };
    let claude_gpt_5h = token_ashtray::model::Meter {
        label: "Claude / GPT · 5h".into(),
        used_percent: 0.0,
        resets_at: reset,
    };

    for mode in [QuotaDisplayMode::Used, QuotaDisplayMode::Remaining] {
        let ctx = Context::default();
        configure_visuals(&ctx);
        ctx.enable_accesskit();
        let legacy_rect = std::cell::Cell::new(egui::Rect::NOTHING);
        let gemini_layout = std::cell::Cell::new((0usize, false));
        let claude_gpt_layout = std::cell::Cell::new((0usize, false));
        let render = |events: Vec<egui::Event>| {
            let mut input = accessibility_input();
            input.events = events;
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let l1 = quota_row_layout(ui, &legacy_cached, Status::Live, 280.0);
                    let r1 = egui::Rect::from_min_size(
                        egui::pos2(0.0, 0.0),
                        egui::vec2(280.0, l1.height()),
                    );
                    legacy_rect.set(r1);
                    draw_quota_meter(
                        ui,
                        &legacy_cached,
                        Status::Live,
                        "https://example.invalid/usage/antigravity",
                        Id::new("legacy"),
                        r1,
                        mode,
                    );

                    let l2 = quota_row_layout(ui, &gemini_5h, Status::Live, 280.0);
                    gemini_layout.set((l2.label.rows.len(), l2.inline_countdown));
                    let r2 = egui::Rect::from_min_size(
                        egui::pos2(0.0, 100.0),
                        egui::vec2(280.0, l2.height()),
                    );
                    draw_quota_meter(
                        ui,
                        &gemini_5h,
                        Status::Live,
                        "",
                        Id::new("gemini-5h"),
                        r2,
                        mode,
                    );

                    let l3 = quota_row_layout(ui, &claude_gpt_5h, Status::Live, 280.0);
                    claude_gpt_layout.set((l3.label.rows.len(), l3.inline_countdown));
                    let r3 = egui::Rect::from_min_size(
                        egui::pos2(0.0, 180.0),
                        egui::vec2(280.0, l3.height()),
                    );
                    draw_quota_meter(
                        ui,
                        &claude_gpt_5h,
                        Status::Live,
                        "",
                        Id::new("claude-gpt-5h"),
                        r3,
                        mode,
                    );

                    let l4 = quota_row_layout(ui, &all_filler, Status::Live, 280.0);
                    let r4 = egui::Rect::from_min_size(
                        egui::pos2(0.0, 260.0),
                        egui::vec2(280.0, l4.height()),
                    );
                    draw_quota_meter(
                        ui,
                        &all_filler,
                        Status::Live,
                        "",
                        Id::new("all-filler"),
                        r4,
                        mode,
                    );
                });
            })
        };

        let initial = render(vec![]);
        assert_eq!(
            gemini_layout.get(),
            (1, true),
            "Gemini · 5h must fit on 1 line with inline countdown at 280pt"
        );
        assert_eq!(
            claude_gpt_layout.get(),
            (1, true),
            "Claude / GPT · 5h must fit on 1 line with inline countdown at 280pt"
        );
        let visible = text(&initial);
        assert!(
            !visible.to_ascii_lowercase().contains("remaining"),
            "meter titles must never contain Remaining in {mode:?}: {visible}"
        );
        assert!(
            visible.lines().any(|line| line == "Gemini Models · Five Hour"),
            "sanitized legacy title stays visible: {visible}"
        );
        assert!(
            visible.lines().any(|line| line == "Quota"),
            "all-filler legacy label falls back to Quota: {visible}"
        );

        let nodes = accessibility_nodes(&initial);
        let legacy_node = nodes
            .iter()
            .find(|(_, node)| accessibility_text(node).starts_with("Gemini Models · Five Hour:"))
            .expect("sanitized legacy accessibility node")
            .1;
        let expected_value = if mode == QuotaDisplayMode::Used {
            "Gemini Models · Five Hour: 1% Used"
        } else {
            "Gemini Models · Five Hour: 99% Remaining"
        };
        assert!(
            accessibility_text(legacy_node).starts_with(expected_value),
            "unexpected AccessKit text in {mode:?}: {}",
            accessibility_text(legacy_node)
        );
        let filler_node = nodes
            .iter()
            .find(|(_, node)| accessibility_text(node).starts_with("Quota:"))
            .expect("all-filler Quota fallback accessibility node")
            .1;
        assert!(
            accessibility_text(filler_node).starts_with(if mode == QuotaDisplayMode::Used {
                "Quota: 15% Used"
            } else {
                "Quota: 85% Remaining"
            })
        );

        // Hover tooltip matches sanitized title and active mode.
        let pos = legacy_rect.get().center();
        let _ = render(vec![egui::Event::PointerMoved(pos)]);
        let _ = render(vec![egui::Event::PointerMoved(pos)]);
        let hover = render(vec![]);
        let hover_text = text(&hover);
        assert!(
            hover_text.contains(expected_value),
            "tooltip must use sanitized title and mode ({mode:?}): {hover_text}"
        );
        if mode == QuotaDisplayMode::Used {
            assert!(
                !hover_text.to_ascii_lowercase().contains("remaining"),
                "Used-mode tooltip must not contain Remaining: {hover_text}"
            );
        }
    }
}

#[test]
fn card_has_one_main_meter_for_the_first_window_and_one_line_compact_rows() {
    let _clock = frozen_quota_clock();
    for mode in [QuotaDisplayMode::Used, QuotaDisplayMode::Remaining] {
        let ctx = Context::default();
        configure_visuals(&ctx);
        ctx.enable_accesskit();
        let mut provider = card(0.0);
        provider.meters = [("Weekly", 60.0), ("5h", 10.0), ("Claude / GPT · 5h", 30.0)]
            .map(|(label, used_percent)| Meter {
                label: label.into(),
                used_percent,
                resets_at: Some(quota_now() + time::Duration::hours(2)),
            })
            .into();
        provider.breakdown_window = Some("Weekly".into());
        provider.usage_breakdown = vec![ProductUsage {
            label: "Claude Code".into(),
            used_percent: 55.0,
        }];
        provider.extra_credit = token_ashtray::model::ExtraCredit::new(Some(7500), Some(2500));
        let mut input = accessibility_input();
        input.screen_rect = Some(egui::Rect::from_min_size(
            Pos2::ZERO,
            egui::vec2(360.0, 950.0),
        ));
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_board(
                    ui,
                    "Token Ashtray",
                    &[provider.clone()],
                    &BoardPreferences {
                        quota_display_mode: mode,
                        ..Default::default()
                    },
                    false,
                    &mut false,
                    &mut false,
                );
            });
        });
        let all = shapes(&output);
        let outline = palette(&ctx).outline;
        let tracks = |height: f32| -> Vec<egui::Rect> {
            all.iter()
                .filter_map(|shape| match shape {
                    egui::Shape::Rect(r) if r.fill == outline && r.rect.height() == height => {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .collect()
        };
        let find = |expected: &str| {
            all.iter()
                .find_map(|shape| match shape {
                    egui::Shape::Text(t)
                        if t.galley.job.text == expected && !is_value_outline(t) =>
                    {
                        Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {expected}"))
        };
        let main = tracks(QUOTA_TRACK_HEIGHT);
        assert_eq!(main.len(), 1, "only meters[0] is full size");
        assert!(main[0].contains_rect(find(&mode.percent_label(60.0))));
        let compact = tracks(COMPACT_TRACK_HEIGHT);
        assert_eq!(compact.len(), 4, "two windows, credit and one product");
        let credit = find("Extra credit");
        assert!(credit.top() >= compact[1].bottom(), "credit follows quotas");
        assert!(compact[2].bottom() <= find("Claude Code").top());
        let gap = compact[2].bottom()..=find("Claude Code").top();
        assert!(
            !all.iter().any(|shape| match shape {
                egui::Shape::LineSegment { points, .. } => gap.contains(&points[0].y),
                egui::Shape::Text(t) => {
                    t.galley.job.text.contains("shared allowance")
                        || t.galley.job.text.contains("quota used")
                }
                _ => false,
            }),
            "product rows follow the quotas without a rule, title or caption"
        );
        find(&mode.percent_label(25.0));
        find(match mode {
            QuotaDisplayMode::Used => "$25.00 of $100.00",
            QuotaDisplayMode::Remaining => "$75.00 of $100.00",
        });
        assert!(accessibility_nodes(&output).iter().any(|(_, node)| {
            accessibility_text(node).contains("$75.00 left · $25.00 spent this month")
        }));
        assert!(accessibility_nodes(&output).iter().any(|(_, node)| {
            accessibility_text(node).starts_with("Claude Code: 55% of the weekly quota used.")
        }));
        for (track, (label, used)) in
            compact
                .iter()
                .zip([("5h", 10.0), ("Claude / GPT · 5h", 30.0)])
        {
            let (label, value) = (find(label), find(&mode.percent_label(used)));
            assert_eq!(label.top(), value.top(), "value shares the label line");
            assert!(
                (value.center().x - track.center().x).abs() < 0.01,
                "value is centered"
            );
            assert!(label.right() < value.left() && value.bottom() < track.top());
        }
        // Equal shares keep the provider's first window as the tightest meter.
        provider.meters.iter_mut().for_each(|m| m.used_percent = 0.0);
        assert_eq!(provider.tightest_meter().unwrap().label, "Weekly");
    }
}

#[test]
fn card_keeps_fixed_meter_order_even_when_shorter_window_has_higher_usage() {
    let _clock = frozen_quota_clock();
    for mode in [QuotaDisplayMode::Used, QuotaDisplayMode::Remaining] {
        let ctx = Context::default();
        configure_visuals(&ctx);
        ctx.enable_accesskit();
        let mut provider = card(0.0);
        provider.meters = [("Weekly", 12.0), ("5h", 92.0), ("Opus weekly", 55.0)]
            .map(|(label, used_percent)| Meter {
                label: label.into(),
                used_percent,
                resets_at: Some(quota_now() + time::Duration::hours(2)),
            })
            .into();
        let mut input = accessibility_input();
        input.screen_rect = Some(egui::Rect::from_min_size(
            Pos2::ZERO,
            egui::vec2(360.0, 950.0),
        ));
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_board(
                    ui,
                    "Token Ashtray",
                    &[provider.clone()],
                    &BoardPreferences {
                        quota_display_mode: mode,
                        ..Default::default()
                    },
                    false,
                    &mut false,
                    &mut false,
                );
            });
        });
        let all = shapes(&output);
        let outline = palette(&ctx).outline;
        let tracks = |height: f32| -> Vec<egui::Rect> {
            all.iter()
                .filter_map(|shape| match shape {
                    egui::Shape::Rect(r) if r.fill == outline && r.rect.height() == height => {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .collect()
        };
        let find = |expected: &str| {
            all.iter()
                .find_map(|shape| match shape {
                    egui::Shape::Text(t)
                        if t.galley.job.text == expected && !is_value_outline(t) =>
                    {
                        Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {expected}"))
        };
        let main = tracks(QUOTA_TRACK_HEIGHT);
        assert_eq!(main.len(), 1, "only meters[0] is full size");
        assert!(
            main[0].contains_rect(find(&mode.percent_label(12.0))),
            "meters[0] (Weekly, 12%) stays the main meter even when 5h is 92% ({mode:?})"
        );
        let compact = tracks(COMPACT_TRACK_HEIGHT);
        assert_eq!(compact.len(), 2, "meters[1..] render as compact rows");
        let five_h = find("5h");
        let opus = find("Opus weekly");
        assert!(five_h.top() >= main[0].bottom(), "5h follows Weekly");
        assert!(opus.top() >= compact[0].bottom(), "Opus weekly follows 5h");
        // Tray still reports the tightest window (5h at 92%).
        let snapshot = local_tray_snapshot(&[provider], &BoardPreferences::default());
        assert_eq!(snapshot.providers[0].used, Some(92.0));
    }
}

#[test]
fn extra_credit_renders_currencies_and_credits_and_takes_zero_space_when_empty() {
    let _clock = frozen_quota_clock();
    let render_card = |credit: Option<token_ashtray::model::ExtraCredit>, mode: QuotaDisplayMode| {
        let ctx = Context::default();
        configure_visuals(&ctx);
        ctx.enable_accesskit();
        let mut provider = card(25.0);
        provider.extra_credit = credit;
        let mut input = accessibility_input();
        input.screen_rect = Some(egui::Rect::from_min_size(
            Pos2::ZERO,
            egui::vec2(360.0, 500.0),
        ));
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_board(
                    ui,
                    "Token Ashtray",
                    &[provider.clone()],
                    &BoardPreferences {
                        quota_display_mode: mode,
                        ..Default::default()
                    },
                    false,
                    &mut false,
                    &mut false,
                );
            });
        });
        let all = shapes(&output);
        let card_fill = palette(&ctx).surface;
        let card_height = all
            .iter()
            .find_map(|shape| match shape {
                egui::Shape::Rect(r) if r.fill == card_fill && r.rect.width() > 100.0 => {
                    Some(r.rect.height())
                }
                _ => None,
            })
            .expect("rendered card frame");
        let texts: Vec<String> = all
            .into_iter()
            .filter_map(|shape| match shape {
                egui::Shape::Text(t) if !is_value_outline(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        (texts, card_height)
    };

    let (empty_texts, empty_height) = render_card(None, QuotaDisplayMode::Remaining);
    assert!(
        !empty_texts.iter().any(|t| t.contains("Extra credit")),
        "absent extra credit must not render a label: {empty_texts:?}"
    );

    let eur = token_ashtray::model::ExtraCredit::with_currency("EUR", 2, Some(2500), Some(500));
    let (eur_texts, eur_height) = render_card(eur.clone(), QuotaDisplayMode::Remaining);
    assert!(eur_texts.iter().any(|t| t == "Extra credit"));
    assert!(eur_texts.iter().any(|t| t == "€25.00 of €30.00"));
    assert!(eur_height > empty_height);

    let (eur_used_texts, _) = render_card(eur, QuotaDisplayMode::Used);
    assert!(eur_used_texts.iter().any(|t| t == "€5.00 of €30.00"));

    let credits = token_ashtray::model::ExtraCredit::credits(76676, 2);
    let (credits_texts, _) = render_card(credits, QuotaDisplayMode::Remaining);
    assert!(
        credits_texts
            .iter()
            .any(|t| t == "Extra credit: 766.76 credits left"),
        "expected unitless credit text: {credits_texts:?}"
    );
}

#[test]
fn live_exhausted_and_warning_meters_omit_visible_extra_caption_but_keep_accessible_detail() {
    let _clock = frozen_quota_clock();
    for (used, cue) in [
        (100.0, "Allowance exhausted"),
        (95.0, "Nearly exhausted"),
        (80.0, "High usage"),
    ] {
        let ctx = Context::default();
        configure_visuals(&ctx);
        ctx.enable_accesskit();
        let mut provider = card(used);
        provider.meters.push(Meter {
            label: "5h".into(),
            used_percent: used,
            resets_at: Some(quota_now() + time::Duration::hours(2)),
        });
        let primary_height = std::cell::Cell::new(0.0);
        let expected_primary_height = std::cell::Cell::new(0.0);
        let output = ctx.run(accessibility_input(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let layout = quota_row_layout(ui, &provider.meters[0], Status::Live, 300.0);
                primary_height.set(layout.height());
                expected_primary_height.set(layout.header_height + 4.0 + QUOTA_TRACK_HEIGHT);
                draw_board(
                    ui,
                    "Token Ashtray",
                    &[provider.clone()],
                    &BoardPreferences {
                        quota_display_mode: QuotaDisplayMode::Used,
                        ..Default::default()
                    },
                    false,
                    &mut false,
                    &mut false,
                );
            });
        });
        assert_eq!(
            primary_height.get(),
            expected_primary_height.get(),
            "live {used}% meter must allocate zero extra vertical height below the track"
        );
        let visible = text(&output);
        assert!(
            !visible.contains(cue),
            "live {used}% meter must not render visible caption {cue:?}, got: {visible:?}"
        );
        let expected_color = meter_color(100.0 - used, Status::Live, 0, ctx.style().visuals.dark_mode);
        let all = shapes(&output);
        let track = all
            .iter()
            .find_map(|shape| match shape {
                egui::Shape::Rect(r)
                    if r.fill == palette(&ctx).outline && r.rect.height() == QUOTA_TRACK_HEIGHT =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("primary track");
        assert!(
            all.iter().any(|shape| match shape {
                egui::Shape::Rect(r) => {
                    r.fill == expected_color
                        && r.rect.left() == track.left()
                        && r.rect.top() == track.top()
                        && r.rect.height() == track.height()
                }
                _ => false,
            }),
            "live {used}% meter keeps its severity fill color"
        );
        let nodes = accessibility_nodes(&output);
        for label in ["Weekly:", "5h:"] {
            assert!(
                nodes.iter().any(|(_, node)| {
                    let desc = accessibility_text(node);
                    desc.starts_with(label) && desc.contains(cue)
                }),
                "accessible label for {label} keeps {cue:?}"
            );
        }
    }

    // Stale cards still show "Stale cached quota" visibly on the primary meter only.
    let ctx = Context::default();
    configure_visuals(&ctx);
    ctx.enable_accesskit();
    let mut stale = card(100.0);
    stale.status = Status::Stale;
    stale.meters.push(Meter {
        label: "5h".into(),
        used_percent: 100.0,
        resets_at: Some(quota_now() + time::Duration::hours(2)),
    });
    let stale_extra_height = std::cell::Cell::new(0.0);
    let output = ctx.run(accessibility_input(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let layout = quota_row_layout(ui, &stale.meters[0], Status::Stale, 300.0);
            stale_extra_height.set(layout.height() - (layout.header_height + 4.0 + QUOTA_TRACK_HEIGHT));
            draw_board(
                ui,
                "Token Ashtray",
                &[stale.clone()],
                &BoardPreferences::default(),
                false,
                &mut false,
                &mut false,
            );
        });
    });
    assert!(
        stale_extra_height.get() > 0.0,
        "stale primary meter reserves space for its visible stale caption"
    );
    let visible = text(&output);
    assert_eq!(
        visible.matches("Stale cached quota").count(),
        1,
        "stale caption renders once on the primary meter only"
    );
    assert!(!visible.contains("Allowance exhausted"));
}

#[test]
fn compact_rows_share_uniform_vertical_pitch_within_and_across_panels() {
    let _clock = frozen_quota_clock();
    let ctx = Context::default();
    configure_visuals(&ctx);
    let make_card = |id: &str, name: &str, credit: Option<token_ashtray::model::ExtraCredit>| {
        let mut c = card(60.0);
        c.id = id.into();
        c.short_name = name.into();
        c.meters.push(Meter {
            label: "5h".into(),
            used_percent: 20.0,
            resets_at: Some(quota_now() + time::Duration::hours(2)),
        });
        c.meters.push(Meter {
            label: "Daily".into(),
            used_percent: 30.0,
            resets_at: Some(quota_now() + time::Duration::hours(10)),
        });
        c.extra_credit = credit;
        c.usage_breakdown = vec![
            token_ashtray::model::ProductUsage {
                label: "Code".into(),
                used_percent: 40.0,
            },
            token_ashtray::model::ProductUsage {
                label: "Chat".into(),
                used_percent: 15.0,
            },
        ];
        c
    };
    let providers = vec![
        make_card(
            "card-a",
            "Claude",
            token_ashtray::model::ExtraCredit::new(Some(7500), Some(2500)),
        ),
        make_card("card-b", "Codex", None),
    ];
    let mut input = accessibility_input();
    input.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1040.0, 900.0),
    ));
    let output = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            draw_board(
                ui,
                "Token Ashtray",
                &providers,
                &BoardPreferences::default(),
                false,
                &mut false,
                &mut false,
            );
        });
    });
    let outline = palette(&ctx).outline;
    let all = shapes(&output);
    let tracks = |height: f32| -> Vec<egui::Rect> {
        all.iter()
            .filter_map(|shape| match shape {
                egui::Shape::Rect(r) if r.fill == outline && r.rect.height() == height => {
                    Some(r.rect)
                }
                _ => None,
            })
            .collect()
    };
    let primaries = tracks(QUOTA_TRACK_HEIGHT);
    assert_eq!(primaries.len(), 2, "two side-by-side cards");
    assert!(
        (primaries[0].top() - primaries[1].top()).abs() < 0.01,
        "primary tracks align across panels"
    );
    let split = (primaries[0].right() + primaries[1].left()) / 2.0;
    let compacts = tracks(COMPACT_TRACK_HEIGHT);
    let mut left: Vec<_> = compacts.iter().filter(|r| r.left() < split).copied().collect();
    let mut right: Vec<_> = compacts.iter().filter(|r| r.left() > split).copied().collect();
    left.sort_by(|a, b| a.top().total_cmp(&b.top()));
    right.sort_by(|a, b| a.top().total_cmp(&b.top()));
    assert_eq!(left.len(), 5, "two windows, credit, and two products");
    assert_eq!(right.len(), 4, "two windows and two products");

    let pitch = left[1].top() - left[0].top();
    for (idx, pair) in left.windows(2).enumerate() {
        let delta = pair[1].top() - pair[0].top();
        assert!(
            (delta - pitch).abs() < 0.01,
            "left card row {idx}..{} pitch {delta} != {pitch}",
            idx + 1
        );
    }
    for (idx, pair) in right.windows(2).enumerate() {
        let delta = pair[1].top() - pair[0].top();
        assert!(
            (delta - pitch).abs() < 0.01,
            "right card row {idx}..{} pitch {delta} != {pitch}",
            idx + 1
        );
    }
    for (idx, (a, b)) in left.iter().zip(right.iter()).enumerate() {
        assert!(
            (a.top() - b.top()).abs() < 0.01,
            "row {idx} track Y differs across panels: {} vs {}",
            a.top(),
            b.top()
        );
    }
}

#[test]
fn single_value_extra_credit_matches_compact_row_height_and_aligns_next_row() {
    let _clock = frozen_quota_clock();
    let ctx = Context::default();
    configure_visuals(&ctx);
    let make_card = |id: &str, name: &str, credit: Option<token_ashtray::model::ExtraCredit>| {
        let mut c = card(60.0);
        c.id = id.into();
        c.short_name = name.into();
        c.meters.push(Meter {
            label: "5h".into(),
            used_percent: 20.0,
            resets_at: Some(quota_now() + time::Duration::hours(2)),
        });
        c.extra_credit = credit;
        c.usage_breakdown = vec![token_ashtray::model::ProductUsage {
            label: "Code".into(),
            used_percent: 40.0,
        }];
        c
    };
    let providers = vec![
        make_card(
            "card-two",
            "Claude",
            token_ashtray::model::ExtraCredit::new(Some(7500), Some(2500)),
        ),
        make_card(
            "card-one",
            "Codex",
            token_ashtray::model::ExtraCredit::credits(76676, 2),
        ),
    ];
    let mut input = accessibility_input();
    input.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1040.0, 900.0),
    ));
    let output = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            draw_board(
                ui,
                "Token Ashtray",
                &providers,
                &BoardPreferences::default(),
                false,
                &mut false,
                &mut false,
            );
        });
    });
    let outline = palette(&ctx).outline;
    let all = shapes(&output);
    let primaries: Vec<_> = all
        .iter()
        .filter_map(|shape| match shape {
            egui::Shape::Rect(r) if r.fill == outline && r.rect.height() == QUOTA_TRACK_HEIGHT => {
                Some(r.rect)
            }
            _ => None,
        })
        .collect();
    assert_eq!(primaries.len(), 2);
    let split = (primaries[0].right() + primaries[1].left()) / 2.0;
    let mut left: Vec<_> = all
        .iter()
        .filter_map(|shape| match shape {
            egui::Shape::Rect(r)
                if r.fill == outline
                    && r.rect.height() == COMPACT_TRACK_HEIGHT
                    && r.rect.left() < split =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .collect();
    let mut right: Vec<_> = all
        .iter()
        .filter_map(|shape| match shape {
            egui::Shape::Rect(r)
                if r.fill == outline
                    && r.rect.height() == COMPACT_TRACK_HEIGHT
                    && r.rect.left() > split =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .collect();
    left.sort_by(|a, b| a.top().total_cmp(&b.top()));
    right.sort_by(|a, b| a.top().total_cmp(&b.top()));
    assert_eq!(left.len(), 3, "5h, two-value credit, Code");
    assert_eq!(right.len(), 2, "5h, Code (single-value credit has no track)");
    assert!(
        (left[2].top() - right[1].top()).abs() < 0.01,
        "row after single-value Extra credit must align with row after two-value Extra credit: {} vs {}",
        left[2].top(),
        right[1].top()
    );
}
